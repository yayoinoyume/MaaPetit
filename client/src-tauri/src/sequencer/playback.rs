//! Dedicated high-precision Rust playback thread driving Petit Planet keyboard injection
//! and local WebAudio preview events.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::{broadcast, watch};

use crate::sequencer::core::{
    clamp_bpm, compile_timeline, ticks_to_us, us_to_ticks, CompiledTimeline, EdgeKind, KeyIndex,
    KeyMask, Sequence, PPQ,
};
use crate::sequencer::platform::{
    elevate_playback_thread, is_game_running, GameFocus, HotkeyAction, InjectionOutcome,
    InputDispatcher, TimerPeriodGuard,
};

const SPIN_THRESHOLD_US: u64 = 1_500;
const MAX_PLAY_SLICE_US: u64 = 12_000;
const IDLE_POLL: Duration = Duration::from_millis(40);
const PLAY_TELEMETRY_INTERVAL: Duration = Duration::from_millis(25);
const IDLE_TELEMETRY_INTERVAL: Duration = Duration::from_millis(320);
const FOCUS_HANDOFF_TIMEOUT: Duration = Duration::from_millis(260);
const FOCUS_SETTLE_DELAY: Duration = Duration::from_millis(85);

/// Tauri event name for real-time sequencer playback telemetry.
pub const EVENT_PLAYBACK_STATE: &str = "sequencer-playback-state";
/// Tauri event name for `PreviewOnly` WebAudio edge triggers.
pub const EVENT_PREVIEW_EDGE: &str = "sequencer-preview-edge";
/// Tauri event name for global sequencer hotkey notifications.
pub const EVENT_HOTKEY: &str = "sequencer-hotkey";

/// Where synthesized musical edges are routed during playback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// Inject hardware keystrokes into `PetitPlanet.exe` (strictly focus-gated).
    #[default]
    Game,
    /// Audition locally via WebAudio synth without sending OS keystrokes.
    PreviewOnly,
}

/// Snapshot pushed periodically to Tauri and independent sequencer WebSocket clients.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaybackTelemetry {
    /// Whether playback is currently running.
    pub playing: bool,
    /// Current musical playhead position in sequencer ticks (`PPQ = 480`).
    pub current_tick: u32,
    /// Low-7-bit mask of currently depressed keys (`A S D F J K L`).
    pub active_key_mask: u8,
    /// Active playback BPM.
    pub bpm: f32,
    /// Active output destination (`game` or `preview_only`).
    pub output_mode: OutputMode,
    /// Remaining count-in beats (`0` during normal playback).
    pub count_in_remaining: u8,
    /// Whether `PetitPlanet.exe` is currently detected running.
    pub game_running: bool,
    /// Whether `PetitPlanet.exe` currently holds foreground focus.
    pub game_focused: bool,
    /// Whether Win32 `SendInput` returned `0` (UIPI privilege block).
    pub uipi_blocked: bool,
    /// Optional status notice (e.g., `"Paused (game unfocused)"`).
    pub notice: Option<&'static str>,
}

/// Single note edge forwarded to the UI WebAudio preview synthesizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewEdgeEvent {
    /// Key index (`0..=6` matching `A S D F J K L`).
    pub key_index: u8,
    /// `true` on key-down, `false` on key-up.
    pub is_down: bool,
}

/// Payload emitted when a global sequencer hotkey is triggered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequencerHotkeyEvent {
    /// Triggered hotkey action.
    pub action: HotkeyAction,
}

/// Events streamed over the dedicated `/api/sequencer/ws` WebSocket endpoint.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(tag = "type", content = "payload")]
pub enum SequencerStreamEvent {
    /// Real-time WebAudio preview edge.
    #[serde(rename = "preview-edge")]
    PreviewEdge(PreviewEdgeEvent),
    /// Global hotkey event.
    #[serde(rename = "hotkey")]
    Hotkey(SequencerHotkeyEvent),
}

