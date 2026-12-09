# 音序器后端集成

面向后续音序器 UI 开发者的后端契约说明。当前阶段只完成后端与前端调用层，未修改现有界面。

## 范围

- 新增 `client/src-tauri/src/sequencer/`：领域模型、MIDI 导入、播放线程、Win32 注入、存储。
- 新增 `client/src-tauri/src/commands/sequencer.rs`：22 条 Tauri 命令。
- 新增 `/api/sequencer/*` HTTP 路由与独立 `/api/sequencer/ws`。
- 新增 `client/src/types/sequencer.ts`、`client/src/services/sequencerService.ts` 与对应测试。
- 未修改 `App.tsx`、`components/`、`stores/`、主题、i18n 或应用版本号。

## 模块布局

| 路径 | 职责 |
| --- | --- |
| `sequencer/core/` | 纯领域逻辑：键位、MIDI、重叠检测、预设、时间轴编译；禁止 unsafe。 |
| `sequencer/platform/` | Win32 窗口/键注入/热键/提权桥接；非 Windows 提供 stub。 |
| `sequencer/playback.rs` | 独立播放线程、计数拍、暂停/停止、watch/broadcast 遥测。 |
| `sequencer/storage.rs` | `<app_data>/config/sequences/<id>.ppseq.json` 托管库与有界文件读写。 |
| `sequencer/http.rs` | Axum 子路由与 WebSocket，挂在现有 API 来源校验中间件内。 |
| `commands/sequencer.rs` | Tauri IPC 命令与共享实现函数。 |

## 前端调用面

`sequencerService.ts` 自动选择通道：

- Tauri 桌面端：`invoke` 调用 `sequencer_*` 命令，事件走 Tauri `listen`。
- WebUI：走 `/api/sequencer/*`，实时事件走独立 `/api/sequencer/ws`。
- 本机任意路径读写、热键注册、抢焦点只允许 Tauri 桌面端；WebUI 调用会直接拒绝或返回 `false`。

主要分组：

| 分组 | 函数 |
| --- | --- |
| 引导/状态 | `getSequencerBootstrap`、`getSequencerState`、`getSequencerGameRect` |
| 播放 | `syncSequence`、`playSequencer`、`pauseSequencer`、`stopSequencer`、`setSequencerBpm`、`setSequencerOutputMode` |
| MIDI | `inspectMidiBytes`、`importMidiBytes`、`inspectMidiFile`、`importMidiFile` |
| 托管库 | `listSavedSequences`、`loadSavedSequence`、`saveManagedSequence`、`deleteSavedSequence` |
| 桌面文件 | `saveSequenceFile`、`loadSequenceFile` |
| 桌面控制 | `focusSequencerGame`、`setSequencerHotkeysEnabled` |
| 订阅 | `subscribeSequencerPlaybackState`、`subscribeSequencerPreviewEdge`、`subscribeSequencerHotkey` |

## HTTP 与 WebSocket

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/sequencer/bootstrap` | 预设、轨道、窗口矩形、当前遥测 |
| GET | `/api/sequencer/state` | 最新遥测快照 |
| POST | `/api/sequencer/sequence` | `{ "sequence": ... }` 同步编辑中的谱面 |
| POST | `/api/sequencer/play` | `{ "from_tick": ..., "output_mode": "game" \| "preview_only" }`；HTTP 不允许触发 UAC |
| POST | `/api/sequencer/pause` / `stop` | 暂停 / 停止并释放按键 |
| POST | `/api/sequencer/bpm` | 实时 BPM |
| POST | `/api/sequencer/output-mode` | 切换输出模式 |
| POST | `/api/sequencer/overlaps` | 竖笛重叠提示 |
| POST | `/api/sequencer/midi/inspect` / `import` | Base64 MIDI，单请求上限 4 MiB |
| GET/PUT/DELETE | `/api/sequencer/sequences`、`/sequences/:id` | 托管谱面库 |
| GET | `/api/sequencer/game-rect` | 游戏客户区矩形 |
| GET | `/api/sequencer/ws` | `{ "type": "playback-state" \| "preview-edge" \| "hotkey", "payload": ... }` |

## 安全边界

- HTTP 不提供任意本机文件路径、全局热键注册或抢焦点接口。
- HTTP 触发 Game 播放时固定 `allow_elevation_prompt = false`，不会在桌面弹 UAC。
- 托管谱面 ID 仅允许 1–64 位字母、数字、`_`、`-`，并拒绝 Windows 保留设备名。
- MIDI/谱面读取有字节上限；文件读取先打开再限制读取，避免 TOCTOU。
- 开启 `allowLanAccess` 时，局域网客户端与现有 Web API 共享信任边界；若不需要远程控制，建议关闭该选项。
- 上游 `petit-planet-sequencer` 当前没有 LICENSE 文件。公开分发或向上游提交前，必须先取得作者授权并在 `THIRD_PARTY_NOTICES.md` / `licenses/` 补齐署名。

## 验证

```powershell
cargo check --locked --manifest-path client/src-tauri/Cargo.toml
cargo test --lib --locked --manifest-path client/src-tauri/Cargo.toml sequencer
pnpm -C client test -- tests/sequencerService.test.ts
pnpm -C client build
python scripts/release.py check
```
