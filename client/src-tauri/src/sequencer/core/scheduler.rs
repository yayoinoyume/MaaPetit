//! Pure, deterministic keyboard event scheduler with Unity frame-boundary safety.

use super::keymap::{GateMode, KeyIndex};
use super::{clamp_bpm, Sequence, PPQ};

/// Absolute floor for a key-down pulse (16 ms ≈ 1 frame at 60 FPS) when compressed by dense retriggers.
const MIN_EMERGENCY_HOLD_US: u64 = 16_000;

/// Direction of a single key state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeKind {
    /// Release key (`KEYEVENTF_KEYUP`); ordered before `Down` at equal timestamps.
    Up = 0,
    /// Press key down.
    Down = 1,
}

/// Single scheduled physical key transition relative to the playback window start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedEdge {
    /// Offset from the playback window start in microseconds.
    pub time_us: u64,
    /// Musical tick corresponding to this event (for UI playhead / telemetry sync).
    pub tick: u32,
    /// Physical Petit Planet key (`A S D F J K L`).
    pub key: KeyIndex,
    /// Press or release transition.
    pub kind: EdgeKind,
}

/// Pre-compiled playback schedule ready for a monotonic real-time loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledTimeline {
    /// Window start tick (inclusive).
    pub start_tick: u32,
    /// Window end tick (exclusive).
    pub end_tick: u32,
    /// Musical length of the window in microseconds at the compiled BPM.
    pub window_duration_us: u64,
    /// Total duration including any final pulse release tail when not looping.
    pub total_duration_us: u64,
    /// Sorted, collision-free key edges.
    pub edges: Box<[TimedEdge]>,
}

/// Converts a tick delta to microseconds at `bpm`.
#[inline(always)]
pub fn ticks_to_us(ticks: u32, bpm: f32) -> u64 {
    let us_per_quarter = 60_000_000.0 / f64::from(clamp_bpm(bpm));
    ((f64::from(ticks) * us_per_quarter) / f64::from(PPQ))
        .round()
        .max(0.0) as u64
}

/// Converts a microsecond offset back into a tick delta at `bpm`.
#[inline(always)]
pub fn us_to_ticks(us: u64, bpm: f32) -> u32 {
    let quarters_per_us = f64::from(clamp_bpm(bpm)) / 60_000_000.0;
    ((us as f64) * quarters_per_us * f64::from(PPQ))
        .floor()
        .max(0.0) as u32
}

#[derive(Clone, Copy, Debug)]
struct RawInterval {
    on_us: u64,
    off_us: u64,
    on_tick: u32,
    off_tick: u32,
}

