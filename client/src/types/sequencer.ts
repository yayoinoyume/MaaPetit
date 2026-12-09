/**
 * 小星球音序器（Petit Planet Sequencer）前后端共享 DTO 与辅助类型定义。
 *
 * 与 Rust 后端 `client/src-tauri/src/sequencer/` 的 serde `snake_case` 协议 1:1 对齐，
 * 供后续前端 UI、Store 与 WebAudio 预览层直接复用。
 */

/** 音序器内部时间分辨率：每四分音符 tick 数。 */
export const PPQ = 480;

/** 重叠检测返回的最大提示条数上限（与 Rust `MAX_OVERLAP_HINTS` 一致）。 */
export const MAX_OVERLAP_HINTS = 1024;

/** 根音选项显示名称（索引 0 = C .. 11 = B）。 */
export const PITCH_CLASS_NAMES = [
  'C',
  'C#',
  'D',
  'Eb',
  'E',
  'F',
  'F#',
  'G',
  'Ab',
  'A',
  'Bb',
  'B',
] as const;

/** Tauri 原生事件名常量。 */
export const SEQUENCER_EVENTS = {
  PLAYBACK_STATE: 'sequencer-playback-state',
  PREVIEW_EDGE: 'sequencer-preview-edge',
  HOTKEY: 'sequencer-hotkey',
} as const;

/** `/api/sequencer/ws` WebSocket 推送帧 `type` 字段常量。 */
export const SEQUENCER_WS_TYPES = {
  PLAYBACK_STATE: 'playback-state',
  PREVIEW_EDGE: 'preview-edge',
  HOTKEY: 'hotkey',
} as const;

export type Instrument = 'guitar' | 'recorder' | 'maracas' | 'snare';

export type OutputMode = 'game' | 'preview_only';

export type AccidentalPolicy = 'snap_nearest' | 'snap_down' | 'snap_up' | 'drop';

export type GuitarMidiMode = 'chord_match_per_beat' | 'direct_notes';

export type QuantizeGrid = 'off' | 'quarter' | 'eighth' | 'sixteenth' | 'thirty_second';

export type HotkeyAction = 'toggle_mini_mode' | 'toggle_popup' | 'play_pause' | 'stop_panic';

export type KeyIndexName = 'A' | 'S' | 'D' | 'F' | 'J' | 'K' | 'L';

export interface InstrumentMeta {
  id: Instrument;
  label: string;
  voiceSummary: string;
  sustain: boolean;
  laneCount: number;
}

/** 乐器基础元信息（供后续前端选择器与预览音色使用）。 */
export const INSTRUMENT_META: Record<Instrument, InstrumentMeta> = {
  guitar: {
    id: 'guitar',
    label: '吉他（单键和弦）',
    voiceSummary: 'A–L 单键触发 C / Dm / Em / F / G / Am / G7 和弦',
    sustain: false,
    laneCount: 7,
  },
  recorder: {
    id: 'recorder',
    label: '竖笛（单音旋律）',
    voiceSummary: 'A–L 按住发声 1 do–7 ti（游戏内单音机制）',
    sustain: true,
    laneCount: 7,
  },
  maracas: {
    id: 'maracas',
    label: '沙锤',
    voiceSummary: 'F 单摇 / J 双摇',
    sustain: false,
    laneCount: 2,
  },
  snare: {
    id: 'snare',
    label: '小军鼓',
    voiceSummary: 'F 鼓心 / J 鼓边',
    sustain: false,
    laneCount: 2,
  },
};

export interface TimeSig {
  numerator: number;
  denominator: number;
}

export interface LoopRange {
  start_tick: number;
  end_tick: number;
}

export interface TimingConfig {
  min_hold_ms: number;
  min_retrigger_gap_ms: number;
  count_in_beats: number;
}

export interface NoteEvent {
  id: number;
  lane: number;
  start_tick: number;
  duration_ticks: number;
}

export interface Sequence {
  name: string;
  instrument: Instrument;
  bpm: number;
  time_sig: TimeSig;
  length_ticks: number;
  loop_enabled: boolean;
  loop_range: LoopRange | null;
  timing: TimingConfig;
  notes: NoteEvent[];
}

export interface KeySpec {
  label: string;
  vk: number;
  scan: number;
}

export interface LaneSpec {
  lane: number;
  key_index: KeyIndexName;
  key: KeySpec;
  primary_label: string;
  secondary_label: string;
  preview_midi: number;
}

export interface InstrumentLanes {
  guitar: LaneSpec[];
  recorder: LaneSpec[];
  maracas: LaneSpec[];
  snare: LaneSpec[];
}

export interface WindowRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PlaybackTelemetry {
  playing: boolean;
  current_tick: number;
  active_key_mask: number;
  bpm: number;
  output_mode: OutputMode;
  count_in_remaining: number;
  game_running: boolean;
  game_focused: boolean;
  uipi_blocked: boolean;
  notice: string | null;
}

export interface PreviewEdgeEvent {
  key_index: number;
  is_down: boolean;
}

export interface SequencerHotkeyEvent {
  action: HotkeyAction;
}

export interface SequencerBootstrapData {
  presets: Sequence[];
  lanes: InstrumentLanes;
  game_rect: WindowRect | null;
  state: PlaybackTelemetry;
  hotkeys_enabled: boolean;
}

export interface OverlapHint {
  first_id: number;
  second_id: number;
  overlap_start_tick: number;
  overlap_end_tick: number;
}

export interface MidiTrackInfo {
  index: number;
  name: string;
  note_count: number;
  min_pitch: number;
  max_pitch: number;
  is_percussion: boolean;
}

export interface MidiSummary {
  title: string;
  initial_bpm: number;
  time_sig: TimeSig;
  duration_beats: number;
  recommended_root: number;
  recommended_fit: number;
  tracks: MidiTrackInfo[];
}

export interface MidiImportOptions {
  instrument: Instrument;
  selected_tracks?: number[];
  root_key?: number | null;
  transpose?: number;
  accidental_policy?: AccidentalPolicy;
  guitar_mode?: GuitarMidiMode;
  quantize?: QuantizeGrid;
  title_override?: string | null;
}

export interface SavedSequenceSummary {
  id: string;
  name: string;
  instrument: Instrument;
  bpm: number;
  note_count: number;
  length_ticks: number;
  modified: number;
}

/**
 * 在前端同步检测竖笛（monophonic）音符时间重叠提示，排序与上限语义与 Rust `detect_overlaps` 完全一致。
 *
 * 相邻首尾相接（`a.end === b.start`）不视为重叠，仅严格相交（`b.start < a.end`）时返回提示。
 */
export function detectRecorderOverlaps(notes: readonly NoteEvent[]): OverlapHint[] {
  if (notes.length < 2) return [];

  const ordered = notes
    .map((n) => ({
      id: n.id,
      start: n.start_tick,
      end: n.start_tick + Math.max(1, n.duration_ticks),
    }))
    .sort((a, b) => a.start - b.start || a.end - b.end || a.id - b.id);

  const hints: OverlapHint[] = [];

  for (let i = 0; i < ordered.length; i += 1) {
    const a = ordered[i];
    for (let j = i + 1; j < ordered.length; j += 1) {
      const b = ordered[j];
      if (b.start >= a.end) break;
      hints.push({
        first_id: a.id,
        second_id: b.id,
        overlap_start_tick: b.start,
        overlap_end_tick: Math.min(a.end, b.end),
      });
      if (hints.length >= MAX_OVERLAP_HINTS) {
        return hints;
      }
    }
  }

  return hints;
}
