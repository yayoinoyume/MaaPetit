//! Standard MIDI File (`.mid` / `.midi`) inspector and importer for Petit Planet's
//! single-key Guitar chords (`C Dm Em F G Am G7`), monophonic Recorder (`1 do`–`7 ti`),
//! and 2-key percussion (`F J`).

use midly::{Format, MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use serde::{Deserialize, Serialize};

use super::{clamp_bpm, Instrument, LoopRange, NoteEvent, Sequence, TimeSig, TimingConfig, PPQ};

/// Semitone offsets of the major diatonic scale (`1 do` .. `7 ti`).
pub(crate) const MAJOR_SCALE: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];

/// Relative pitch-class chord templates for Petit Planet's 7 Guitar keys (`C, Dm, Em, F, G, Am, G7`).
pub(crate) const GUITAR_CHORD_TEMPLATES: [(&[u8], u8); 7] = [
    (&[0, 4, 7], 0),     // 0: C  (I)
    (&[2, 5, 9], 2),     // 1: Dm (ii)
    (&[4, 7, 11], 4),    // 2: Em (iii)
    (&[5, 9, 0], 5),     // 3: F  (IV)
    (&[7, 11, 2], 7),    // 4: G  (V)
    (&[9, 0, 4], 9),     // 5: Am (vi)
    (&[7, 11, 2, 5], 7), // 6: G7 (V7)
];

/// Human-readable pitch class names for root-key selection (`0 = C` .. `11 = B`).
pub const PITCH_CLASS_NAMES: [&str; 12] = [
    "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];

/// Error returned when parsing or converting a Standard MIDI File fails.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum MidiError {
    /// Byte stream is not a valid Standard MIDI File.
    ParseFailed(String),
    /// MIDI file contained no playable notes in the selected tracks.
    NoNotesFound,
}

impl core::fmt::Display for MidiError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ParseFailed(msg) => write!(f, "MIDI parse failed: {msg}"),
            Self::NoNotesFound => write!(f, "no playable notes found in selected MIDI tracks"),
        }
    }
}

impl std::error::Error for MidiError {}

/// How chromatic accidentals outside the 7-note diatonic major scale are handled on import.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccidentalPolicy {
    /// Snap sharp/flat notes to the nearest diatonic degree (ties round down).
    #[default]
    SnapNearest,
    /// Always round accidentals down to the lower diatonic degree.
    SnapDown,
    /// Always round accidentals up to the upper diatonic degree.
    SnapUp,
    /// Skip non-diatonic notes entirely.
    Drop,
}

/// Strategy for mapping polyphonic MIDI notes onto Guitar's 7 single-key chord buttons (`C..G7`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuitarMidiMode {
    /// Match each beat/cluster's pitch classes against `{C, Dm, Em, F, G, Am, G7}` into one chord key.
    #[default]
    ChordMatchPerBeat,
    /// Map individual MIDI notes directly onto lanes `0..=6`.
    DirectNotes,
}

/// Optional rhythmic grid snapping applied during MIDI import.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuantizeGrid {
    /// Preserve exact MIDI timing (scaled to `PPQ = 480`).
    #[default]
    Off,
    /// Snap to 1/4 notes (`480` ticks).
    Quarter,
    /// Snap to 1/8 notes (`240` ticks).
    Eighth,
    /// Snap to 1/16 notes (`120` ticks).
    Sixteenth,
    /// Snap to 1/32 notes (`60` ticks).
    ThirtySecond,
}

impl QuantizeGrid {
    /// Grid step in internal sequencer ticks, or `None` when quantization is disabled.
    #[inline(always)]
    pub const fn step_ticks(self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Quarter => Some(PPQ),
            Self::Eighth => Some(PPQ / 2),
            Self::Sixteenth => Some(PPQ / 4),
            Self::ThirtySecond => Some(PPQ / 8),
        }
    }
}

/// Summary metadata for a single MIDI track displayed in the track picker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiTrackInfo {
    /// Zero-based track index in the SMF file.
    pub index: usize,
    /// Track name meta-event if present, otherwise `"Track N"`.
    pub name: String,
    /// Total note-on events in this track.
    pub note_count: u32,
    /// Lowest MIDI pitch (`0..=127`) in this track.
    pub min_pitch: u8,
    /// Highest MIDI pitch (`0..=127`) in this track.
    pub max_pitch: u8,
    /// Whether this track primarily targets GM Drum Channel 10 (0-based channel `9`).
    pub is_percussion: bool,
}

