//! Petit Planet instrument profiles, PS/2 Set 1 hardware scan codes, and compact key bitsets.

use serde::{Deserialize, Serialize};

/// Musical instrument available on the Petit Planet stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Instrument {
    /// 7 single-key chords (`A=C`, `S=Dm`, `D=Em`, `F=F`, `J=G`, `K=Am`, `L=G7`, one-shot pulse).
    #[default]
    Guitar,
    /// 7 single diatonic notes (`A=1 do` .. `L=7 ti`, sustained hold, monophonic in-game).
    Recorder,
    /// 2-key percussion maracas (`F` single shake, `J` double shake, one-shot pulse).
    Maracas,
    /// 2-key percussion snare drum (`F` center hit, `J` rim shot, one-shot pulse).
    Snare,
}

/// Musical voice role of an instrument, driving editor hints, preview audio, and MIDI mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentVoice {
    /// Each physical key plays a full chord (`C`, `Dm`, `Em`, `F`, `G`, `Am`, `G7`).
    SingleKeyChord,
    /// Each physical key plays one sustained note; in-game instrument is monophonic.
    MonophonicMelody,
    /// Two percussion trigger pads (`F` and `J`).
    TwoPadPercussion,
}

/// Key hold behavior for an instrument inside Petit Planet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateMode {
    /// Fixed minimum-hold tap on note-on (Guitar, Maracas, Snare).
    Pulse,
    /// Holds the key down for the piano roll note's duration (Recorder).
    Sustain,
}

/// Physical keyboard key index across Petit Planet's 7 musical bindings (`A S D F J K L`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum KeyIndex {
    /// `A` (`C` chord / `1 do`).
    A = 0,
    /// `S` (`Dm` chord / `2 re`).
    S = 1,
    /// `D` (`Em` chord / `3 mi`).
    D = 2,
    /// `F` (`F` chord / `4 fa` / Maracas single shake / Snare center hit).
    F = 3,
    /// `J` (`G` chord / `5 so` / Maracas double shake / Snare rim shot).
    J = 4,
    /// `K` (`Am` chord / `6 la`).
    K = 5,
    /// `L` (`G7` chord / `7 ti`).
    L = 6,
}

/// Win32 virtual key code and PS/2 Set 1 hardware scan code pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySpec {
    /// Human-readable single-letter keycap label.
    pub label: &'static str,
    /// Win32 virtual-key code (`wVk`).
    pub vk: u8,
    /// PS/2 Set 1 hardware scan code (`wScan`) required by Unity RawInput.
    pub scan: u8,
}

/// Metadata describing one editable lane on the piano roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LaneSpec {
    /// Zero-based lane index (`0..7` chord/melodic, `0..2` percussion).
    pub lane: u8,
    /// Physical keyboard key bound to this lane.
    pub key_index: KeyIndex,
    /// Hardware virtual-key and scan code specification.
    pub key: KeySpec,
    /// Primary medallion glyph (`"C"`..`"G7"`, `"1"`..`"7"`, `"Single"`, `"Center"`).
    pub primary_label: &'static str,
    /// Secondary medallion caption (`""` for Guitar, `"do"`..`"ti"`, `"shake"`, `"snare"`).
    pub secondary_label: &'static str,
    /// Reference MIDI note for preview audio.
    pub preview_midi: u8,
}

/// Lookup table of all 7 physical musical keys in `KeyIndex` order.
pub const KEY_SPECS: [KeySpec; 7] = [
    KeySpec { label: "A", vk: 0x41, scan: 0x1E },
    KeySpec { label: "S", vk: 0x53, scan: 0x1F },
    KeySpec { label: "D", vk: 0x44, scan: 0x20 },
    KeySpec { label: "F", vk: 0x46, scan: 0x21 },
    KeySpec { label: "J", vk: 0x4A, scan: 0x24 },
    KeySpec { label: "K", vk: 0x4B, scan: 0x25 },
    KeySpec { label: "L", vk: 0x4C, scan: 0x26 },
];