/// Control commands sent from Tauri IPC, HTTP API, or global hotkeys to the playback engine.
#[derive(Debug)]
pub enum PlaybackCmd {
    /// Replace the loaded sequence (hot-swaps seamlessly if playing).
    Load(Sequence),
    /// Start playback from `from_tick` (or resume from paused position if `None`).
    Play {
        /// Optional starting tick override.
        from_tick: Option<u32>,
        /// Target output destination.
        output_mode: OutputMode,
        /// Whether this caller is allowed to trigger a UAC prompt for the elevated worker.
        allow_elevation_prompt: bool,
    },
    /// Toggle between playing and paused using the current output mode.
    TogglePlayPause {
        /// Whether this caller is allowed to trigger a UAC prompt for the elevated worker.
        allow_elevation_prompt: bool,
    },
    /// Pause playback and release all currently held keys.
    Pause,
    /// Stop playback, release all keys, and rewind to window start.
    Stop,
    /// Update BPM live without interrupting active playback.
    SetBpm(f32),
    /// Switch between Game injection and Local Preview mode.
    SetOutputMode(OutputMode),
    /// Release all keys and exit the background playback thread cleanly.
    Shutdown,
}

#[derive(Clone)]
struct EventEmitter {
    app: Option<AppHandle>,
    telemetry_tx: watch::Sender<PlaybackTelemetry>,
    stream_tx: broadcast::Sender<SequencerStreamEvent>,
}

impl EventEmitter {
    fn emit_telemetry(&self, payload: PlaybackTelemetry) {
        let _ = self.telemetry_tx.send_replace(payload);
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_PLAYBACK_STATE, payload);
        }
    }

    fn emit_preview_edge(&self, edge: PreviewEdgeEvent) {
        if self.stream_tx.receiver_count() > 0 {
            let _ = self.stream_tx.send(SequencerStreamEvent::PreviewEdge(edge));
        }
        if let Some(app) = &self.app {
            let _ = app.emit(EVENT_PREVIEW_EDGE, edge);
        }
    }
}

/// Thread-safe handle controlling the background playback thread and telemetry channels.
pub struct PlaybackHandle {
    tx: Sender<PlaybackCmd>,
    shutdown_flag: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
    telemetry_tx: watch::Sender<PlaybackTelemetry>,
    stream_tx: broadcast::Sender<SequencerStreamEvent>,
}

impl PlaybackHandle {
    /// Spawns the dedicated playback thread wired to `app` (or headless when `app` is `None`).
    pub fn spawn(app: Option<AppHandle>, initial: Sequence) -> Self {
        let initial_bpm = clamp_bpm(initial.bpm);
        let initial_timeline = compile_timeline(&initial, initial_bpm);
        let initial_telemetry = PlaybackTelemetry {
            playing: false,
            current_tick: initial_timeline.start_tick,
            active_key_mask: 0,
            bpm: initial_bpm,
            output_mode: OutputMode::Game,
            count_in_remaining: 0,
            game_running: false,
            game_focused: false,
            uipi_blocked: false,
            notice: None,
        };

        let (tx, rx) = mpsc::channel();
        let (telemetry_tx, _) = watch::channel(initial_telemetry);
        let (stream_tx, _) = broadcast::channel(128);
        let shutdown_flag = Arc::new(AtomicBool::new(false));

        let emitter = EventEmitter {
            app,
            telemetry_tx: telemetry_tx.clone(),
            stream_tx: stream_tx.clone(),
        };
        let thread_cancel = shutdown_flag.clone();

        let join = thread::Builder::new()
            .name("maapetit-seq-playback".to_string())
            .spawn(move || run_loop(emitter, rx, initial, thread_cancel))
            .ok();

        Self {
            tx,
            shutdown_flag,
            join: Mutex::new(join),
            telemetry_tx,
            stream_tx,
        }
    }

    /// Dispatches a command to the playback thread.
    pub fn send(&self, cmd: PlaybackCmd) -> Result<(), String> {
        self.tx
            .send(cmd)
            .map_err(|_| "音序器播放线程未运行。".to_string())
    }

    /// Returns the latest playback telemetry snapshot synchronously.
    pub fn current_telemetry(&self) -> PlaybackTelemetry {
        *self.telemetry_tx.borrow()
    }

    /// Subscribes to the coalescing telemetry watch channel (for `/api/sequencer/ws`).
    pub fn subscribe_telemetry(&self) -> watch::Receiver<PlaybackTelemetry> {
        self.telemetry_tx.subscribe()
    }

    /// Subscribes to preview-edge and hotkey stream events (for `/api/sequencer/ws`).
    pub fn subscribe_stream(&self) -> broadcast::Receiver<SequencerStreamEvent> {
        self.stream_tx.subscribe()
    }