/// High-level inspection report returned before committing a MIDI import.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiSummary {
    /// Suggested sequence title (from track 0 name or default).
    pub title: String,
    /// Initial tempo in BPM detected from MIDI tempo events (defaults to `120.0`).
    pub initial_bpm: f32,
    /// Initial time signature detected from MIDI meta events (defaults to `4/4`).
    pub time_sig: TimeSig,
    /// Total length in quarter-note beats.
    pub duration_beats: f32,
    /// Recommended major key root (`0 = C` .. `11 = B`) maximizing diatonic scale fit.
    pub recommended_root: u8,
    /// Fraction (`0.0..=1.0`) of melodic notes that fit cleanly in `recommended_root` major.
    pub recommended_fit: f32,
    /// All tracks containing at least one note.
    pub tracks: Vec<MidiTrackInfo>,
}

/// User-selected options for converting a MIDI file into a Petit Planet [`Sequence`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiImportOptions {
    /// Target stage instrument (`Guitar`, `Recorder`, `Maracas`, `Snare`).
    pub instrument: Instrument,
    /// Track indices to include; empty means include all compatible tracks automatically.
    #[serde(default)]
    pub selected_tracks: Vec<usize>,
    /// Major-scale tonic (`0 = C` .. `11 = B`), or `None` to use auto-detected best root.
    #[serde(default)]
    pub root_key: Option<u8>,
    /// Additional semitone transposition applied before scale mapping (`-12..=12`).
    #[serde(default)]
    pub transpose: i8,
    /// Strategy for notes falling outside the 7-note major scale.
    #[serde(default)]
    pub accidental_policy: AccidentalPolicy,
    /// Strategy for mapping polyphonic MIDI onto Guitar's single-key chords.
    #[serde(default)]
    pub guitar_mode: GuitarMidiMode,
    /// Optional rhythmic quantization on import.
    #[serde(default)]
    pub quantize: QuantizeGrid,
    /// Optional sequence title override (e.g., imported filename stem).
    #[serde(default)]
    pub title_override: Option<String>,
}

impl Default for MidiImportOptions {
    fn default() -> Self {
        Self {
            instrument: Instrument::Recorder,
            selected_tracks: Vec::new(),
            root_key: None,
            transpose: 0,
            accidental_policy: AccidentalPolicy::SnapNearest,
            guitar_mode: GuitarMidiMode::ChordMatchPerBeat,
            quantize: QuantizeGrid::Off,
            title_override: None,
        }
    }
}

/// Extracted raw MIDI note in internal `PPQ = 480` ticks.
#[derive(Clone, Copy, Debug)]
struct ExtractedNote {
    track: usize,
    channel: u8,
    pitch: u8,
    start_tick: u32,
    duration_ticks: u32,
}

/// Intermediate parsed representation shared by [`inspect_midi`] and [`import_midi`].
struct ParsedMidi {
    title: String,
    initial_bpm: f32,
    time_sig: TimeSig,
    tracks: Vec<MidiTrackInfo>,
    notes: Vec<ExtractedNote>,
}

