/**
 * 小星球音序器（Petit Planet Sequencer）前端服务层（双通道：Tauri IPC / WebUI HTTP + 独立 WS）。
 *
 * 仅预留前端调用与实时事件订阅契约，不修改任何现有前端 UI。
 */

import { invoke } from '@tauri-apps/api/core';
import { apiDelete, apiGet, apiPost, apiPut, getApiBase } from '@/utils/backendApi';
import { subscribeBackendEvent } from '@/utils/backendEvent';
import { isTauri } from '@/utils/paths';
import {
  SEQUENCER_EVENTS,
  SEQUENCER_WS_TYPES,
  type Instrument,
  type MidiImportOptions,
  type MidiSummary,
  type NoteEvent,
  type OutputMode,
  type OverlapHint,
  type PlaybackTelemetry,
  type PreviewEdgeEvent,
  type SavedSequenceSummary,
  type Sequence,
  type SequencerBootstrapData,
  type SequencerHotkeyEvent,
  type WindowRect,
} from '@/types/sequencer';

/** `/api/sequencer/ws` 推送帧统一信封格式（与 Rust `SequencerWsMessage` 1:1 对齐）。 */
export interface SequencerWsEnvelope {
  type: string;
  payload: unknown;
}

export type SequencerWsListener = (payload: unknown) => void;
export type SequencerWsStatusListener = (connected: boolean) => void;
export type SequencerWsFactory = (url: string) => WebSocket;

export const WS_RECONNECT_BASE_MS = 1000;
export const WS_RECONNECT_MAX_MS = 10000;

/**
 * 将 `Uint8Array` 编码为标准 Base64 字符串（供 WebUI HTTP MIDI 接口使用）。
 */
export function uint8ArrayToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const chunk = bytes.subarray(i, i + chunkSize);
    binary += String.fromCharCode(...chunk);
  }
  return btoa(binary);
}

/**
 * 根据 `getApiBase()` 推导独立的 `/api/sequencer/ws` WebSocket 地址。
 */
export function getSequencerWsUrl(): string {
  const apiBase = getApiBase();
  if (apiBase.startsWith('http://')) {
    return `ws://${apiBase.slice('http://'.length)}/sequencer/ws`;
  }
  if (apiBase.startsWith('https://')) {
    return `wss://${apiBase.slice('https://'.length)}/sequencer/ws`;
  }
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${protocol}//${window.location.host}${apiBase}/sequencer/ws`;
}

/**
 * WebUI 模式下的独立音序器 WebSocket 管理器（按订阅计数懒连接、零订阅自动断开、指数退避重连）。
 */
export class SequencerWebSocketClient {
  private ws: WebSocket | null = null;
  private listeners = new Map<string, Set<SequencerWsListener>>();
  private statusListeners = new Set<SequencerWsStatusListener>();
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempt = 0;
  private connected = false;
  private readonly urlProvider: () => string;
  private readonly socketFactory: SequencerWsFactory;

  constructor(
    urlProvider: () => string = getSequencerWsUrl,
    socketFactory: SequencerWsFactory = (url) => new WebSocket(url),
  ) {
    this.urlProvider = urlProvider;
    this.socketFactory = socketFactory;
  }

  /** 当前 WebSocket 是否处于已连接状态。 */
  isConnected(): boolean {
    return this.connected;
  }

  /** 订阅 WebSocket 连接状态变更（立即回调当前状态）。 */
  onConnectionStatus(listener: SequencerWsStatusListener): () => void {
    this.statusListeners.add(listener);
    try {
      listener(this.connected);
    } catch {
      // 忽略单个监听器的异常，避免影响状态注册
    }
    return () => {
      this.statusListeners.delete(listener);
    };
  }

  subscribe(msgType: string, listener: SequencerWsListener): () => void {
    let set = this.listeners.get(msgType);
    if (!set) {
      set = new Set();
      this.listeners.set(msgType, set);
    }
    set.add(listener);
    this.ensureConnected();

    return () => {
      const current = this.listeners.get(msgType);
      if (current) {
        current.delete(listener);
        if (current.size === 0) {
          this.listeners.delete(msgType);
        }
      }
      if (this.totalListeners() === 0) {
        this.disconnect();
      }
    };
  }

