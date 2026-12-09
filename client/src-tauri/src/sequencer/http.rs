//! Axum HTTP and WebSocket sub-router for the Petit Planet sequencer (`/api/sequencer/*`).
//!
//! Security & isolation boundaries:
//! - Mounted inside `web_server.rs`'s `api_routes` so it inherits `enforce_api_origin`.
//! - Never exposes arbitrary host filesystem path endpoints, global hotkey registration, or
//!   foreground window stealing (`focus_game`).
//! - Forces `allow_elevation_prompt = false` for HTTP-triggered Game playback so browser/LAN
//!   clients cannot trigger remote UAC dialogs on the desktop.
//! - Uses a dedicated `/api/sequencer/ws` endpoint backed by coalescing `watch` + isolated
//!   `broadcast` channels so 30–60 Hz telemetry never floods MaaPetit's main `WsBroadcast(256)`.

use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Path as AxumPath, State,
    },
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;

use crate::commands::sequencer as cmd;
use crate::sequencer::core::{
    detect_overlaps, Instrument, MidiImportOptions, MidiSummary, NoteEvent, OverlapHint, Sequence,
};
use crate::sequencer::platform::{find_game_rect, WindowRect};
use crate::sequencer::playback::{
    OutputMode, PlaybackTelemetry, PreviewEdgeEvent, SequencerHotkeyEvent, SequencerStreamEvent,
};
use crate::sequencer::storage::{self, SavedSequenceSummary, MAX_MIDI_BYTES};
use crate::sequencer::{SequencerBootstrapData, SequencerState};

/// Maximum HTTP JSON body size for Base64-encoded MIDI payloads (4 MiB covers 2 MiB raw MIDI +
/// Base64 33% overhead + JSON wrapper).
pub const MAX_MIDI_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Maximum HTTP JSON body size for sequence sync / save / overlap endpoints.
pub const MAX_SEQUENCE_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
pub(crate) struct SequenceBodyRequest {
    pub sequence: Sequence,
}

#[derive(Deserialize)]
pub(crate) struct PlayRequest {
    #[serde(default)]
    pub from_tick: Option<u32>,
    pub output_mode: OutputMode,
}

#[derive(Deserialize)]
pub(crate) struct SetBpmRequest {
    pub bpm: f32,
}

#[derive(Deserialize)]
pub(crate) struct SetOutputModeRequest {
    pub output_mode: OutputMode,
}

#[derive(Deserialize)]
pub(crate) struct DetectOverlapsRequest {
    pub instrument: Instrument,
    pub notes: Vec<NoteEvent>,
}

#[derive(Deserialize)]
pub(crate) struct MidiInspectRequest {
    pub midi_base64: String,
}

#[derive(Deserialize)]
pub(crate) struct MidiImportRequest {
    pub midi_base64: String,
    pub options: MidiImportOptions,
}

/// Wire message pushed over `/api/sequencer/ws` (`{ "type": ..., "payload": ... }`).
#[derive(Serialize)]
#[serde(tag = "type", content = "payload")]
pub enum SequencerWsMessage {
    #[serde(rename = "playback-state")]
    PlaybackState(PlaybackTelemetry),
    #[serde(rename = "preview-edge")]
    PreviewEdge(PreviewEdgeEvent),
    #[serde(rename = "hotkey")]
    Hotkey(SequencerHotkeyEvent),
}

type ApiError = (StatusCode, Json<serde_json::Value>);

fn err_response(status: StatusCode, msg: impl Into<String>) -> ApiError {
    (status, Json(serde_json::json!({ "error": msg.into() })))
}

pub(crate) fn decode_midi_base64(encoded: &str) -> Result<Vec<u8>, ApiError> {
    let trimmed = encoded.trim();
    // Quick upper-bound check before allocating decode buffer.
    if trimmed.len() > MAX_MIDI_BYTES.saturating_mul(2) {
        return Err(err_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("MIDI 数据超过大小上限（最大 {} 字节）。", MAX_MIDI_BYTES),
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, format!("无效的 Base64 MIDI 数据: {}", e)))?;
    if bytes.len() > MAX_MIDI_BYTES {
        return Err(err_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("MIDI 数据超过大小上限（最大 {} 字节）。", MAX_MIDI_BYTES),
        ));
    }
    Ok(bytes)
}

/// Builds the stateless `/api/sequencer` sub-router bound to `sequencer`.
pub fn router(sequencer: Arc<SequencerState>) -> Router {
    let midi_routes = Router::new()
        .route("/midi/inspect", post(handle_midi_inspect))
        .route("/midi/import", post(handle_midi_import))
        .layer(DefaultBodyLimit::max(MAX_MIDI_HTTP_BODY_BYTES));

    let sequence_routes = Router::new()
        .route("/sequence", post(handle_sync_sequence))
        .route("/overlaps", post(handle_detect_overlaps))
        .route(
            "/sequences/:id",
            get(handle_load_sequence)
                .put(handle_save_sequence)
                .delete(handle_delete_sequence),
        )
        .layer(DefaultBodyLimit::max(MAX_SEQUENCE_HTTP_BODY_BYTES));

    Router::new()
        .route("/bootstrap", get(handle_bootstrap))
        .route("/state", get(handle_state))
        .route("/play", post(handle_play))
        .route("/pause", post(handle_pause))
        .route("/stop", post(handle_stop))
        .route("/bpm", post(handle_set_bpm))
        .route("/output-mode", post(handle_set_output_mode))
        .route("/sequences", get(handle_list_sequences))
        .route("/game-rect", get(handle_game_rect))
        .route("/ws", get(handle_ws_upgrade))
        .merge(midi_routes)
        .merge(sequence_routes)
        .with_state(sequencer)
}

