import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const invokeMock = vi.fn();
const apiGetMock = vi.fn();
const apiPostMock = vi.fn();
const apiPutMock = vi.fn();
const apiDeleteMock = vi.fn();
let tauriMode = false;

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock('@/utils/paths', () => ({
  isTauri: () => tauriMode,
}));

vi.mock('@/utils/backendApi', () => ({
  apiGet: (...args: unknown[]) => apiGetMock(...args),
  apiPost: (...args: unknown[]) => apiPostMock(...args),
  apiPut: (...args: unknown[]) => apiPutMock(...args),
  apiDelete: (...args: unknown[]) => apiDeleteMock(...args),
  getApiBase: () => 'http://127.0.0.1:12701/api',
}));

vi.mock('@/utils/backendEvent', () => ({
  subscribeBackendEvent: vi.fn(() => () => {}),
}));

import {
  SEQUENCER_WS_TYPES,
  detectRecorderOverlaps,
  type HotkeyAction,
  type NoteEvent,
  type Sequence,
} from '@/types/sequencer';
import {
  SequencerWebSocketClient,
  deleteSavedSequence,
  focusSequencerGame,
  getSequencerBootstrap,
  getSequencerWsUrl,
  inspectMidiBytes,
  inspectMidiFile,
  playSequencer,
  saveManagedSequence,
  setSequencerBpm,
  setSequencerHotkeysEnabled,
  syncSequence,
  uint8ArrayToBase64,
} from '@/services/sequencerService';

const SAMPLE_SEQUENCE: Sequence = {
  name: 'Test',
  instrument: 'recorder',
  bpm: 120,
  time_sig: { numerator: 4, denominator: 4 },
  length_ticks: 1920,
  loop_enabled: false,
  loop_range: null,
  timing: { min_hold_ms: 38, min_retrigger_gap_ms: 24, count_in_beats: 0 },
  notes: [{ id: 1, lane: 0, start_tick: 0, duration_ticks: 480 }],
};

describe('detectRecorderOverlaps', () => {
  it('flags overlapping notes and ignores touching notes', () => {
    const notes: NoteEvent[] = [
      { id: 2, lane: 2, start_tick: 240, duration_ticks: 240 },
      { id: 1, lane: 0, start_tick: 0, duration_ticks: 480 },
      { id: 3, lane: 4, start_tick: 480, duration_ticks: 480 },
    ];
    expect(detectRecorderOverlaps(notes)).toEqual([
      {
        first_id: 1,
        second_id: 2,
        overlap_start_tick: 240,
        overlap_end_tick: 480,
      },
    ]);
  });

  it('breaks start_tick ties by end_tick then id to match Rust detect_overlaps', () => {
    const notes: NoteEvent[] = [
      { id: 10, lane: 0, start_tick: 0, duration_ticks: 480 },
      { id: 20, lane: 5, start_tick: 0, duration_ticks: 240 },
    ];
    expect(detectRecorderOverlaps(notes)).toEqual([
      {
        first_id: 20,
        second_id: 10,
        overlap_start_tick: 0,
        overlap_end_tick: 240,
      },
    ]);
  });

  it('returns empty array for fewer than two notes', () => {
    expect(detectRecorderOverlaps([])).toEqual([]);
    expect(detectRecorderOverlaps([{ id: 1, lane: 0, start_tick: 0, duration_ticks: 480 }])).toEqual(
      [],
    );
  });
});