  /** 主动关闭底层 WebSocket 并取消重连定时器。 */
  disconnect(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.reconnectAttempt = 0;
    if (this.ws) {
      this.ws.onopen = null;
      this.ws.onclose = null;
      this.ws.onerror = null;
      this.ws.onmessage = null;
      this.ws.close();
      this.ws = null;
    }
    this.setConnected(false);
  }

  private setConnected(next: boolean): void {
    if (this.connected === next) return;
    this.connected = next;
    for (const fn of this.statusListeners) {
      try {
        fn(next);
      } catch {
        // 隔离单个状态监听器异常
      }
    }
  }

  private totalListeners(): number {
    let total = 0;
    for (const set of this.listeners.values()) {
      total += set.size;
    }
    return total;
  }

  private ensureConnected(): void {
    if (
      this.ws &&
      (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)
    ) {
      return;
    }
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }

    const socket = this.socketFactory(this.urlProvider());
    this.ws = socket;

    socket.onopen = () => {
      this.reconnectAttempt = 0;
      this.setConnected(true);
    };

    socket.onmessage = (evt: MessageEvent) => {
      if (typeof evt.data !== 'string') return;
      let msg: SequencerWsEnvelope;
      try {
        msg = JSON.parse(evt.data) as SequencerWsEnvelope;
      } catch {
        return;
      }
      const targets = this.listeners.get(msg.type);
      if (!targets) return;
      for (const fn of targets) {
        try {
          fn(msg.payload);
        } catch {
          // 隔离单个回调异常，确保后续订阅者正常接收
        }
      }
    };

    socket.onclose = () => {
      // Ignore stale sockets that were replaced by a newer connection.
      if (this.ws !== socket) return;
      this.ws = null;
      this.setConnected(false);
      if (this.totalListeners() > 0) {
        this.scheduleReconnect();
      }
    };

    socket.onerror = () => {
      socket.close();
    };
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer !== null) return;
    const delay = Math.min(WS_RECONNECT_BASE_MS * 2 ** this.reconnectAttempt, WS_RECONNECT_MAX_MS);
    this.reconnectAttempt += 1;
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (this.totalListeners() > 0) {
        this.ensureConnected();
      }
    }, delay);
  }
}

export const sequencerWs = new SequencerWebSocketClient();

/** 查询全局音序器 WebSocket 连接状态。 */
export function isSequencerWsConnected(): boolean {
  return sequencerWs.isConnected();
}

/** 订阅全局音序器 WebSocket 连接状态变更。 */
export function onSequencerWsStatus(listener: SequencerWsStatusListener): () => void {
  return sequencerWs.onConnectionStatus(listener);
}

/** 主动断开全局音序器 WebSocket 连接。 */
export function disconnectSequencerWs(): void {
  sequencerWs.disconnect();
}

// ============ 引导与状态查询 ============

/** 获取内置预设、乐器键位轨道、初始游戏窗口坐标与当前播放遥测。 */
export async function getSequencerBootstrap(): Promise<SequencerBootstrapData> {
  if (isTauri()) {
    return invoke<SequencerBootstrapData>('sequencer_get_bootstrap');
  }
  return apiGet<SequencerBootstrapData>('/sequencer/bootstrap');
}

/** 获取最新播放遥测快照。 */
export async function getSequencerState(): Promise<PlaybackTelemetry> {
  if (isTauri()) {
    return invoke<PlaybackTelemetry>('sequencer_get_state');
  }
  return apiGet<PlaybackTelemetry>('/sequencer/state');
}

/** 查询 `PetitPlanet.exe` 客户区屏幕坐标（未找到返回 `null`）。 */
export async function getSequencerGameRect(): Promise<WindowRect | null> {
  if (isTauri()) {
    return invoke<WindowRect | null>('sequencer_get_game_rect');
  }
  return apiGet<WindowRect | null>('/sequencer/game-rect');
}

// ============ 播放控制 ============

/** 将编辑中的谱面同步到后端播放引擎。 */
export async function syncSequence(sequence: Sequence): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_sync_sequence', { sequence });
    return;
  }
  await apiPost<void>('/sequencer/sequence', { sequence });
}