/// Seven single-key chord lanes for Guitar (`C`, `Dm`, `Em`, `F`, `G`, `Am`, `G7`).
const GUITAR_LANES: [LaneSpec; 7] = [
    LaneSpec { lane: 0, key_index: KeyIndex::A, key: KEY_SPECS[0], primary_label: "C", secondary_label: "", preview_midi: 60 },
    LaneSpec { lane: 1, key_index: KeyIndex::S, key: KEY_SPECS[1], primary_label: "Dm", secondary_label: "", preview_midi: 62 },
    LaneSpec { lane: 2, key_index: KeyIndex::D, key: KEY_SPECS[2], primary_label: "Em", secondary_label: "", preview_midi: 64 },
    LaneSpec { lane: 3, key_index: KeyIndex::F, key: KEY_SPECS[3], primary_label: "F", secondary_label: "", preview_midi: 65 },
    LaneSpec { lane: 4, key_index: KeyIndex::J, key: KEY_SPECS[4], primary_label: "G", secondary_label: "", preview_midi: 67 },
    LaneSpec { lane: 5, key_index: KeyIndex::K, key: KEY_SPECS[5], primary_label: "Am", secondary_label: "", preview_midi: 69 },
    LaneSpec { lane: 6, key_index: KeyIndex::L, key: KEY_SPECS[6], primary_label: "G7", secondary_label: "", preview_midi: 67 },
];

/// Seven single-note diatonic lanes for Recorder (`1 do` through `7 ti`).
const RECORDER_LANES: [LaneSpec; 7] = [
    LaneSpec { lane: 0, key_index: KeyIndex::A, key: KEY_SPECS[0], primary_label: "1", secondary_label: "do", preview_midi: 60 },
    LaneSpec { lane: 1, key_index: KeyIndex::S, key: KEY_SPECS[1], primary_label: "2", secondary_label: "re", preview_midi: 62 },
    LaneSpec { lane: 2, key_index: KeyIndex::D, key: KEY_SPECS[2], primary_label: "3", secondary_label: "mi", preview_midi: 64 },
    LaneSpec { lane: 3, key_index: KeyIndex::F, key: KEY_SPECS[3], primary_label: "4", secondary_label: "fa", preview_midi: 65 },
    LaneSpec { lane: 4, key_index: KeyIndex::J, key: KEY_SPECS[4], primary_label: "5", secondary_label: "so", preview_midi: 67 },
    LaneSpec { lane: 5, key_index: KeyIndex::K, key: KEY_SPECS[5], primary_label: "6", secondary_label: "la", preview_midi: 69 },
    LaneSpec { lane: 6, key_index: KeyIndex::L, key: KEY_SPECS[6], primary_label: "7", secondary_label: "ti", preview_midi: 71 },
];

/// Two percussion lanes for Maracas (`F` single shake, `J` double shake).
const MARACAS_LANES: [LaneSpec; 2] = [
    LaneSpec { lane: 0, key_index: KeyIndex::F, key: KEY_SPECS[3], primary_label: "Single", secondary_label: "shake", preview_midi: 70 },
    LaneSpec { lane: 1, key_index: KeyIndex::J, key: KEY_SPECS[4], primary_label: "Double", secondary_label: "roll", preview_midi: 82 },
];

/// Two percussion lanes for Snare Drum (`F` center hit, `J` rim shot).
const SNARE_LANES: [LaneSpec; 2] = [
    LaneSpec { lane: 0, key_index: KeyIndex::F, key: KEY_SPECS[3], primary_label: "Center", secondary_label: "snare", preview_midi: 38 },
    LaneSpec { lane: 1, key_index: KeyIndex::J, key: KEY_SPECS[4], primary_label: "Rim", secondary_label: "shot", preview_midi: 37 },
];

impl KeyIndex {
    /// Total number of distinct musical keys (`A S D F J K L`).
    pub const COUNT: usize = 7;

    /// Converts a raw bit index (`0..7`) into a [`KeyIndex`].
    #[inline(always)]
    pub const fn from_index(idx: u8) -> Option<Self> {
        match idx {
            0 => Some(Self::A),
            1 => Some(Self::S),
            2 => Some(Self::D),
            3 => Some(Self::F),
            4 => Some(Self::J),
            5 => Some(Self::K),
            6 => Some(Self::L),
            _ => None,
        }
    }