async fn handle_bootstrap(
    State(state): State<Arc<SequencerState>>,
) -> Json<SequencerBootstrapData> {
    Json(cmd::get_bootstrap_impl(&state))
}

async fn handle_state(State(state): State<Arc<SequencerState>>) -> Json<PlaybackTelemetry> {
    Json(cmd::get_state_impl(&state))
}

async fn handle_sync_sequence(
    State(state): State<Arc<SequencerState>>,
    Json(req): Json<SequenceBodyRequest>,
) -> Result<StatusCode, ApiError> {
    cmd::sync_sequence_impl(&state, req.sequence)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_play(
    State(state): State<Arc<SequencerState>>,
    Json(req): Json<PlayRequest>,
) -> Result<StatusCode, ApiError> {
    // Never trigger UAC prompts from HTTP/LAN requests.
    cmd::play_impl(&state, req.from_tick, req.output_mode, false)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_pause(State(state): State<Arc<SequencerState>>) -> Result<StatusCode, ApiError> {
    cmd::pause_impl(&state)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_stop(State(state): State<Arc<SequencerState>>) -> Result<StatusCode, ApiError> {
    cmd::stop_impl(&state)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_set_bpm(
    State(state): State<Arc<SequencerState>>,
    Json(req): Json<SetBpmRequest>,
) -> Result<StatusCode, ApiError> {
    cmd::set_bpm_impl(&state, req.bpm)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_set_output_mode(
    State(state): State<Arc<SequencerState>>,
    Json(req): Json<SetOutputModeRequest>,
) -> Result<StatusCode, ApiError> {
    cmd::set_output_mode_impl(&state, req.output_mode)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_detect_overlaps(
    Json(req): Json<DetectOverlapsRequest>,
) -> Json<Vec<OverlapHint>> {
    Json(detect_overlaps(req.instrument, &req.notes))
}

async fn handle_midi_inspect(
    Json(req): Json<MidiInspectRequest>,
) -> Result<Json<MidiSummary>, ApiError> {
    let bytes = decode_midi_base64(&req.midi_base64)?;
    cmd::inspect_midi_bytes_impl(&bytes)
        .map(Json)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, e))
}

async fn handle_midi_import(
    Json(req): Json<MidiImportRequest>,
) -> Result<Json<Sequence>, ApiError> {
    let bytes = decode_midi_base64(&req.midi_base64)?;
    cmd::import_midi_bytes_impl(&bytes, &req.options)
        .map(Json)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, e))
}

async fn handle_list_sequences() -> Result<Json<Vec<SavedSequenceSummary>>, ApiError> {
    storage::list_sequences()
        .map(Json)
        .map_err(|e| err_response(StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn handle_load_sequence(
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Sequence>, ApiError> {
    storage::load_sequence(&id)
        .map(Json)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, e))
}

async fn handle_save_sequence(
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SequenceBodyRequest>,
) -> Result<Json<SavedSequenceSummary>, ApiError> {
    storage::save_sequence(&id, &req.sequence)
        .map(Json)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, e))
}

async fn handle_delete_sequence(AxumPath(id): AxumPath<String>) -> Result<StatusCode, ApiError> {
    storage::delete_sequence(&id)
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, e))
}

async fn handle_game_rect() -> Json<Option<WindowRect>> {
    Json(find_game_rect())
}

async fn handle_ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<Arc<SequencerState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, state))
}

async fn send_ws_message(socket: &mut WebSocket, msg: &SequencerWsMessage) -> Result<(), ()> {
    let text = serde_json::to_string(msg).map_err(|_| ())?;
    socket.send(Message::Text(text)).await.map_err(|_| ())
}

async fn handle_ws_connection(mut socket: WebSocket, state: Arc<SequencerState>) {
    let mut telemetry_rx = state.subscribe_telemetry();
    let mut stream_rx = state.subscribe_stream();

    // Send initial snapshot immediately upon connection.
    let initial = *telemetry_rx.borrow_and_update();
    if send_ws_message(&mut socket, &SequencerWsMessage::PlaybackState(initial))
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            changed = telemetry_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let snapshot = *telemetry_rx.borrow_and_update();
                if send_ws_message(&mut socket, &SequencerWsMessage::PlaybackState(snapshot))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            ev = stream_rx.recv() => {
                match ev {
                    Ok(SequencerStreamEvent::PreviewEdge(edge)) => {
                        if send_ws_message(&mut socket, &SequencerWsMessage::PreviewEdge(edge))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(SequencerStreamEvent::Hotkey(hk)) => {
                        if send_ws_message(&mut socket, &SequencerWsMessage::Hotkey(hk))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}
