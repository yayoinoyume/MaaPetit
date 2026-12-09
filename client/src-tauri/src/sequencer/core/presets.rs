//! Built-in starter patterns reflecting Petit Planet's real instrument mechanics.

use super::{Instrument, LoopRange, NoteEvent, Sequence, TimeSig, TimingConfig, PPQ};

/// Builds the 4 starter sequences bundled with the sequencer (one per stage instrument).
/// Returns the single starter preset matching `instrument` without allocating the other presets.
pub fn default_preset_for(instrument: Instrument) -> Sequence {
    match instrument {
        Instrument::Guitar => guitar_preset(),
        Instrument::Recorder => recorder_preset(),
        Instrument::Maracas => maracas_preset(),
        Instrument::Snare => snare_preset(),
    }
}

pub fn builtin_presets() -> Vec<Sequence> {
    vec![
        guitar_preset(),
        recorder_preset(),
        snare_preset(),
        maracas_preset(),
    ]
}

fn guitar_preset() -> Sequence {
    let q = PPQ;
    let h = PPQ * 2;
    let bar = PPQ * 4;

    let raw: [(u8, u32, u32); 11] = [
        (0, 0, h),
        (0, h, q),
        (0, h + q, q),
        (4, bar, h),
        (4, bar + h, q),
        (4, bar + h + q, q),
        (5, bar * 2, h),
        (5, bar * 2 + h, q),
        (5, bar * 2 + h + q, q),
        (3, bar * 3, h),
        (6, bar * 3 + h, h),
    ];

    let notes = raw
        .iter()
        .enumerate()
        .map(|(i, &(lane, start_tick, duration_ticks))| NoteEvent {
            id: (i + 1) as u32,
            lane,
            start_tick,
            duration_ticks,
        })
        .collect();

    Sequence {
        name: "Starlight Porch".to_string(),
        instrument: Instrument::Guitar,
        bpm: 108.0,
        time_sig: TimeSig::COMMON,
        length_ticks: bar * 4,
        loop_enabled: true,
        loop_range: Some(LoopRange {
            start_tick: 0,
            end_tick: bar * 4,
        }),
        timing: TimingConfig::default(),
        notes,
    }
}

fn recorder_preset() -> Sequence {
    let q = PPQ;
    let e = PPQ / 2;
    let bar = PPQ * 4;
    let raw: [(u8, u32, u32); 12] = [
        (0, 0, q + e),
        (2, q + e, e),
        (4, q * 2, q * 2),
        (5, bar, q),
        (4, bar + q, q),
        (2, bar + q * 2, q * 2),
        (3, bar * 2, q + e),
        (2, bar * 2 + q + e, e),
        (1, bar * 2 + q * 2, q),
        (2, bar * 2 + q * 3, q),
        (0, bar * 3, q * 3),
        (4, bar * 3 + q * 3, q),
    ];
    let notes = raw
        .iter()
        .enumerate()
        .map(|(i, &(lane, start_tick, duration_ticks))| NoteEvent {
            id: (i + 1) as u32,
            lane,
            start_tick,
            duration_ticks,
        })
        .collect();

    Sequence {
        name: "Breezy Meadow".to_string(),
        instrument: Instrument::Recorder,
        bpm: 100.0,
        time_sig: TimeSig::COMMON,
        length_ticks: bar * 4,
        loop_enabled: true,
        loop_range: Some(LoopRange {
            start_tick: 0,
            end_tick: bar * 4,
        }),
        timing: TimingConfig::default(),
        notes,
    }
}

fn snare_preset() -> Sequence {
    let s = PPQ / 4;
    let bar = PPQ * 4;
    let pattern: [(u8, u32); 14] = [
        (0, 0),
        (1, s * 2),
        (0, s * 4),
        (1, s * 6),
        (1, s * 7),
        (0, s * 8),
        (1, s * 10),
        (0, s * 12),
        (1, s * 14),
        (0, bar),
        (1, bar + s * 2),
        (0, bar + s * 4),
        (0, bar + s * 10),
        (1, bar + s * 12),
    ];
    let notes = pattern
        .iter()
        .enumerate()
        .map(|(i, &(lane, start_tick))| NoteEvent {
            id: (i + 1) as u32,
            lane,
            start_tick,
            duration_ticks: s,
        })
        .collect();

    Sequence {
        name: "Campfire Groove".to_string(),
        instrument: Instrument::Snare,
        bpm: 112.0,
        time_sig: TimeSig::COMMON,
        length_ticks: bar * 2,
        loop_enabled: true,
        loop_range: Some(LoopRange {
            start_tick: 0,
            end_tick: bar * 2,
        }),
        timing: TimingConfig::default(),
        notes,
    }
}

fn maracas_preset() -> Sequence {
    let e = PPQ / 2;
    let s = PPQ / 4;
    let bar = PPQ * 4;
    let pattern: [(u8, u32); 12] = [
        (0, 0),
        (0, e),
        (1, e * 2),
        (0, e * 4),
        (0, e * 5),
        (1, e * 6),
        (0, bar),
        (1, bar + e * 2),
        (0, bar + e * 3),
        (0, bar + e * 4),
        (1, bar + e * 6),
        (0, bar + e * 7),
    ];
    let notes = pattern
        .iter()
        .enumerate()
        .map(|(i, &(lane, start_tick))| NoteEvent {
            id: (i + 1) as u32,
            lane,
            start_tick,
            duration_ticks: s,
        })
        .collect();

    Sequence {
        name: "Sunny Shake".to_string(),
        instrument: Instrument::Maracas,
        bpm: 118.0,
        time_sig: TimeSig::COMMON,
        length_ticks: bar * 2,
        loop_enabled: true,
        loop_range: Some(LoopRange {
            start_tick: 0,
            end_tick: bar * 2,
        }),
        timing: TimingConfig::default(),
        notes,
    }
}