    /// Broadcasts a hotkey event to subscribed WebSocket clients (if any).
    pub fn broadcast_hotkey(&self, action: HotkeyAction) {
        if self.stream_tx.receiver_count() > 0 {
            let _ = self
                .stream_tx
                .send(SequencerStreamEvent::Hotkey(SequencerHotkeyEvent {
                    action,
                }));
        }
    }

    /// Idempotently stops playback, releases all keys, and joins the playback thread.
    pub fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        let _ = self.tx.send(PlaybackCmd::Shutdown);
        let handle = self
            .join
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Drop for PlaybackHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct EngineState {
    seq: Sequence,
    bpm: f32,
    output_mode: OutputMode,
    playing: bool,
    timeline: CompiledTimeline,
    next_edge_idx: usize,
    window_origin: Instant,
    paused_tick: u32,
    count_in_remaining: u8,
    count_in_next_beat: Instant,
    preview_held: KeyMask,
    uipi_blocked: bool,
    notice: Option<&'static str>,
}

impl EngineState {
    fn new(seq: Sequence) -> Self {
        let bpm = clamp_bpm(seq.bpm);
        let timeline = compile_timeline(&seq, bpm);
        let start_tick = timeline.start_tick;
        let now = Instant::now();
        Self {
            seq,
            bpm,
            output_mode: OutputMode::Game,
            playing: false,
            timeline,
            next_edge_idx: 0,
            window_origin: now,
            paused_tick: start_tick,
            count_in_remaining: 0,
            count_in_next_beat: now,
            preview_held: KeyMask::EMPTY,
            uipi_blocked: false,
            notice: None,
        }
    }

    fn current_tick(&self, now: Instant) -> u32 {
        if !self.playing {
            return self.paused_tick;
        }
        if self.count_in_remaining > 0 {
            return self.timeline.start_tick;
        }
        let elapsed_us = now
            .saturating_duration_since(self.window_origin)
            .as_micros() as u64;
        let rel = us_to_ticks(elapsed_us, self.bpm);
        self.timeline
            .start_tick
            .saturating_add(rel)
            .min(self.timeline.end_tick)
    }

    fn seek_to_tick(&mut self, tick: u32, now: Instant) {
        let clamped = tick.clamp(self.timeline.start_tick, self.timeline.end_tick);
        let offset_us = ticks_to_us(clamped.saturating_sub(self.timeline.start_tick), self.bpm);
        self.paused_tick = clamped;
        self.window_origin = now
            .checked_sub(Duration::from_micros(offset_us))
            .unwrap_or(now);
        self.next_edge_idx = self
            .timeline
            .edges
            .partition_point(|e| e.time_us < offset_us);
    }

    fn release_all(&mut self, injector: &mut InputDispatcher, emitter: &EventEmitter) {
        injector.release_all();
        if !self.preview_held.is_empty() {
            for key in self.preview_held.iter() {
                emitter.emit_preview_edge(PreviewEdgeEvent {
                    key_index: key as u8,
                    is_down: false,
                });
            }
            self.preview_held = KeyMask::EMPTY;
        }
    }

    fn stop(
        &mut self,
        injector: &mut InputDispatcher,
        emitter: &EventEmitter,
        notice: Option<&'static str>,
    ) {
        self.playing = false;
        self.count_in_remaining = 0;
        self.release_all(injector, emitter);
        self.paused_tick = self.timeline.start_tick;
        self.next_edge_idx = 0;
        self.notice = notice;
    }

    fn pause(
        &mut self,
        now: Instant,
        injector: &mut InputDispatcher,
        emitter: &EventEmitter,
        notice: Option<&'static str>,
    ) {
        if self.playing {
            self.paused_tick = self.current_tick(now);
        }
        self.playing = false;
        self.count_in_remaining = 0;
        self.release_all(injector, emitter);
        self.notice = notice;
    }