/// Parses an SMF byte slice into normalized internal `PPQ = 480` notes and metadata.
fn parse_smf(bytes: &[u8]) -> Result<ParsedMidi, MidiError> {
    let smf = Smf::parse(bytes).map_err(|e| MidiError::ParseFailed(e.to_string()))?;
    let ticks_per_quarter: f64 = match smf.header.timing {
        Timing::Metrical(ppq) => f64::from(ppq.as_int().max(1)),
        Timing::Timecode(fps, subframe) => f64::from(fps.as_f32()) * f64::from(subframe.max(1)),
    };
    let tick_scale = f64::from(PPQ) / ticks_per_quarter;

    let mut title = String::new();
    let mut initial_bpm: Option<f32> = None;
    let mut time_sig = TimeSig::COMMON;
    let mut tracks = Vec::new();
    let mut notes = Vec::new();

    for (track_idx, events) in smf.tracks.iter().enumerate() {
        let mut abs_raw_tick: u64 = 0;
        let mut track_name = String::new();
        let mut active: [[Option<u64>; 128]; 16] = [[None; 128]; 16];
        let mut track_notes: Vec<ExtractedNote> = Vec::new();
        let mut drum_hits: u32 = 0;
        let mut min_pitch: u8 = 127;
        let mut max_pitch: u8 = 0;

        for ev in events {
            abs_raw_tick = abs_raw_tick.saturating_add(u64::from(ev.delta.as_int()));
            match ev.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(raw_name)) => {
                    if let Ok(s) = core::str::from_utf8(raw_name) {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            if track_name.is_empty() {
                                track_name = trimmed.to_string();
                            }
                            if track_idx == 0 && title.is_empty() {
                                title = trimmed.to_string();
                            }
                        }
                    }
                }
                TrackEventKind::Meta(MetaMessage::Tempo(us_per_q)) => {
                    if initial_bpm.is_none() {
                        let us = us_per_q.as_int().max(1) as f64;
                        initial_bpm = Some(clamp_bpm((60_000_000.0 / us) as f32));
                    }
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den_pow, _, _)) => {
                    let den = 1u8.checked_shl(u32::from(den_pow)).unwrap_or(4);
                    if num > 0 && matches!(den, 2 | 4 | 8 | 16) {
                        time_sig = TimeSig {
                            numerator: num,
                            denominator: den,
                        };
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int() as usize;
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            let p = key.as_int() as usize;
                            if let Some(prev_start) = active[ch][p].replace(abs_raw_tick) {
                                push_note(
                                    &mut track_notes,
                                    track_idx,
                                    ch as u8,
                                    p as u8,
                                    prev_start,
                                    abs_raw_tick,
                                    tick_scale,
                                );
                            }
                            if ch == 9 {
                                drum_hits += 1;
                            }
                            min_pitch = min_pitch.min(p as u8);
                            max_pitch = max_pitch.max(p as u8);
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            let p = key.as_int() as usize;
                            if let Some(start_raw) = active[ch][p].take() {
                                push_note(
                                    &mut track_notes,
                                    track_idx,
                                    ch as u8,
                                    p as u8,
                                    start_raw,
                                    abs_raw_tick,
                                    tick_scale,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        for (ch, pitches) in active.iter_mut().enumerate() {
            for (p, slot) in pitches.iter_mut().enumerate() {
                if let Some(start_raw) = slot.take() {
                    push_note(
                        &mut track_notes,
                        track_idx,
                        ch as u8,
                        p as u8,
                        start_raw,
                        abs_raw_tick.max(start_raw + 1),
                        tick_scale,
                    );
                }
            }
        }

        if !track_notes.is_empty() {
            let count = track_notes.len() as u32;
            let is_percussion = drum_hits * 2 >= count;
            if track_name.is_empty() {
                track_name = if smf.header.format == Format::SingleTrack {
                    "Main Track".to_string()
                } else {
                    format!("Track {}", track_idx + 1)
                };
            }
            tracks.push(MidiTrackInfo {
                index: track_idx,
                name: track_name,
                note_count: count,
                min_pitch,
                max_pitch,
                is_percussion,
            });
            notes.extend(track_notes);
        }
    }

    if title.is_empty() {
        title = "Imported MIDI".to_string();
    }

    Ok(ParsedMidi {
        title,
        initial_bpm: initial_bpm.unwrap_or(120.0),
        time_sig,
        tracks,
        notes,
    })
}

#[inline(always)]
fn push_note(
    dst: &mut Vec<ExtractedNote>,
    track: usize,
    channel: u8,
    pitch: u8,
    start_raw: u64,
    end_raw: u64,
    tick_scale: f64,
) {
    let start_tick = ((start_raw as f64) * tick_scale).round() as u32;
    let end_tick = ((end_raw as f64) * tick_scale).round() as u32;
    let duration_ticks = end_tick.saturating_sub(start_tick).max(PPQ / 16);
    dst.push(ExtractedNote {
        track,
        channel,
        pitch,
        start_tick,
        duration_ticks,
    });
}

fn detect_best_major_root(notes: &[ExtractedNote]) -> (u8, f32) {
    let mut pitch_hist = [0u32; 12];
    let mut total = 0u32;
    for n in notes {
        if n.channel == 9 {
            continue;
        }
        pitch_hist[(n.pitch % 12) as usize] += 1;
        total += 1;
    }
    if total == 0 {
        return (0, 1.0);
    }

    let mut best_root = 0u8;
    let mut best_score = 0u64;
    let mut best_in_scale = 0u32;

    for root in 0..12u8 {
        let mut in_scale = 0u32;
        for &offset in &MAJOR_SCALE {
            in_scale += pitch_hist[((root + offset) % 12) as usize];
        }
        let tonic_bonus = pitch_hist[root as usize];
        let dominant_bonus = pitch_hist[((root + 7) % 12) as usize];
        let score =
            u64::from(in_scale) * 1_000 + u64::from(tonic_bonus) * 3 + u64::from(dominant_bonus);
        if score > best_score {
            best_score = score;
            best_root = root;
            best_in_scale = in_scale;
        }
    }

    (best_root, best_in_scale as f32 / total as f32)
}

/// Inspects a Standard MIDI File and returns track summaries, tempo, and auto-detected key root.
pub fn inspect_midi(bytes: &[u8]) -> Result<MidiSummary, MidiError> {
    let parsed = parse_smf(bytes)?;
    if parsed.notes.is_empty() {
        return Err(MidiError::NoNotesFound);
    }
    let max_end = parsed
        .notes
        .iter()
        .map(|n| n.start_tick.saturating_add(n.duration_ticks))
        .max()
        .unwrap_or(PPQ * 4);
    let (recommended_root, recommended_fit) = detect_best_major_root(&parsed.notes);

    Ok(MidiSummary {
        title: parsed.title,
        initial_bpm: parsed.initial_bpm,
        time_sig: parsed.time_sig,
        duration_beats: max_end as f32 / PPQ as f32,
        recommended_root,
        recommended_fit,
        tracks: parsed.tracks,
    })
}

fn match_guitar_chord_lane(cluster: &[ExtractedNote], root: u8, transpose: i8) -> u8 {
    let mut pc_mask = 0u16;
    let mut lowest_pitch = u8::MAX;
    let mut bass_rel = 0u8;

    for n in cluster {
        let shifted = (i16::from(n.pitch) + i16::from(transpose)).clamp(0, 127) as u8;
        let rel = (shifted + 12 - root) % 12;
        pc_mask |= 1u16 << rel;
        if shifted < lowest_pitch {
            lowest_pitch = shifted;
            bass_rel = rel;
        }
    }

    let mut best_lane = 0u8;
    let mut best_score = i32::MIN;
    for (lane, &(tones, chord_root)) in GUITAR_CHORD_TEMPLATES.iter().enumerate() {
        let mut matched = 0i32;
        for &tone in tones {
            if (pc_mask & (1u16 << tone)) != 0 {
                matched += 1;
            }
        }
        let mut score = matched * 100 - (tones.len() as i32 - matched) * 20;
        if bass_rel == chord_root {
            score += 45;
        }
        if lane == 6 && (pc_mask & (1u16 << 5)) != 0 && (pc_mask & (1u16 << 7)) != 0 {
            score += 30;
        }
        if score > best_score {
            best_score = score;
            best_lane = lane as u8;
        }
    }
    best_lane
}

/// Maximum sequence length in internal ticks accepted from MIDI import (~2048 bars of 4/4).
pub(crate) const MAX_MIDI_TICKS: u32 = PPQ * 4 * 2048;

#[inline(always)]
pub(crate) fn snap_tick(value: u32, step: u32) -> u32 {
    if step <= 1 {
        return value.min(MAX_MIDI_TICKS);
    }
    let snapped = ((u64::from(value) + u64::from(step / 2)) / u64::from(step)) * u64::from(step);
    snapped.min(u64::from(MAX_MIDI_TICKS)) as u32
}

/// Converts a MIDI file into a playable Petit Planet [`Sequence`] using `options`.
pub fn import_midi(bytes: &[u8], options: &MidiImportOptions) -> Result<Sequence, MidiError> {
    let parsed = parse_smf(bytes)?;
    if parsed.notes.is_empty() {
        return Err(MidiError::NoNotesFound);
    }

    let selected: Vec<ExtractedNote> = if options.selected_tracks.is_empty() {
        if options.instrument.is_seven_key() {
            let non_drum: Vec<_> = parsed
                .notes
                .iter()
                .copied()
                .filter(|n| n.channel != 9)
                .collect();
            if non_drum.is_empty() {
                parsed.notes.clone()
            } else {
                non_drum
            }
        } else {
            let drum: Vec<_> = parsed
                .notes
                .iter()
                .copied()
                .filter(|n| n.channel == 9)
                .collect();
            if drum.is_empty() {
                parsed.notes.clone()
            } else {
                drum
            }
        }
    } else {
        parsed
            .notes
            .iter()
            .copied()
            .filter(|n| options.selected_tracks.contains(&n.track))
            .collect()
    };

    if selected.is_empty() {
        return Err(MidiError::NoNotesFound);
    }

    let root = options
        .root_key
        .map(|r| r % 12)
        .unwrap_or_else(|| detect_best_major_root(&selected).0);

    let quant_step = options.quantize.step_ticks();
    let mut mapped: Vec<(u32, u8, u32)> = Vec::with_capacity(selected.len());

    if options.instrument == Instrument::Guitar
        && options.guitar_mode == GuitarMidiMode::ChordMatchPerBeat
    {
        let bucket = quant_step.unwrap_or(PPQ);
        let mut by_slot: Vec<(u32, ExtractedNote)> = selected
            .iter()
            .copied()
            .map(|n| (snap_tick(n.start_tick, bucket), n))
            .collect();
        by_slot.sort_unstable_by_key(|&(slot, _)| slot);

        let mut i = 0usize;
        while i < by_slot.len() {
            let slot_tick = by_slot[i].0;
            let start_i = i;
            let mut max_dur = bucket;
            while i < by_slot.len() && by_slot[i].0 == slot_tick {
                max_dur = max_dur.max(by_slot[i].1.duration_ticks);
                i += 1;
            }
            let cluster: Vec<ExtractedNote> = by_slot[start_i..i].iter().map(|&(_, n)| n).collect();
            let lane = match_guitar_chord_lane(&cluster, root, options.transpose);
            let snapped_dur = snap_tick(max_dur, bucket).max(bucket);
            mapped.push((slot_tick, lane, snapped_dur));
        }
    } else {
        let median_pitch = if !options.instrument.is_seven_key() {
            let mut pitches: Vec<u8> = selected.iter().map(|n| n.pitch).collect();
            pitches.sort_unstable();
            pitches[pitches.len() / 2]
        } else {
            60
        };

        for n in selected {
            let lane = if options.instrument.is_seven_key() {
                let shifted =
                    (i16::from(n.pitch) + i16::from(options.transpose)).clamp(0, 127) as u8;
                let rel = (shifted + 12 - root) % 12;
                match map_semitone_to_diatonic(rel, options.accidental_policy) {
                    Some(l) => l,
                    None => continue,
                }
            } else {
                map_percussion_lane(options.instrument, n.channel, n.pitch, median_pitch)
            };

            let start_tick = match quant_step {
                Some(step) => snap_tick(n.start_tick, step),
                None => n.start_tick,
            };
            let duration_ticks = if !options.instrument.is_seven_key() {
                PPQ / 4
            } else {
                match quant_step {
                    Some(step) => snap_tick(n.duration_ticks, step).max(step),
                    None => n.duration_ticks.max(PPQ / 16),
                }
            };
            mapped.push((start_tick, lane, duration_ticks));
        }
    }

    if mapped.is_empty() {
        return Err(MidiError::NoNotesFound);
    }

    mapped.sort_unstable_by_key(|&(start, lane, dur)| (start, lane, core::cmp::Reverse(dur)));
    let mut notes: Vec<NoteEvent> = Vec::with_capacity(mapped.len());
    let mut next_id = 1u32;
    for (start_tick, lane, duration_ticks) in mapped {
        if let Some(prev) = notes.last() {
            if prev.start_tick == start_tick && prev.lane == lane {
                continue;
            }
        }
        notes.push(NoteEvent {
            id: next_id,
            lane,
            start_tick,
            duration_ticks,
        });
        next_id += 1;
    }

    let bar_ticks = u64::from(parsed.time_sig.ticks_per_bar().max(1));
    let max_end = notes
        .iter()
        .map(|n| u64::from(n.start_tick) + u64::from(n.duration_ticks))
        .max()
        .unwrap_or(bar_ticks)
        .min(u64::from(MAX_MIDI_TICKS));
    let bars = max_end.div_ceil(bar_ticks).max(1);
    let length_ticks = bars.saturating_mul(bar_ticks).min(u64::from(u32::MAX)) as u32;

    let name = options
        .title_override
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(parsed.title);

    Ok(Sequence {
        name,
        instrument: options.instrument,
        bpm: parsed.initial_bpm,
        time_sig: parsed.time_sig,
        length_ticks,
        loop_enabled: false,
        loop_range: Some(LoopRange {
            start_tick: 0,
            end_tick: length_ticks,
        }),
        timing: TimingConfig::default(),
        notes,
    })
}

#[inline(always)]
const fn map_semitone_to_diatonic(semitone: u8, policy: AccidentalPolicy) -> Option<u8> {
    match semitone {
        0 => Some(0),
        2 => Some(1),
        4 => Some(2),
        5 => Some(3),
        7 => Some(4),
        9 => Some(5),
        11 => Some(6),
        1 => match policy {
            AccidentalPolicy::SnapDown | AccidentalPolicy::SnapNearest => Some(0),
            AccidentalPolicy::SnapUp => Some(1),
            AccidentalPolicy::Drop => None,
        },
        3 => match policy {
            AccidentalPolicy::SnapDown | AccidentalPolicy::SnapNearest => Some(1),
            AccidentalPolicy::SnapUp => Some(2),
            AccidentalPolicy::Drop => None,
        },
        6 => match policy {
            AccidentalPolicy::SnapDown | AccidentalPolicy::SnapNearest => Some(3),
            AccidentalPolicy::SnapUp => Some(4),
            AccidentalPolicy::Drop => None,
        },
        8 => match policy {
            AccidentalPolicy::SnapDown | AccidentalPolicy::SnapNearest => Some(4),
            AccidentalPolicy::SnapUp => Some(5),
            AccidentalPolicy::Drop => None,
        },
        10 => match policy {
            AccidentalPolicy::SnapDown | AccidentalPolicy::SnapNearest => Some(5),
            AccidentalPolicy::SnapUp => Some(6),
            AccidentalPolicy::Drop => None,
        },
        _ => None,
    }
}

#[inline(always)]
const fn map_percussion_lane(
    instrument: Instrument,
    channel: u8,
    pitch: u8,
    median_pitch: u8,
) -> u8 {
    if channel == 9 {
        match instrument {
            Instrument::Snare => match pitch {
                35 | 36 | 38 | 40 | 41 | 43 | 45 | 47 => 0,
                _ => 1,
            },
            Instrument::Maracas => match pitch {
                35 | 36 | 38 | 40 | 70 => 0,
                _ => 1,
            },
            Instrument::Guitar | Instrument::Recorder => 0,
        }
    } else if pitch <= median_pitch {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use midly::num::{u15, u24, u28, u4, u7};
    use midly::{Header, TrackEvent};

    fn build_smf_chords(chords: &[&[u8]]) -> Vec<u8> {
        let mut track = Vec::new();
        track.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(500_000))),
        });
        for notes in chords {
            for &pitch in *notes {
                track.push(TrackEvent {
                    delta: u28::new(0),
                    kind: TrackEventKind::Midi {
                        channel: u4::new(0),
                        message: MidiMessage::NoteOn {
                            key: u7::new(pitch),
                            vel: u7::new(100),
                        },
                    },
                });
            }
            for (i, &pitch) in notes.iter().enumerate() {
                track.push(TrackEvent {
                    delta: u28::new(if i == 0 { 240 } else { 0 }),
                    kind: TrackEventKind::Midi {
                        channel: u4::new(0),
                        message: MidiMessage::NoteOff {
                            key: u7::new(pitch),
                            vel: u7::new(0),
                        },
                    },
                });
            }
        }
        track.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });

        let smf = Smf {
            header: Header::new(Format::SingleTrack, Timing::Metrical(u15::new(240))),
            tracks: vec![track],
        };
        let mut out = Vec::new();
        smf.write(&mut out).unwrap();
        out
    }

    #[test]
    fn detects_g_major_and_deduplicates_octave_doublings_on_recorder() {
        let bytes = build_smf_chords(&[&[67, 79, 71, 74]]);
        let summary = inspect_midi(&bytes).unwrap();
        assert_eq!(summary.recommended_root, 7);
        assert!((summary.initial_bpm - 120.0).abs() < 0.01);

        let seq = import_midi(&bytes, &MidiImportOptions::default()).unwrap();
        let lanes: Vec<u8> = seq.notes.iter().map(|n| n.lane).collect();
        assert_eq!(lanes, vec![0, 2, 4]);
        assert_eq!(seq.notes[0].duration_ticks, PPQ);
    }

    #[test]
    fn matches_c_am_f_g7_chords_for_single_key_guitar() {
        let bytes = build_smf_chords(&[
            &[60, 64, 67],
            &[57, 60, 64],
            &[53, 57, 60],
            &[55, 59, 62, 65],
        ]);
        let opts = MidiImportOptions {
            instrument: Instrument::Guitar,
            root_key: Some(0),
            guitar_mode: GuitarMidiMode::ChordMatchPerBeat,
            ..MidiImportOptions::default()
        };
        let seq = import_midi(&bytes, &opts).unwrap();
        let lanes: Vec<u8> = seq.notes.iter().map(|n| n.lane).collect();
        assert_eq!(lanes, vec![0, 5, 3, 6]);
    }
}
