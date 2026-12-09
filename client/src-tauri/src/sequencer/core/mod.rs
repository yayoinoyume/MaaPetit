//! Pure domain model, MIDI importer, overlap detector, and frame-safe keyboard scheduler
//! for the Petit Planet chord & note sequencer.

pub mod keymap;
pub mod midi;
pub mod overlap;
pub mod presets;
pub mod scheduler;

use serde::{Deserialize, Serialize};

pub use keymap::{
    GateMode, Instrument, InstrumentVoice, KeyIndex, KeyMask, KeyMaskIter, KeySpec, LaneSpec,
    KEY_SPECS,
};
pub use midi::{
    import_midi, inspect_midi, AccidentalPolicy, GuitarMidiMode, MidiError, MidiImportOptions,
    MidiSummary, MidiTrackInfo, QuantizeGrid, PITCH_CLASS_NAMES,
};
pub use overlap::{detect_overlaps, OverlapHint, MAX_OVERLAP_HINTS};
pub use presets::{builtin_presets, default_preset_for};
pub use scheduler::{
    compile_timeline, ticks_to_us, us_to_ticks, CompiledTimeline, EdgeKind, TimedEdge,
};

/// Internal sequencer resolution: ticks per quarter note (divisible by 2, 3, 4, 6, 8, 12, 16, 32).
pub const PPQ: u32 = 480;

/// Minimum allowed tempo in beats per minute.
pub const MIN_BPM: f32 = 30.0;

/// Maximum allowed tempo in beats per minute.
pub const MAX_BPM: f32 = 300.0;

/// Clamps a user-supplied tempo to `[MIN_BPM, MAX_BPM]`, falling back to `120.0` on NaN.
#[inline(always)]
pub fn clamp_bpm(bpm: f32) -> f32 {
    if bpm.is_finite() {
        bpm.clamp(MIN_BPM, MAX_BPM)
    } else {
        120.0
    }
}

/// Musical time signature used by the piano roll ruler and measure count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSig {
    /// Beats per measure (e.g., `4` in `4/4`).
    pub numerator: u8,
    /// Note value representing one beat (`4` = quarter note, `8` = eighth note).
    pub denominator: u8,
}

impl TimeSig {
    /// Standard `4/4` common time.
    pub const COMMON: Self = Self {
        numerator: 4,
        denominator: 4,
    };

    /// Returns the number of sequencer ticks in one complete measure.
    #[inline(always)]
    pub const fn ticks_per_bar(self) -> u32 {
        let num = if self.numerator == 0 {
            4
        } else {
            self.numerator as u32
        };
        let den = match self.denominator {
            2 | 4 | 8 | 16 => self.denominator as u32,
            _ => 4,
        };
        (PPQ * 4 * num) / den
    }
}

impl Default for TimeSig {
    fn default() -> Self {
        Self::COMMON
    }
}

/// Inclusive-start, exclusive-end playback loop range in sequencer ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopRange {
    /// Loop start tick.
    pub start_tick: u32,
    /// Loop end tick (must exceed `start_tick` to be active).
    pub end_tick: u32,
}

/// Keyboard injection timing parameters tuned for Unity frame polling safety.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingConfig {
    /// Minimum key-down duration in milliseconds (guarantees >= 2 frames at 60 FPS).
    pub min_hold_ms: u16,
    /// Minimum released gap before retriggering the exact same physical key.
    pub min_retrigger_gap_ms: u16,
    /// Optional count-in beats before playback starts (`0` = immediate).
    pub count_in_beats: u8,
}

impl Default for TimingConfig {
    fn default() -> Self {
        Self {
            min_hold_ms: 38,
            min_retrigger_gap_ms: 24,
            count_in_beats: 0,
        }
    }
}

/// Single chord hit, melody note, or percussion strike placed on the piano roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteEvent {
    /// Stable UI identifier within a [`Sequence`].
    pub id: u32,
    /// Zero-based lane index (`0..7` Guitar/Recorder, `0..2` Maracas/Snare).
    pub lane: u8,
    /// Start position in sequencer ticks (`PPQ = 480`).
    pub start_tick: u32,
    /// Duration in sequencer ticks (drives key hold on Recorder; visual phrasing on Guitar).
    pub duration_ticks: u32,
}

/// Complete editable and serializable Petit Planet sequence (`.ppseq.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sequence {
    /// User-visible title of the sequence.
    pub name: String,
    /// Active stage instrument determining keymap and sustain vs pulse behavior.
    pub instrument: Instrument,
    /// Playback tempo in beats per minute (`30.0..=300.0`).
    pub bpm: f32,
    /// Meter shown on the piano roll ruler.
    pub time_sig: TimeSig,
    /// Total sequence length in ticks.
    pub length_ticks: u32,
    /// Whether playback wraps around the active loop or full length.
    pub loop_enabled: bool,
    /// Optional A-B loop window inside `[0, length_ticks]`.
    pub loop_range: Option<LoopRange>,
    /// Unity-safe key gate settings.
    pub timing: TimingConfig,
    /// Unordered or sorted list of notes on the piano roll.
    pub notes: Vec<NoteEvent>,
}

impl Sequence {
    /// Returns the effective `(start_tick, end_tick)` window played during playback.
    pub fn effective_window(&self) -> (u32, u32) {
        let min_len = self.time_sig.ticks_per_bar();
        let max_note_end = self
            .notes
            .iter()
            .map(|n| n.start_tick.saturating_add(n.duration_ticks.max(1)))
            .max()
            .unwrap_or(min_len);
        let total_len = self.length_ticks.max(max_note_end).max(min_len);

        if self.loop_enabled {
            if let Some(lr) = self.loop_range {
                if lr.start_tick < total_len && lr.end_tick > lr.start_tick {
                    return (
                        lr.start_tick,
                        lr.end_tick.min(total_len).max(lr.start_tick + 1),
                    );
                }
            }
        }
        (0, total_len)
    }
}