    fn start(
        &mut self,
        from_tick: Option<u32>,
        output_mode: OutputMode,
        allow_elevation_prompt: bool,
        cancel: &AtomicBool,
        focus: &mut GameFocus,
        injector: &mut InputDispatcher,
        emitter: &EventEmitter,
    ) {
        self.release_all(injector, emitter);
        self.count_in_remaining = 0;
        self.output_mode = output_mode;
        self.uipi_blocked = false;
        self.notice = None;
        self.timeline = compile_timeline(&self.seq, self.bpm);

        if output_mode == OutputMode::Game {
            if !is_game_running() {
                self.playing = false;
                self.notice = Some("PetitPlanet.exe not running");
                return;
            }
            if !injector.ensure_ready(allow_elevation_prompt, cancel) {
                self.playing = false;
                self.uipi_blocked = true;
                self.notice = Some("Elevated input worker blocked");
                return;
            }
            let already_focused = focus.is_game_foreground(Instant::now());
            if !already_focused {
                // HTTP/LAN callers pass allow_elevation_prompt = false and must focus the
                // game themselves; only local Tauri IPC and global hotkeys may steal focus.
                if !allow_elevation_prompt {
                    self.playing = false;
                    self.notice = Some("Click Petit Planet window first");
                    return;
                }
                let _ = injector.focus_game();
                let deadline = Instant::now() + FOCUS_HANDOFF_TIMEOUT;
                while !focus.is_game_foreground(Instant::now())
                    && Instant::now() < deadline
                    && !cancel.load(Ordering::Relaxed)
                {
                    thread::sleep(Duration::from_millis(10));
                }
                if cancel.load(Ordering::Relaxed) || !focus.is_game_foreground(Instant::now()) {
                    self.playing = false;
                    self.notice = Some("Click Petit Planet window first");
                    return;
                }
                if !cancel.load(Ordering::Relaxed) {
                    thread::sleep(FOCUS_SETTLE_DELAY);
                }
            }
        }

        let now = Instant::now();
        let target_tick = from_tick.unwrap_or(self.paused_tick);
        let target_tick = if target_tick >= self.timeline.end_tick {
            self.timeline.start_tick
        } else {
            target_tick
        };
        self.seek_to_tick(target_tick, now);

        let count_in = self.seq.timing.count_in_beats;
        if count_in > 0 && target_tick == self.timeline.start_tick {
            let beat_us = ticks_to_us(PPQ, self.bpm);
            self.count_in_remaining = count_in;
            self.count_in_next_beat = now + Duration::from_micros(beat_us);
            self.window_origin = now + Duration::from_micros(beat_us * u64::from(count_in));
            self.next_edge_idx = 0;
        } else {
            self.count_in_remaining = 0;
        }

        self.playing = true;
    }

    fn dispatch_batch(
        &mut self,
        batch: &[(KeyIndex, EdgeKind)],
        injector: &mut InputDispatcher,
        emitter: &EventEmitter,
    ) {
        match self.output_mode {
            OutputMode::Game => {
                if injector.apply_batch(batch) == InjectionOutcome::Blocked {
                    self.uipi_blocked = true;
                    self.notice = Some("Input blocked by UIPI (run elevated)");
                }
            }
            OutputMode::PreviewOnly => {
                for &(key, kind) in batch {
                    let is_down = kind == EdgeKind::Down;
                    if is_down {
                        self.preview_held.insert(key);
                    } else {
                        self.preview_held.remove(key);
                    }
                    emitter.emit_preview_edge(PreviewEdgeEvent {
                        key_index: key as u8,
                        is_down,
                    });
                }
            }
        }
    }

    #[inline(always)]
    fn active_key_mask(&self, injector: &InputDispatcher) -> u8 {
        match self.output_mode {
            OutputMode::Game => injector.held().raw(),
            OutputMode::PreviewOnly => self.preview_held.raw(),
        }
    }

    fn snapshot(
        &self,
        injector: &InputDispatcher,
        now: Instant,
        game_running: bool,
        game_focused: bool,
    ) -> PlaybackTelemetry {
        PlaybackTelemetry {
            playing: self.playing,
            current_tick: self.current_tick(now),
            active_key_mask: self.active_key_mask(injector),
            bpm: self.bpm,
            output_mode: self.output_mode,
            count_in_remaining: self.count_in_remaining,
            game_running,
            game_focused,
            uipi_blocked: self.uipi_blocked,
            notice: self.notice,
        }
    }
}

fn run_loop(
    emitter: EventEmitter,
    rx: Receiver<PlaybackCmd>,
    initial: Sequence,
    cancel: Arc<AtomicBool>,
) {
    elevate_playback_thread();

    let mut timer_guard: Option<TimerPeriodGuard> = None;
    let mut injector = InputDispatcher::new();
    let mut focus = GameFocus::new();
    let mut state = EngineState::new(initial);
    let mut batch_buf: Vec<(KeyIndex, EdgeKind)> = Vec::with_capacity(16);

    let mut last_telemetry = Instant::now() - IDLE_TELEMETRY_INTERVAL;
    let mut last_emitted: Option<PlaybackTelemetry> = None;
    let mut cached_game_running = is_game_running();
    let mut last_running_check = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            state.release_all(&mut injector, &emitter);
            return;
        }

