//! Non-destructive monophonic overlap detector for the Recorder piano roll hint system.

use serde::{Deserialize, Serialize};

use super::{Instrument, InstrumentVoice, NoteEvent};

/// Non-blocking editor hint identifying two overlapping notes on a monophonic instrument (`Recorder`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlapHint {
    /// Note ID of the earlier note whose tail overlaps `second_id`.
    pub first_id: u32,
    /// Note ID of the later note starting before `first_id` ends.
    pub second_id: u32,
    /// Inclusive start tick of the overlap span.
    pub overlap_start_tick: u32,
    /// Exclusive end tick of the overlap span.
    pub overlap_end_tick: u32,
}

/// Detects overlapping note pairs for monophonic instruments without mutating or rejecting notes.
///
/// Touching notes (`first.end == second.start`) are not considered overlaps.
/// Maximum overlap hints returned to prevent O(n^2) memory spikes on adversarial input.
pub const MAX_OVERLAP_HINTS: usize = 1024;

pub fn detect_overlaps(instrument: Instrument, notes: &[NoteEvent]) -> Vec<OverlapHint> {
    if instrument.voice() != InstrumentVoice::MonophonicMelody || notes.len() < 2 {
        return Vec::new();
    }

    let mut ordered: Vec<(u32, u32, u32)> = notes
        .iter()
        .map(|n| {
            (
                n.start_tick,
                n.start_tick.saturating_add(n.duration_ticks.max(1)),
                n.id,
            )
        })
        .collect();
    ordered.sort_unstable_by_key(|&(start, end, id)| (start, end, id));

    let mut hints = Vec::new();
    for i in 0..ordered.len() {
        let (_, end_a, id_a) = ordered[i];
        for &(start_b, end_b, id_b) in &ordered[i + 1..] {
            if start_b >= end_a {
                break;
            }
            hints.push(OverlapHint {
                first_id: id_a,
                second_id: id_b,
                overlap_start_tick: start_b,
                overlap_end_tick: end_a.min(end_b),
            });
            if hints.len() >= MAX_OVERLAP_HINTS {
                return hints;
            }
        }
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequencer::core::PPQ;

    #[test]
    fn flags_recorder_overlaps_but_allows_touching_notes() {
        let notes = vec![
            NoteEvent {
                id: 1,
                lane: 0,
                start_tick: 0,
                duration_ticks: PPQ * 2,
            },
            NoteEvent {
                id: 2,
                lane: 2,
                start_tick: PPQ,
                duration_ticks: PPQ * 2,
            },
            NoteEvent {
                id: 3,
                lane: 4,
                start_tick: PPQ * 3,
                duration_ticks: PPQ,
            },
        ];
        let hints = detect_overlaps(Instrument::Recorder, &notes);
        assert_eq!(hints.len(), 1);
        assert_eq!(
            hints[0],
            OverlapHint {
                first_id: 1,
                second_id: 2,
                overlap_start_tick: PPQ,
                overlap_end_tick: PPQ * 2,
            }
        );
        assert!(detect_overlaps(Instrument::Guitar, &notes).is_empty());
    }
}
