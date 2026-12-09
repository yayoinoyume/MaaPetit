//! Tauri commands and shared backend helpers for the Petit Planet sequencer.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, State};

use crate::sequencer::core::{
    detect_overlaps, import_midi, inspect_midi, Instrument, MidiImportOptions, MidiSummary,
    NoteEvent, OverlapHint, Sequence,
};
use crate::sequencer::platform::{find_game_rect, focus_game_window, WindowRect};
use crate::sequencer::playback::{OutputMode, PlaybackCmd, PlaybackTelemetry};
use crate::sequencer::storage::{
    self, read_bounded_bytes, SavedSequenceSummary, MAX_MIDI_BYTES,
};
use crate::sequencer::{SequencerBootstrapData, SequencerState};

/// Returns initial presets, lane specs, current telemetry, and game window rect.
pub fn get_bootstrap_impl(state: &SequencerState) -> SequencerBootstrapData {
    state.bootstrap_data()
}

/// Returns the latest playback telemetry snapshot.
pub fn get_state_impl(state: &SequencerState) -> PlaybackTelemetry {
    state.playback().current_telemetry()
}

/// Syncs an edited sequence into the real-time playback thread.
pub fn sync_sequence_impl(state: &SequencerState, sequence: Sequence) -> Result<(), String> {
    state.playback().send(PlaybackCmd::Load(sequence))
}

/// Starts playback from `from_tick` (or current paused tick) in `output_mode`.
pub fn play_impl(
    state: &SequencerState,
    from_tick: Option<u32>,
    output_mode: OutputMode,
    allow_elevation_prompt: bool,
) -> Result<(), String> {
    state.playback().send(PlaybackCmd::Play {
        from_tick,
        output_mode,
        allow_elevation_prompt,
    })
}

/// Pauses playback and releases all currently held keys.
pub fn pause_impl(state: &SequencerState) -> Result<(), String> {
    state.playback().send(PlaybackCmd::Pause)
}

/// Stops playback, releases all keys, and rewinds to the active window start.
pub fn stop_impl(state: &SequencerState) -> Result<(), String> {
    state.playback().send(PlaybackCmd::Stop)
}

/// Updates playback tempo live without interrupting playback.
pub fn set_bpm_impl(state: &SequencerState, bpm: f32) -> Result<(), String> {
    state.playback().send(PlaybackCmd::SetBpm(bpm))
}

/// Switches between Game keyboard injection and Local Preview mode.
pub fn set_output_mode_impl(
    state: &SequencerState,
    output_mode: OutputMode,
) -> Result<(), String> {
    state.playback().send(PlaybackCmd::SetOutputMode(output_mode))
}

/// Ensures raw MIDI byte payload does not exceed [`MAX_MIDI_BYTES`].
pub fn validate_midi_size(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_MIDI_BYTES {
        return Err(format!(
            "MIDI 数据超过大小上限（最大 {} 字节）。",
            MAX_MIDI_BYTES
        ));
    }
    Ok(())
}

/// Inspects raw Standard MIDI File bytes (enforcing [`MAX_MIDI_BYTES`]).
pub fn inspect_midi_bytes_impl(bytes: &[u8]) -> Result<MidiSummary, String> {
    validate_midi_size(bytes)?;
    inspect_midi(bytes).map_err(|e| e.to_string())
}