        // Drain all queued commands without blocking.
        let mut processed_cmd = false;
        loop {
            match rx.try_recv() {
                Ok(PlaybackCmd::Shutdown) => {
                    state.release_all(&mut injector, &emitter);
                    return;
                }
                Ok(cmd) => {
                    processed_cmd = true;
                    handle_cmd(
                        cmd,
                        &mut state,
                        &mut focus,
                        &mut injector,
                        &emitter,
                        &cancel,
                    );
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    state.release_all(&mut injector, &emitter);
                    return;
                }
            }
        }

        // Acquire 1 ms OS timer resolution only while actively playing to avoid idle power drain.
        if state.playing && timer_guard.is_none() {
            timer_guard = Some(TimerPeriodGuard::acquire());
        } else if !state.playing && timer_guard.is_some() {
            timer_guard = None;
        }

        let now = Instant::now();
        let game_focused = focus.is_game_foreground(now);
        if game_focused {
            cached_game_running = true;
        } else if now.duration_since(last_running_check) >= Duration::from_millis(900) {
            cached_game_running = is_game_running();
            last_running_check = now;
        }

        if processed_cmd {
            let snap = state.snapshot(&injector, now, cached_game_running, game_focused);
            emitter.emit_telemetry(snap);
            last_emitted = Some(snap);
            last_telemetry = now;
        }

        if state.playing {
            if state.output_mode == OutputMode::Game && !game_focused {
                state.pause(
                    now,
                    &mut injector,
                    &emitter,
                    Some("Paused (game unfocused)"),
                );
                let snap = state.snapshot(&injector, now, cached_game_running, false);
                emitter.emit_telemetry(snap);
                last_emitted = Some(snap);
                last_telemetry = now;
                continue;
            }

            if state.count_in_remaining > 0 {
                if now >= state.count_in_next_beat {
                    state.count_in_remaining -= 1;
                    let snap = state.snapshot(&injector, now, cached_game_running, game_focused);
                    emitter.emit_telemetry(snap);
                    last_emitted = Some(snap);
                    last_telemetry = now;
                    if state.count_in_remaining == 0 {
                        state.window_origin = now;
                        continue;
                    }
                    let beat_us = ticks_to_us(PPQ, state.bpm);
                    state.count_in_next_beat += Duration::from_micros(beat_us);
                }
                sleep_until_or_slice(state.count_in_next_beat);
                continue;
            }

            let elapsed_us = now
                .saturating_duration_since(state.window_origin)
                .as_micros() as u64;

            while state.next_edge_idx < state.timeline.edges.len() {
                let due_us = state.timeline.edges[state.next_edge_idx].time_us;
                if due_us > elapsed_us {
                    break;
                }
                batch_buf.clear();
                while state.next_edge_idx < state.timeline.edges.len()
                    && state.timeline.edges[state.next_edge_idx].time_us == due_us
                {
                    let edge = state.timeline.edges[state.next_edge_idx];
                    batch_buf.push((edge.key, edge.kind));
                    state.next_edge_idx += 1;
                }
                state.dispatch_batch(&batch_buf, &mut injector, &emitter);
            }

            if state.seq.loop_enabled {
                if elapsed_us >= state.timeline.window_duration_us {
                    state.window_origin += Duration::from_micros(state.timeline.window_duration_us);
                    state.next_edge_idx = 0;
                    continue;
                }
            } else if state.next_edge_idx >= state.timeline.edges.len()
                && elapsed_us >= state.timeline.total_duration_us
            {
                state.stop(&mut injector, &emitter, None);
                let snap = state.snapshot(&injector, now, cached_game_running, game_focused);
                emitter.emit_telemetry(snap);
                last_emitted = Some(snap);
                last_telemetry = now;
                continue;
            }

            if now.duration_since(last_telemetry) >= PLAY_TELEMETRY_INTERVAL {
                let snap = state.snapshot(&injector, now, cached_game_running, game_focused);
                emitter.emit_telemetry(snap);
                last_emitted = Some(snap);
                last_telemetry = now;
            }

            let next_target_us = if state.next_edge_idx < state.timeline.edges.len() {
                state.timeline.edges[state.next_edge_idx].time_us
            } else if state.seq.loop_enabled {
                state.timeline.window_duration_us
            } else {
                state.timeline.total_duration_us
            };
            let target_instant = state.window_origin + Duration::from_micros(next_target_us);
            sleep_until_or_slice(target_instant);
        } else {
            // Idle telemetry is diff-only so idle periods never spam WebView or WS clients.
            if now.duration_since(last_telemetry) >= IDLE_TELEMETRY_INTERVAL {
                let snap = state.snapshot(&injector, now, cached_game_running, game_focused);
                if last_emitted != Some(snap) {
                    emitter.emit_telemetry(snap);
                    last_emitted = Some(snap);
                }
                last_telemetry = now;
            }

            // Block on command channel up to IDLE_POLL so shutdown/play wakes instantaneously.
            match rx.recv_timeout(IDLE_POLL) {
                Ok(PlaybackCmd::Shutdown) => {
                    state.release_all(&mut injector, &emitter);
                    return;
                }
                Ok(cmd) => {
                    handle_cmd(
                        cmd,
                        &mut state,
                        &mut focus,
                        &mut injector,
                        &emitter,
                        &cancel,
                    );
                    let post_now = Instant::now();
                    let post_focused = focus.is_game_foreground(post_now);
                    if post_focused {
                        cached_game_running = true;
                    }
                    let snap =
                        state.snapshot(&injector, post_now, cached_game_running, post_focused);
                    if last_emitted != Some(snap) {
                        emitter.emit_telemetry(snap);
                        last_emitted = Some(snap);
                    }
                    last_telemetry = post_now;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    state.release_all(&mut injector, &emitter);
                    return;
                }
            }
        }
    }
}