/** 从指定 tick（或当前暂停位置）开始播放。 */
export async function playSequencer(
  outputMode: OutputMode,
  fromTick: number | null = null,
): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_play', { fromTick, outputMode });
    return;
  }
  await apiPost<void>('/sequencer/play', {
    from_tick: fromTick,
    output_mode: outputMode,
  });
}

/** 暂停播放并释放所有按下的琴键。 */
export async function pauseSequencer(): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_pause');
    return;
  }
  await apiPost<void>('/sequencer/pause');
}

/** 停止播放、释放所有琴键并回到窗口起点。 */
export async function stopSequencer(): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_stop');
    return;
  }
  await apiPost<void>('/sequencer/stop');
}

/** 实时更新播放速度（BPM）。 */
export async function setSequencerBpm(bpm: number): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_set_bpm', { bpm });
    return;
  }
  await apiPost<void>('/sequencer/bpm', { bpm });
}

/** 切换输出模式（游戏按键注入 vs 本地预览）。 */
export async function setSequencerOutputMode(outputMode: OutputMode): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_set_output_mode', { outputMode });
    return;
  }
  await apiPost<void>('/sequencer/output-mode', { output_mode: outputMode });
}

/** 后端检测音符重叠提示（仅竖笛返回非空）。 */
export async function detectSequencerOverlaps(
  instrument: Instrument,
  notes: NoteEvent[],
): Promise<OverlapHint[]> {
  if (isTauri()) {
    return invoke<OverlapHint[]>('sequencer_detect_overlaps', { instrument, notes });
  }
  return apiPost<OverlapHint[]>('/sequencer/overlaps', { instrument, notes });
}

// ============ MIDI 检查与导入 ============

/** 解析原始 MIDI 字节流并返回轨道与推荐调式摘要（双端通用）。 */
export async function inspectMidiBytes(bytes: Uint8Array): Promise<MidiSummary> {
  if (isTauri()) {
    return invoke<MidiSummary>('sequencer_inspect_midi_bytes', { bytes: Array.from(bytes) });
  }
  return apiPost<MidiSummary>('/sequencer/midi/inspect', {
    midi_base64: uint8ArrayToBase64(bytes),
  });
}

/** 将原始 MIDI 字节流转换为可演奏谱面（双端通用）。 */
export async function importMidiBytes(
  bytes: Uint8Array,
  options: MidiImportOptions,
): Promise<Sequence> {
  if (isTauri()) {
    return invoke<Sequence>('sequencer_import_midi_bytes', {
      bytes: Array.from(bytes),
      options,
    });
  }
  return apiPost<Sequence>('/sequencer/midi/import', {
    midi_base64: uint8ArrayToBase64(bytes),
    options,
  });
}

/** 从本地文件路径检查 MIDI（仅 Tauri 桌面端可用）。 */
export async function inspectMidiFile(path: string): Promise<MidiSummary> {
  if (!isTauri()) {
    throw new Error('WebUI 模式不支持直接读取本机文件路径，请改用 inspectMidiBytes。');
  }
  return invoke<MidiSummary>('sequencer_inspect_midi_file', { path });
}

/** 从本地文件路径导入 MIDI（仅 Tauri 桌面端可用）。 */
export async function importMidiFile(
  path: string,
  options: MidiImportOptions,
): Promise<Sequence> {
  if (!isTauri()) {
    throw new Error('WebUI 模式不支持直接读取本机文件路径，请改用 importMidiBytes。');
  }
  return invoke<Sequence>('sequencer_import_midi_file', { path, options });
}

// ============ 托管谱面库（双端安全存取）与桌面文件读写 ============

/** 列出托管目录 `config/sequences/` 下的所有已保存谱面。 */
export async function listSavedSequences(): Promise<SavedSequenceSummary[]> {
  if (isTauri()) {
    return invoke<SavedSequenceSummary[]>('sequencer_list_sequences');
  }
  return apiGet<SavedSequenceSummary[]>('/sequencer/sequences');
}

/** 按安全 ID 加载托管谱面。 */
export async function loadSavedSequence(id: string): Promise<Sequence> {
  if (isTauri()) {
    return invoke<Sequence>('sequencer_load_sequence', { id });
  }
  return apiGet<Sequence>(`/sequencer/sequences/${encodeURIComponent(id)}`);
}