/// Compiles `seq` at `bpm` into a per-key collision-free, Unity-frame-safe [`CompiledTimeline`].
pub fn compile_timeline(seq: &Sequence, bpm: f32) -> CompiledTimeline {
    let bpm = clamp_bpm(bpm);
    let (start_tick, end_tick) = seq.effective_window();
    let window_ticks = end_tick.saturating_sub(start_tick).max(1);
    let window_duration_us = ticks_to_us(window_ticks, bpm);

    let min_hold_us = u64::from(seq.timing.min_hold_ms.clamp(16, 250)) * 1_000;
    let min_gap_us = u64::from(seq.timing.min_retrigger_gap_ms.clamp(12, 200)) * 1_000;
    let gate_mode = seq.instrument.gate_mode();

    let mut per_key: [Vec<RawInterval>; KeyIndex::COUNT] = core::array::from_fn(|_| Vec::new());

    for n in &seq.notes {
        if n.start_tick < start_tick || n.start_tick >= end_tick {
            continue;
        }
        let Some(key) = seq.instrument.key_for_lane(n.lane) else {
            continue;
        };
        let dur_ticks = n.duration_ticks.max(1);
        let on_us = ticks_to_us(n.start_tick - start_tick, bpm);
        let hold_us = match gate_mode {
            GateMode::Pulse => min_hold_us,
            GateMode::Sustain => ticks_to_us(dur_ticks, bpm).max(min_hold_us),
        };
        let mut off_us = on_us.saturating_add(hold_us);
        if seq.loop_enabled && off_us > window_duration_us {
            off_us = window_duration_us;
        }
        let off_tick = n
            .start_tick
            .saturating_add(us_to_ticks(off_us.saturating_sub(on_us), bpm))
            .min(end_tick);
        if off_us > on_us {
            per_key[key as usize].push(RawInterval {
                on_us,
                off_us,
                on_tick: n.start_tick,
                off_tick,
            });
        }
    }

    let mut edges = Vec::with_capacity(seq.notes.len() * 2);
    let mut total_duration_us = window_duration_us;

    for (key_idx, raw) in per_key.iter_mut().enumerate() {
        let Some(key) = KeyIndex::from_index(key_idx as u8) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        raw.sort_unstable_by_key(|iv| (iv.on_us, iv.off_us));

        let mut resolved: Vec<RawInterval> = Vec::with_capacity(raw.len());
        for iv in raw.iter().copied() {
            if let Some(prev) = resolved.last_mut() {
                if iv.on_us < prev.on_us.saturating_add(MIN_EMERGENCY_HOLD_US + min_gap_us) {
                    if gate_mode == GateMode::Sustain && iv.off_us > prev.off_us {
                        prev.off_us = iv.off_us;
                        prev.off_tick = iv.off_tick;
                    }
                    continue;
                }
                let max_prev_off = iv.on_us.saturating_sub(min_gap_us);
                if prev.off_us > max_prev_off {
                    prev.off_us = max_prev_off.max(prev.on_us + MIN_EMERGENCY_HOLD_US);
                }
            }
            resolved.push(iv);
        }

        if seq.loop_enabled && !resolved.is_empty() {
            let first_on = resolved[0].on_us;
            if let Some(last) = resolved.last_mut() {
                let wrap_limit = first_on
                    .saturating_add(window_duration_us)
                    .saturating_sub(min_gap_us);
                if last.off_us > wrap_limit {
                    last.off_us = wrap_limit.max(last.on_us.saturating_add(MIN_EMERGENCY_HOLD_US));
                    if last.off_us > window_duration_us {
                        last.off_us = window_duration_us;
                    }
                }
            }
        }

        for iv in resolved {
            if !seq.loop_enabled && iv.off_us > total_duration_us {
                total_duration_us = iv.off_us;
            }
            edges.push(TimedEdge {
                time_us: iv.on_us,
                tick: iv.on_tick,
                key,
                kind: EdgeKind::Down,
            });
            edges.push(TimedEdge {
                time_us: iv.off_us,
                tick: iv.off_tick,
                key,
                kind: EdgeKind::Up,
            });
        }
    }

    edges.sort_unstable_by_key(|e| (e.time_us, e.kind, e.key));

    CompiledTimeline {
        start_tick,
        end_tick,
        window_duration_us,
        total_duration_us,
        edges: edges.into_boxed_slice(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequencer::core::{Instrument, LoopRange, NoteEvent, TimeSig, TimingConfig};

    fn base_seq(instrument: Instrument) -> Sequence {
        Sequence {
            name: "test".to_string(),
            instrument,
            bpm: 120.0,
            time_sig: TimeSig::COMMON,
            length_ticks: PPQ * 4,
            loop_enabled: false,
            loop_range: None,
            timing: TimingConfig {
                min_hold_ms: 38,
                min_retrigger_gap_ms: 24,
                count_in_beats: 0,
            },
            notes: Vec::new(),
        }
    }

    #[test]
    fn recorder_sustains_and_trims_same_key_retrigger_but_passes_through_cross_key_overlaps() {
        let mut seq = base_seq(Instrument::Recorder);
        seq.notes.push(NoteEvent {
            id: 1,
            lane: 0,
            start_tick: 0,
            duration_ticks: PPQ,
        });
        seq.notes.push(NoteEvent {
            id: 2,
            lane: 0,
            start_tick: PPQ,
            duration_ticks: PPQ,
        });
        seq.notes.push(NoteEvent {
            id: 3,
            lane: 2,
            start_tick: PPQ / 2,
            duration_ticks: PPQ,
        });

        let tl = compile_timeline(&seq, 120.0);
        let first_a_up = tl
            .edges
            .iter()
            .find(|e| e.key == KeyIndex::A && e.kind == EdgeKind::Up)
            .unwrap();
        assert_eq!(first_a_up.time_us, 500_000 - 24_000);
        let d_down = tl
            .edges
            .iter()
            .find(|e| e.key == KeyIndex::D && e.kind == EdgeKind::Down)
            .unwrap();
        let d_up = tl
            .edges
            .iter()
            .find(|e| e.key == KeyIndex::D && e.kind == EdgeKind::Up)
            .unwrap();
        assert_eq!(d_down.time_us, 250_000);
        assert_eq!(d_up.time_us, 750_000);
    }

    #[test]
    fn guitar_fires_single_key_pulse_regardless_of_visual_chord_length() {
        let mut seq = base_seq(Instrument::Guitar);
        seq.notes.push(NoteEvent {
            id: 1,
            lane: 0,
            start_tick: 0,
            duration_ticks: PPQ * 2,
        });
        seq.notes.push(NoteEvent {
            id: 2,
            lane: 6,
            start_tick: PPQ * 2,
            duration_ticks: PPQ * 2,
        });

        let tl = compile_timeline(&seq, 120.0);
        assert_eq!(tl.edges.len(), 4);
        assert_eq!(
            tl.edges[0],
            TimedEdge {
                time_us: 0,
                tick: 0,
                key: KeyIndex::A,
                kind: EdgeKind::Down,
            }
        );
        assert_eq!(tl.edges[1].time_us, 38_000);
        assert_eq!(tl.edges[2].key, KeyIndex::L);
        assert_eq!(tl.edges[2].time_us, 1_000_000);
    }

    #[test]
    fn loop_wraparound_leaves_retrigger_gap_before_bar_start() {
        let mut seq = base_seq(Instrument::Recorder);
        seq.loop_enabled = true;
        seq.loop_range = Some(LoopRange {
            start_tick: 0,
            end_tick: PPQ * 2,
        });
        seq.notes.push(NoteEvent {
            id: 1,
            lane: 0,
            start_tick: 0,
            duration_ticks: PPQ,
        });
        seq.notes.push(NoteEvent {
            id: 2,
            lane: 0,
            start_tick: PPQ,
            duration_ticks: PPQ,
        });

        let tl = compile_timeline(&seq, 120.0);
        let last_up = tl
            .edges
            .iter()
            .rev()
            .find(|e| e.kind == EdgeKind::Up)
            .unwrap();
        assert_eq!(last_up.time_us, 1_000_000 - 24_000);
    }
}