fn handle_cmd(
    cmd: PlaybackCmd,
    state: &mut EngineState,
    focus: &mut GameFocus,
    injector: &mut InputDispatcher,
    emitter: &EventEmitter,
    cancel: &AtomicBool,
) {
    let now = Instant::now();
    match cmd {
        PlaybackCmd::Load(seq) => {
            let cur_tick = state.current_tick(now);
            let was_playing = state.playing;
            state.bpm = clamp_bpm(seq.bpm);
            state.seq = seq;
            state.timeline = compile_timeline(&state.seq, state.bpm);
            if was_playing {
                state.release_all(injector, emitter);
                state.count_in_remaining = 0;
                state.seek_to_tick(cur_tick, now);
            } else {
                state.paused_tick = state
                    .paused_tick
                    .clamp(state.timeline.start_tick, state.timeline.end_tick);
            }
        }
        PlaybackCmd::Play {
            from_tick,
            output_mode,
            allow_elevation_prompt,
        } => {
            state.start(
                from_tick,
                output_mode,
                allow_elevation_prompt,
                cancel,
                focus,
                injector,
                emitter,
            );
        }
        PlaybackCmd::TogglePlayPause {
            allow_elevation_prompt,
        } => {
            if state.playing {
                state.pause(now, injector, emitter, None);
            } else {
                let mode = state.output_mode;
                state.start(
                    None,
                    mode,
                    allow_elevation_prompt,
                    cancel,
                    focus,
                    injector,
                    emitter,
                );
            }
        }
        PlaybackCmd::Pause => {
            state.pause(now, injector, emitter, None);
        }
        PlaybackCmd::Stop => {
            state.stop(injector, emitter, None);
        }
        PlaybackCmd::SetBpm(new_bpm) => {
            let old_bpm = state.bpm;
            let clamped = clamp_bpm(new_bpm);
            let cur_tick = state.current_tick(now);
            state.bpm = clamped;
            state.seq.bpm = clamped;
            state.timeline = compile_timeline(&state.seq, clamped);
            if state.playing {
                if state.count_in_remaining > 0 {
                    let old_beat_us = ticks_to_us(PPQ, old_bpm).max(1);
                    let new_beat_us = ticks_to_us(PPQ, clamped).max(1);
                    let old_rem_us = state
                        .count_in_next_beat
                        .saturating_duration_since(now)
                        .as_micros() as u64;
                    let scaled_rem_us =
                        ((u128::from(old_rem_us) * u128::from(new_beat_us)) / u128::from(old_beat_us))
                            .min(u128::from(new_beat_us)) as u64;
                    let remaining_full_beats = u64::from(state.count_in_remaining.saturating_sub(1));
                    state.count_in_next_beat = now + Duration::from_micros(scaled_rem_us);
                    state.window_origin = now
                        + Duration::from_micros(
                            scaled_rem_us.saturating_add(new_beat_us * remaining_full_beats),
                        );
                    state.next_edge_idx = 0;
                } else {
                    state.release_all(injector, emitter);
                    state.seek_to_tick(cur_tick, now);
                }
            }
        }
        PlaybackCmd::SetOutputMode(mode) => {
            if state.output_mode != mode {
                if state.playing {
                    state.pause(now, injector, emitter, None);
                }
                state.output_mode = mode;
                state.uipi_blocked = false;
                state.notice = None;
            }
        }
        PlaybackCmd::Shutdown => {}
    }
}