/** 按安全 ID 原子保存托管谱面。 */
export async function saveManagedSequence(
  id: string,
  sequence: Sequence,
): Promise<SavedSequenceSummary> {
  if (isTauri()) {
    return invoke<SavedSequenceSummary>('sequencer_save_sequence', { id, sequence });
  }
  return apiPut<SavedSequenceSummary>(
    `/sequencer/sequences/${encodeURIComponent(id)}`,
    { sequence },
  );
}

/** 按安全 ID 删除托管谱面。 */
export async function deleteSavedSequence(id: string): Promise<void> {
  if (isTauri()) {
    await invoke<void>('sequencer_delete_sequence', { id });
    return;
  }
  await apiDelete(`/sequencer/sequences/${encodeURIComponent(id)}`);
}

/** 导出谱面到指定本地文件路径（仅 Tauri 桌面端可用）。 */
export async function saveSequenceFile(path: string, sequence: Sequence): Promise<void> {
  if (!isTauri()) {
    throw new Error('WebUI 模式不支持写入本机任意路径，请使用 saveManagedSequence 或浏览器下载。');
  }
  await invoke<void>('sequencer_save_sequence_file', { path, sequence });
}

/** 从指定本地文件路径读取谱面（仅 Tauri 桌面端可用）。 */
export async function loadSequenceFile(path: string): Promise<Sequence> {
  if (!isTauri()) {
    throw new Error('WebUI 模式不支持读取本机任意路径，请使用 loadSavedSequence 或浏览器上传。');
  }
  return invoke<Sequence>('sequencer_load_sequence_file', { path });
}

// ============ 桌面专属控制（热键、窗口聚焦） ============

/** 将 `PetitPlanet.exe` 窗口置前（仅 Tauri 桌面端生效，WebUI 返回 `false`）。 */
export async function focusSequencerGame(): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>('sequencer_focus_game');
}

/** 按需开启或关闭全局快捷键 `F7`/`F8`/`F9`/`F10`（仅 Tauri 桌面端生效，WebUI 返回 `false`）。 */
export async function setSequencerHotkeysEnabled(enabled: boolean): Promise<boolean> {
  if (!isTauri()) return false;
  return invoke<boolean>('sequencer_set_hotkeys_enabled', { enabled });
}

// ============ 实时事件订阅 ============

function subscribeSequencerEvent<T>(
  tauriEvent: string,
  wsType: string,
  handler: (payload: T) => void,
  onError?: (err: unknown) => void,
): () => void {
  return subscribeBackendEvent<T>(
    tauriEvent,
    handler,
    () =>
      sequencerWs.subscribe(wsType, (payload) => {
        handler(payload as T);
      }),
    onError,
  );
}

/** 订阅音序器播放遥测推送（Tauri 走原生事件，WebUI 走 `/api/sequencer/ws`）。 */
export function subscribeSequencerPlaybackState(
  handler: (telemetry: PlaybackTelemetry) => void,
  onError?: (err: unknown) => void,
): () => void {
  return subscribeSequencerEvent(
    SEQUENCER_EVENTS.PLAYBACK_STATE,
    SEQUENCER_WS_TYPES.PLAYBACK_STATE,
    handler,
    onError,
  );
}

/** 订阅本地预览模式（`preview_only`）的按键按下/抬起边沿事件。 */
export function subscribeSequencerPreviewEdge(
  handler: (edge: PreviewEdgeEvent) => void,
  onError?: (err: unknown) => void,
): () => void {
  return subscribeSequencerEvent(
    SEQUENCER_EVENTS.PREVIEW_EDGE,
    SEQUENCER_WS_TYPES.PREVIEW_EDGE,
    handler,
    onError,
  );
}

/** 订阅全局快捷键事件（`F7`/`F8`/`F9`/`F10`）。 */
export function subscribeSequencerHotkey(
  handler: (event: SequencerHotkeyEvent) => void,
  onError?: (err: unknown) => void,
): () => void {
  return subscribeSequencerEvent(
    SEQUENCER_EVENTS.HOTKEY,
    SEQUENCER_WS_TYPES.HOTKEY,
    handler,
    onError,
  );
}
