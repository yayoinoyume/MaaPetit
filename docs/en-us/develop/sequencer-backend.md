# Sequencer Backend Integration

Backend contract for the future sequencer UI. This stage ships backend code and the frontend service layer only; no existing UI is changed.

## Scope

- New `client/src-tauri/src/sequencer/`: domain model, MIDI import, playback thread, Win32 input, storage.
- New `client/src-tauri/src/commands/sequencer.rs`: 22 Tauri commands.
- New `/api/sequencer/*` HTTP routes and a dedicated `/api/sequencer/ws`.
- New `client/src/types/sequencer.ts`, `client/src/services/sequencerService.ts`, and tests.
- No changes to `App.tsx`, `components/`, `stores/`, themes, i18n, or the app version.

## Module Layout

| Path | Responsibility |
| --- | --- |
| `sequencer/core/` | Pure domain logic: keymap, MIDI, overlap detection, presets, timeline compilation; no unsafe. |
| `sequencer/platform/` | Win32 window/input/hotkey/elevation bridge; non-Windows stubs. |
| `sequencer/playback.rs` | Dedicated playback thread, count-in, pause/stop, watch/broadcast telemetry. |
| `sequencer/storage.rs` | `<app_data>/config/sequences/<id>.ppseq.json` library and bounded file I/O. |
| `sequencer/http.rs` | Axum sub-router and WebSocket behind the existing API origin guard. |
| `commands/sequencer.rs` | Tauri IPC commands and shared implementation helpers. |

## Frontend Surface

`sequencerService.ts` selects the transport automatically:

- Tauri desktop: `invoke` calls `sequencer_*` commands; events use Tauri `listen`.
- WebUI: `/api/sequencer/*`; realtime events use the dedicated `/api/sequencer/ws`.
- Arbitrary local file paths, hotkey registration, and focus stealing are desktop-only; WebUI rejects them or returns `false`.

Main groups:

| Group | Functions |
| --- | --- |
| Bootstrap/state | `getSequencerBootstrap`, `getSequencerState`, `getSequencerGameRect` |
| Playback | `syncSequence`, `playSequencer`, `pauseSequencer`, `stopSequencer`, `setSequencerBpm`, `setSequencerOutputMode` |
| MIDI | `inspectMidiBytes`, `importMidiBytes`, `inspectMidiFile`, `importMidiFile` |
| Managed library | `listSavedSequences`, `loadSavedSequence`, `saveManagedSequence`, `deleteSavedSequence` |
| Desktop files | `saveSequenceFile`, `loadSequenceFile` |
| Desktop control | `focusSequencerGame`, `setSequencerHotkeysEnabled` |
| Subscriptions | `subscribeSequencerPlaybackState`, `subscribeSequencerPreviewEdge`, `subscribeSequencerHotkey` |

## HTTP and WebSocket

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/api/sequencer/bootstrap` | Presets, lanes, game rect, current telemetry |
| GET | `/api/sequencer/state` | Latest telemetry snapshot |
| POST | `/api/sequencer/sequence` | `{ "sequence": ... }` sync edited sequence |
| POST | `/api/sequencer/play` | `{ "from_tick": ..., "output_mode": "game" \| "preview_only" }`; HTTP never raises UAC |
| POST | `/api/sequencer/pause` / `stop` | Pause / stop and release keys |
| POST | `/api/sequencer/bpm` | Live BPM |
| POST | `/api/sequencer/output-mode` | Switch output mode |
| POST | `/api/sequencer/overlaps` | Recorder overlap hints |
| POST | `/api/sequencer/midi/inspect` / `import` | Base64 MIDI, 4 MiB request cap |
| GET/PUT/DELETE | `/api/sequencer/sequences`, `/sequences/:id` | Managed sequence library |
| GET | `/api/sequencer/game-rect` | Game client rectangle |
| GET | `/api/sequencer/ws` | `{ "type": "playback-state" \| "preview-edge" \| "hotkey", "payload": ... }` |

## Security Boundaries

- HTTP exposes no arbitrary local paths, global hotkey registration, or focus-stealing endpoint.
- HTTP-triggered Game playback forces `allow_elevation_prompt = false`; no UAC prompt on the desktop.
- Managed sequence IDs are restricted to 1–64 ASCII letters, digits, `_`, or `-`, and Windows reserved device names are rejected.
- MIDI/sequence reads are size-bounded; files are opened before the bounded read to avoid TOCTOU.
- With `allowLanAccess`, LAN clients share the existing Web API trust boundary. Disable it when remote control is not needed.
- The upstream `petit-planet-sequencer` repository currently has no LICENSE file. Obtain author permission and add attribution in `THIRD_PARTY_NOTICES.md` / `licenses/` before public distribution or an upstream PR.

## Verification

```powershell
cargo check --locked --manifest-path client/src-tauri/Cargo.toml
cargo test --lib --locked --manifest-path client/src-tauri/Cargo.toml sequencer
pnpm -C client test -- tests/sequencerService.test.ts
pnpm -C client build
python scripts/release.py check
```