/// Converts raw Standard MIDI File bytes into a playable [`Sequence`] (enforcing [`MAX_MIDI_BYTES`]).
pub fn import_midi_bytes_impl(
    bytes: &[u8],
    options: &MidiImportOptions,
) -> Result<Sequence, String> {
    validate_midi_size(bytes)?;
    import_midi(bytes, options).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn sequencer_get_bootstrap(state: State<'_, Arc<SequencerState>>) -> SequencerBootstrapData {
    get_bootstrap_impl(&state)
}

#[tauri::command]
pub fn sequencer_get_state(state: State<'_, Arc<SequencerState>>) -> PlaybackTelemetry {
    get_state_impl(&state)
}

#[tauri::command]
pub fn sequencer_sync_sequence(
    state: State<'_, Arc<SequencerState>>,
    sequence: Sequence,
) -> Result<(), String> {
    sync_sequence_impl(&state, sequence)
}

#[tauri::command]
pub fn sequencer_play(
    state: State<'_, Arc<SequencerState>>,
    from_tick: Option<u32>,
    output_mode: OutputMode,
) -> Result<(), String> {
    play_impl(&state, from_tick, output_mode, true)
}

#[tauri::command]
pub fn sequencer_pause(state: State<'_, Arc<SequencerState>>) -> Result<(), String> {
    pause_impl(&state)
}

#[tauri::command]
pub fn sequencer_stop(state: State<'_, Arc<SequencerState>>) -> Result<(), String> {
    stop_impl(&state)
}

#[tauri::command]
pub fn sequencer_set_bpm(state: State<'_, Arc<SequencerState>>, bpm: f32) -> Result<(), String> {
    set_bpm_impl(&state, bpm)
}

#[tauri::command]
pub fn sequencer_set_output_mode(
    state: State<'_, Arc<SequencerState>>,
    output_mode: OutputMode,
) -> Result<(), String> {
    set_output_mode_impl(&state, output_mode)
}

#[tauri::command]
pub fn sequencer_detect_overlaps(
    instrument: Instrument,
    notes: Vec<NoteEvent>,
) -> Vec<OverlapHint> {
    detect_overlaps(instrument, &notes)
}

#[tauri::command]
pub fn sequencer_inspect_midi_file(path: String) -> Result<MidiSummary, String> {
    let bytes = read_bounded_bytes(Path::new(&path), MAX_MIDI_BYTES, "MIDI")?;
    inspect_midi_bytes_impl(&bytes)
}

#[tauri::command]
pub fn sequencer_inspect_midi_bytes(bytes: Vec<u8>) -> Result<MidiSummary, String> {
    inspect_midi_bytes_impl(&bytes)
}

#[tauri::command]
pub fn sequencer_import_midi_file(
    path: String,
    options: MidiImportOptions,
) -> Result<Sequence, String> {
    let bytes = read_bounded_bytes(Path::new(&path), MAX_MIDI_BYTES, "MIDI")?;
    import_midi_bytes_impl(&bytes, &options)
}

#[tauri::command]
pub fn sequencer_import_midi_bytes(
    bytes: Vec<u8>,
    options: MidiImportOptions,
) -> Result<Sequence, String> {
    import_midi_bytes_impl(&bytes, &options)
}

#[tauri::command]
pub fn sequencer_list_sequences() -> Result<Vec<SavedSequenceSummary>, String> {
    storage::list_sequences()
}

#[tauri::command]
pub fn sequencer_load_sequence(id: String) -> Result<Sequence, String> {
    storage::load_sequence(&id)
}

#[tauri::command]
pub fn sequencer_save_sequence(
    id: String,
    sequence: Sequence,
) -> Result<SavedSequenceSummary, String> {
    storage::save_sequence(&id, &sequence)
}

#[tauri::command]
pub fn sequencer_delete_sequence(id: String) -> Result<(), String> {
    storage::delete_sequence(&id)
}

#[tauri::command]
pub fn sequencer_save_sequence_file(path: String, sequence: Sequence) -> Result<(), String> {
    storage::save_sequence_file(Path::new(&path), &sequence)
}

#[tauri::command]
pub fn sequencer_load_sequence_file(path: String) -> Result<Sequence, String> {
    storage::load_sequence_file(Path::new(&path))
}

#[tauri::command]
pub fn sequencer_get_game_rect() -> Option<WindowRect> {
    find_game_rect()
}

#[tauri::command]
pub fn sequencer_focus_game() -> bool {
    focus_game_window()
}

#[tauri::command]
pub fn sequencer_set_hotkeys_enabled(
    app: AppHandle,
    state: State<'_, Arc<SequencerState>>,
    enabled: bool,
) -> Result<bool, String> {
    state.set_hotkeys_enabled(app, enabled)
}
