//! Petit Planet chord & note sequencer backend integrated into MaaPetit.
//!
//! Architecture:
//! - [`core`]: `#![forbid(unsafe_code)]` pure domain model, MIDI importer, overlap detector,
//!   presets, and Unity-safe keyboard timeline compiler.
//! - [`platform`]: Win32 `SendInput` injection, window focus guard, split-privilege
//!   `--seq-injector` bridge, and race-free opt-in global hotkeys (with non-Windows stubs).
//! - [`playback`]: Dedicated high-precision playback thread with isolated watch/broadcast channels.
//! - [`storage`]: Managed `.ppseq.json` library storage and bounded local file I/O.

#[forbid(unsafe_code)]
pub mod core;
pub mod platform;
pub mod http;
pub mod playback;
pub mod storage;

use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::{broadcast, watch};

use crate::sequencer::core::{builtin_presets, default_preset_for, Instrument, LaneSpec, Sequence};
use crate::sequencer::platform::{find_game_rect, HotkeyAction, HotkeyController, WindowRect};
use crate::sequencer::playback::{
    PlaybackCmd, PlaybackHandle, PlaybackTelemetry, SequencerHotkeyEvent, SequencerStreamEvent,
    EVENT_HOTKEY,
};

/// Headless CLI flag used by the split-privilege elevated keyboard injector worker.
pub const INJECTOR_CLI_FLAG: &str = "--seq-injector";

/// Per-instrument lane definitions returned during sequencer bootstrap.
#[derive(Clone, Debug, Serialize)]
pub struct InstrumentLanes {
    /// 7 single-key guitar chord lanes (`C`, `Dm`, `Em`, `F`, `G`, `Am`, `G7`).
    pub guitar: &'static [LaneSpec],
    /// 7 monophonic recorder lanes (`1 do` .. `7 ti`).
    pub recorder: &'static [LaneSpec],
    /// 2 maracas percussion lanes (`F`, `J`).
    pub maracas: &'static [LaneSpec],
    /// 2 snare drum percussion lanes (`F`, `J`).
    pub snare: &'static [LaneSpec],
}

/// Static keymap, preset bundle, and initial runtime snapshot fetched by the sequencer UI.
#[derive(Clone, Debug, Serialize)]
pub struct SequencerBootstrapData {
    /// Bundled starter sequences for all 4 stage instruments.
    pub presets: Vec<Sequence>,
    /// Piano-roll lane definitions per instrument.
    pub lanes: InstrumentLanes,
    /// Initial `PetitPlanet.exe` client window rectangle if detected.
    pub game_rect: Option<WindowRect>,
    /// Current playback engine telemetry snapshot.
    pub state: PlaybackTelemetry,
    /// Whether global sequencer hotkeys (`F7`-`F10`) are currently enabled.
    pub hotkeys_enabled: bool,
}

/// Shared Tauri + Axum application state managing sequencer playback and opt-in global hotkeys.
pub struct SequencerState {
    playback: Arc<PlaybackHandle>,
    hotkeys: Mutex<HotkeyController>,
}

impl SequencerState {
    /// Initializes the sequencer backend with the first built-in preset loaded and hotkeys off.
    pub fn new(app: Option<AppHandle>) -> Self {
        let initial_seq = default_preset_for(Instrument::Guitar);
        Self {
            playback: Arc::new(PlaybackHandle::spawn(app, initial_seq)),
            hotkeys: Mutex::new(HotkeyController::new()),
        }
    }

    /// Returns a reference to the underlying playback handle.
    pub fn playback(&self) -> &PlaybackHandle {
        &self.playback
    }

    /// Builds the initial bootstrap payload for the sequencer frontend.
    pub fn bootstrap_data(&self) -> SequencerBootstrapData {
        SequencerBootstrapData {
            presets: builtin_presets(),
            lanes: InstrumentLanes {
                guitar: Instrument::Guitar.lanes(),
                recorder: Instrument::Recorder.lanes(),
                maracas: Instrument::Maracas.lanes(),
                snare: Instrument::Snare.lanes(),
            },
            game_rect: find_game_rect(),
            state: self.playback.current_telemetry(),
            hotkeys_enabled: self.hotkeys_enabled(),
        }
    }

    /// Returns whether global sequencer hotkeys are currently enabled.
    pub fn hotkeys_enabled(&self) -> bool {
        self.hotkeys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_enabled()
    }

    /// Enables or disables global sequencer hotkeys (`F7`-`F10`).
    ///
    /// `F9` toggles Play/Pause and `F10` executes Stop/Panic directly on the playback thread;
    /// all actions are also forwarded via `"sequencer-hotkey"` events without mutating the main
    /// MaaPetit window geometry.
    pub fn set_hotkeys_enabled(&self, app: AppHandle, enabled: bool) -> Result<bool, String> {
        let mut guard = self.hotkeys.lock().unwrap_or_else(|e| e.into_inner());
        if !enabled {
            guard.stop();
            return Ok(false);
        }
        if guard.is_enabled() {
            return Ok(true);
        }

        let playback = self.playback.clone();
        guard.start(move |action| {
            match action {
                HotkeyAction::PlayPause => {
                    let _ = playback.send(PlaybackCmd::TogglePlayPause {
                        allow_elevation_prompt: true,
                    });
                }
                HotkeyAction::StopPanic => {
                    let _ = playback.send(PlaybackCmd::Stop);
                }
                HotkeyAction::ToggleMiniMode | HotkeyAction::TogglePopup => {}
            }
            playback.broadcast_hotkey(action);
            let _ = app.emit(EVENT_HOTKEY, SequencerHotkeyEvent { action });
        })?;
        Ok(true)
    }

    /// Subscribes to the coalescing playback telemetry watch channel.
    pub fn subscribe_telemetry(&self) -> watch::Receiver<PlaybackTelemetry> {
        self.playback.subscribe_telemetry()
    }

    /// Subscribes to preview-edge and hotkey stream events.
    pub fn subscribe_stream(&self) -> broadcast::Receiver<SequencerStreamEvent> {
        self.playback.subscribe_stream()
    }

    /// Idempotently stops global hotkeys, releases all keys, and shuts down the playback thread.
    pub fn shutdown(&self) {
        self.hotkeys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop();
        self.playback.shutdown();
    }
}

/// Checks CLI arguments for `--seq-injector <port> <token>` and runs the headless elevated
/// injector worker on Windows.
///
/// Returns `Some(exit_code)` whenever `--seq-injector` is present (including malformed arguments
/// so the process never falls through to GUI/UAC startup), or `None` for normal app startup.
#[cfg(windows)]
pub fn maybe_run_injector_cli() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(INJECTOR_CLI_FLAG) {
        return None;
    }
    let Some(port_str) = args.next() else {
        return Some(1);
    };
    let Some(token_str) = args.next() else {
        return Some(1);
    };
    let (Ok(port), Ok(token)) = (port_str.parse::<u16>(), token_str.parse::<u64>()) else {
        return Some(1);
    };
    platform::run_injector_worker(port, token);
    Some(0)
}