    /// Returns the Win32 virtual-key and PS/2 Set 1 scan code for this key.
    #[inline(always)]
    pub const fn spec(self) -> KeySpec {
        KEY_SPECS[self as usize]
    }

    /// Returns the single-bit mask representing this key inside [`KeyMask`].
    #[inline(always)]
    pub const fn mask(self) -> u8 {
        1u8 << (self as u8)
    }
}

impl Instrument {
    /// Returns the musical voice category for this instrument.
    #[inline(always)]
    pub const fn voice(self) -> InstrumentVoice {
        match self {
            Self::Guitar => InstrumentVoice::SingleKeyChord,
            Self::Recorder => InstrumentVoice::MonophonicMelody,
            Self::Maracas | Self::Snare => InstrumentVoice::TwoPadPercussion,
        }
    }

    /// Returns whether this instrument sustains notes while held or triggers fixed one-shot taps.
    #[inline(always)]
    pub const fn gate_mode(self) -> GateMode {
        match self {
            Self::Recorder => GateMode::Sustain,
            Self::Guitar | Self::Maracas | Self::Snare => GateMode::Pulse,
        }
    }

    /// Returns `true` for 7-lane pitched instruments (`Guitar` chords and `Recorder` notes).
    #[inline(always)]
    pub const fn is_seven_key(self) -> bool {
        matches!(self, Self::Guitar | Self::Recorder)
    }

    /// Returns the slice of piano-roll lane specifications for this instrument.
    #[inline(always)]
    pub const fn lanes(self) -> &'static [LaneSpec] {
        match self {
            Self::Guitar => &GUITAR_LANES,
            Self::Recorder => &RECORDER_LANES,
            Self::Maracas => &MARACAS_LANES,
            Self::Snare => &SNARE_LANES,
        }
    }

    /// Number of editable lanes (`7` for Guitar/Recorder, `2` for Maracas/Snare).
    #[inline(always)]
    pub const fn lane_count(self) -> u8 {
        self.lanes().len() as u8
    }

    /// Maps a lane index (`0..lane_count`) to its physical [`KeyIndex`].
    #[inline(always)]
    pub const fn key_for_lane(self, lane: u8) -> Option<KeyIndex> {
        let lanes = self.lanes();
        if (lane as usize) < lanes.len() {
            Some(lanes[lane as usize].key_index)
        } else {
            None
        }
    }
}

/// Compact 7-bit set of currently held [`KeyIndex`] values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(transparent)]
pub struct KeyMask(u8);

impl KeyMask {
    /// Empty key set.
    pub const EMPTY: Self = Self(0);

    /// Inserts `key` into the set.
    #[inline(always)]
    pub fn insert(&mut self, key: KeyIndex) {
        self.0 |= key.mask();
    }

    /// Removes `key` from the set.
    #[inline(always)]
    pub fn remove(&mut self, key: KeyIndex) {
        self.0 &= !key.mask();
    }

    /// Returns `true` if `key` is currently present.
    #[inline(always)]
    pub const fn contains(self, key: KeyIndex) -> bool {
        (self.0 & key.mask()) != 0
    }

    /// Returns `true` if no keys are held.
    #[inline(always)]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns the raw low-7-bit bitmask for IPC snapshots.
    #[inline(always)]
    pub const fn raw(self) -> u8 {
        self.0
    }

    /// Iterates over every set [`KeyIndex`] from `A` to `L` with zero heap allocation.
    #[inline(always)]
    pub const fn iter(self) -> KeyMaskIter {
        KeyMaskIter(self.0)
    }
}

/// Zero-allocation iterator over the set bits of a [`KeyMask`].
#[derive(Clone, Copy, Debug)]
pub struct KeyMaskIter(u8);

impl Iterator for KeyMaskIter {
    type Item = KeyIndex;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if self.0 == 0 {
            return None;
        }
        let bit = self.0.trailing_zeros() as u8;
        self.0 &= self.0 - 1;
        KeyIndex::from_index(bit)
    }
}