#[inline(always)]
fn sleep_until_or_slice(target: Instant) {
    let now = Instant::now();
    if target <= now {
        return;
    }
    let rem_us = target.duration_since(now).as_micros() as u64;
    if rem_us > MAX_PLAY_SLICE_US {
        thread::sleep(Duration::from_micros(MAX_PLAY_SLICE_US));
    } else if rem_us > SPIN_THRESHOLD_US {
        thread::sleep(Duration::from_micros(rem_us - SPIN_THRESHOLD_US));
        while Instant::now() < target {
            core::hint::spin_loop();
        }
    } else {
        while Instant::now() < target {
            core::hint::spin_loop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequencer::core::{builtin_presets, Instrument, NoteEvent, TimeSig, TimingConfig};

    #[test]
    fn preview_playback_emits_edges_and_shuts_down_idempotently() {
        let seq = Sequence {
            name: "Short Preview".to_string(),
            instrument: Instrument::Guitar,
            bpm: 240.0,
            time_sig: TimeSig::COMMON,
            length_ticks: PPQ / 2,
            loop_enabled: false,
            loop_range: None,
            timing: TimingConfig {
                min_hold_ms: 20,
                min_retrigger_gap_ms: 16,
                count_in_beats: 0,
            },
            notes: vec![NoteEvent {
                id: 1,
                lane: 0,
                start_tick: 0,
                duration_ticks: PPQ / 4,
            }],
        };

        let handle = PlaybackHandle::spawn(None, seq);
        let mut rx = handle.subscribe_stream();
        handle
            .send(PlaybackCmd::Play {
                from_tick: Some(0),
                output_mode: OutputMode::PreviewOnly,
                allow_elevation_prompt: false,
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_millis(600);
        let mut saw_down = false;
        let mut saw_up = false;
        while Instant::now() < deadline && !(saw_down && saw_up) {
            match rx.try_recv() {
                Ok(SequencerStreamEvent::PreviewEdge(edge)) => {
                    if edge.key_index == 0 && edge.is_down {
                        saw_down = true;
                    }
                    if edge.key_index == 0 && !edge.is_down {
                        saw_up = true;
                    }
                }
                _ => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(saw_down && saw_up, "expected preview down and up edges");

        handle.shutdown();
        handle.shutdown();
    }

    #[test]
    fn set_bpm_during_count_in_preserves_count_in_window() {
        let mut seq = builtin_presets().into_iter().next().unwrap();
        seq.timing.count_in_beats = 2;

        let handle = PlaybackHandle::spawn(None, seq);
        handle
            .send(PlaybackCmd::Play {
                from_tick: Some(0),
                output_mode: OutputMode::PreviewOnly,
                allow_elevation_prompt: false,
            })
            .unwrap();
        thread::sleep(Duration::from_millis(25));
        handle.send(PlaybackCmd::SetBpm(150.0)).unwrap();
        thread::sleep(Duration::from_millis(40));

        let snap = handle.current_telemetry();
        assert!((snap.bpm - 150.0).abs() < 0.01);
        assert!(snap.playing);
        assert!(snap.count_in_remaining > 0);

        handle.shutdown();
    }
}