describe('sequencerService dual-channel routing', () => {
  beforeEach(() => {
    tauriMode = false;
    invokeMock.mockReset();
    apiGetMock.mockReset();
    apiPostMock.mockReset();
    apiPutMock.mockReset();
    apiDeleteMock.mockReset();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('derives dedicated sequencer WebSocket URL from API base', () => {
    expect(getSequencerWsUrl()).toBe('ws://127.0.0.1:12701/api/sequencer/ws');
  });

  it('routes WebUI calls to /sequencer HTTP endpoints and blocks desktop-only file paths', async () => {
    apiGetMock.mockResolvedValueOnce({ presets: [] });
    await getSequencerBootstrap();
    expect(apiGetMock).toHaveBeenCalledWith('/sequencer/bootstrap');

    apiPostMock.mockResolvedValueOnce(undefined);
    await syncSequence(SAMPLE_SEQUENCE);
    expect(apiPostMock).toHaveBeenCalledWith('/sequencer/sequence', {
      sequence: SAMPLE_SEQUENCE,
    });

    apiPostMock.mockResolvedValueOnce(undefined);
    await playSequencer('preview_only', 480);
    expect(apiPostMock).toHaveBeenCalledWith('/sequencer/play', {
      from_tick: 480,
      output_mode: 'preview_only',
    });

    apiPostMock.mockResolvedValueOnce({ title: 'Demo' });
    const raw = new Uint8Array([0x4d, 0x54, 0x68, 0x64]);
    await inspectMidiBytes(raw);
    expect(apiPostMock).toHaveBeenCalledWith('/sequencer/midi/inspect', {
      midi_base64: uint8ArrayToBase64(raw),
    });

    apiPutMock.mockResolvedValueOnce({ id: 'demo_1' });
    await saveManagedSequence('demo_1', SAMPLE_SEQUENCE);
    expect(apiPutMock).toHaveBeenCalledWith('/sequencer/sequences/demo_1', {
      sequence: SAMPLE_SEQUENCE,
    });

    apiDeleteMock.mockResolvedValueOnce(undefined);
    await deleteSavedSequence('demo_1');
    expect(apiDeleteMock).toHaveBeenCalledWith('/sequencer/sequences/demo_1');

    expect(await focusSequencerGame()).toBe(false);
    expect(await setSequencerHotkeysEnabled(true)).toBe(false);
    await expect(inspectMidiFile('C:/demo.mid')).rejects.toThrow();
  });

  it('routes Tauri calls to invoke with camelCase parameter keys', async () => {
    tauriMode = true;
    invokeMock.mockResolvedValue(undefined);

    await playSequencer('game', 960);
    expect(invokeMock).toHaveBeenCalledWith('sequencer_play', {
      fromTick: 960,
      outputMode: 'game',
    });

    await setSequencerBpm(132);
    expect(invokeMock).toHaveBeenCalledWith('sequencer_set_bpm', { bpm: 132 });

    invokeMock.mockResolvedValueOnce(true);
    expect(await setSequencerHotkeysEnabled(true)).toBe(true);
    expect(invokeMock).toHaveBeenCalledWith('sequencer_set_hotkeys_enabled', { enabled: true });
  });
});

describe('SequencerWebSocketClient lifecycle', () => {
  it('connects lazily, isolates listener errors, tracks status, and closes at zero subscribers', () => {
    const sockets: Array<{
      url: string;
      readyState: number;
      onopen: (() => void) | null;
      onclose: (() => void) | null;
      onerror: (() => void) | null;
      onmessage: ((ev: MessageEvent) => void) | null;
      close: ReturnType<typeof vi.fn>;
    }> = [];

    const client = new SequencerWebSocketClient(
      () => 'ws://127.0.0.1:12701/api/sequencer/ws',
      (url) => {
        const fake = {
          url,
          readyState: 0,
          onopen: null as (() => void) | null,
          onclose: null as (() => void) | null,
          onerror: null as (() => void) | null,
          onmessage: null as ((ev: MessageEvent) => void) | null,
          close: vi.fn(),
        };
        sockets.push(fake);
        return fake as unknown as WebSocket;
      },
    );

    const statusEvents: boolean[] = [];
    const offStatus = client.onConnectionStatus((ok) => statusEvents.push(ok));
    expect(statusEvents).toEqual([false]);

    const received: unknown[] = [];
    const offBad = client.subscribe(SEQUENCER_WS_TYPES.HOTKEY, () => {
      throw new Error('listener boom');
    });
    const offGood = client.subscribe(SEQUENCER_WS_TYPES.HOTKEY, (payload) => {
      received.push(payload);
    });

    expect(sockets).toHaveLength(1);
    sockets[0].readyState = 1;
    sockets[0].onopen?.();
    expect(client.isConnected()).toBe(true);
    expect(statusEvents).toEqual([false, true]);

    const action: HotkeyAction = 'toggle_mini_mode';
    sockets[0].onmessage?.({
      data: JSON.stringify({ type: SEQUENCER_WS_TYPES.HOTKEY, payload: { action } }),
    } as MessageEvent);
    expect(received).toEqual([{ action: 'toggle_mini_mode' }]);

    offBad();
    expect(sockets[0].close).not.toHaveBeenCalled();

    offGood();
    expect(sockets[0].close).toHaveBeenCalledTimes(1);
    expect(client.isConnected()).toBe(false);
    offStatus();
  });
});
