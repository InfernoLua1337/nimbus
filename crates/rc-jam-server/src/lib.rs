//! Nimbus Server HTTP/WebSocket router and background room reaper.

pub mod protocol;
pub mod state;

use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::protocol::{ClientMsg, ServerMsg};
use crate::state::{HOST_DISCONNECT_GRACE, SharedHub};

/// Maximum inbound WebSocket text message size (64 KiB).
pub const MAX_WS_MESSAGE_BYTES: usize = 64 * 1024;

/// Interval between empty-room reaper sweeps.
pub const REAPER_INTERVAL: Duration = Duration::from_secs(30);

/// Interval between disconnected-host grace checks.
pub const HOST_GRACE_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Interval between server-initiated WebSocket Ping heartbeats (keeps Cloudflare tunnels alive).
pub const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Maximum time without any inbound frame or Pong before treating a connection as dead.
pub const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
    connections: usize,
    online_users: usize,
    active_rooms: usize,
    uptime_secs: u64,
}

/// Builds the Axum router exposing `GET /health` and `GET /ws`.
pub fn build_router(state: SharedHub) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

/// Spawns a background task that checks disconnected-host grace timers every second and
/// reaps empty Jam rooms older than `ttl` every 30 seconds.
pub fn spawn_reaper(state: SharedHub, ttl: Duration) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut grace_ticker = tokio::time::interval_at(
            Instant::now() + HOST_GRACE_CHECK_INTERVAL,
            HOST_GRACE_CHECK_INTERVAL,
        );
        grace_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut last_reap = Instant::now();

        loop {
            grace_ticker.tick().await;
            let closed_hosts = {
                let mut hub = state.lock().unwrap_or_else(|e| e.into_inner());
                hub.expire_disconnected_hosts(HOST_DISCONNECT_GRACE)
            };
            if closed_hosts > 0 {
                tracing::info!(closed_hosts, "closed jam rooms whose host failed to reconnect");
            }
            if last_reap.elapsed() >= REAPER_INTERVAL {
                last_reap = Instant::now();
                let reaped = {
                    let mut hub = state.lock().unwrap_or_else(|e| e.into_inner());
                    hub.reap_empty_rooms(ttl)
                };
                if reaped > 0 {
                    tracing::info!(reaped, "reaped expired empty jam rooms");
                }
            }
        }
    })
}

async fn health_handler(State(state): State<SharedHub>) -> (StatusCode, Json<HealthResponse>) {
    let stats = {
        let hub = state.lock().unwrap_or_else(|e| e.into_inner());
        hub.stats()
    };

    (
        StatusCode::OK,
        Json(HealthResponse {
            status: "ok",
            service: "nimbus-server",
            connections: stats.connections,
            online_users: stats.online_users,
            active_rooms: stats.active_rooms,
            uptime_secs: stats.uptime_secs,
        }),
    )
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<SharedHub>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: SharedHub) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
    let (text_tx, mut text_rx) = mpsc::unbounded_channel::<String>();

    let session_id = {
        let mut hub = state.lock().unwrap_or_else(|e| e.into_inner());
        hub.register_session(text_tx.clone())
    };
    tracing::debug!(session_id, "websocket connected");

    let start = Instant::now();
    let last_activity_ms = Arc::new(AtomicU64::new(0));

    let forward_out_tx = out_tx.clone();
    let mut forward_task = tokio::spawn(async move {
        while let Some(frame) = text_rx.recv().await {
            if forward_out_tx.send(Message::Text(frame.into())).is_err() {
                break;
            }
        }
    });

    let mut send_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let hb_out_tx = out_tx.clone();
    let hb_last_ms = Arc::clone(&last_activity_ms);
    let mut heartbeat_task = tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval_at(Instant::now() + WS_HEARTBEAT_INTERVAL, WS_HEARTBEAT_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;
            let now_ms = start.elapsed().as_millis() as u64;
            let last_ms = hb_last_ms.load(Ordering::Acquire);
            if now_ms.saturating_sub(last_ms) >= WS_IDLE_TIMEOUT.as_millis() as u64 {
                tracing::debug!(session_id, idle_ms = now_ms.saturating_sub(last_ms), "closing dead websocket");
                break;
            }
            if hb_out_tx.send(Message::Ping(Vec::new().into())).is_err() {
                break;
            }
        }
    });

    let recv_state = state.clone();
    let recv_tx = text_tx.clone();
    let recv_out_tx = out_tx.clone();
    let recv_last_ms = Arc::clone(&last_activity_ms);
    let mut recv_task = tokio::spawn(async move {
        while let Some(next) = ws_rx.next().await {
            recv_last_ms.store(start.elapsed().as_millis() as u64, Ordering::Release);
            match next {
                Ok(Message::Text(text)) => {
                    if text.len() > MAX_WS_MESSAGE_BYTES {
                        send_error_frame(&recv_tx, "message exceeds 64KB limit");
                        continue;
                    }
                    match serde_json::from_str::<ClientMsg>(&text) {
                        Ok(msg) => {
                            let mut hub = recv_state.lock().unwrap_or_else(|e| e.into_inner());
                            hub.handle_message(session_id, msg);
                        }
                        Err(err) => {
                            tracing::debug!(session_id, error = %err, "invalid client message");
                            send_error_frame(&recv_tx, "invalid message payload");
                        }
                    }
                }
                Ok(Message::Binary(_)) => {
                    send_error_frame(&recv_tx, "binary frames are not supported");
                }
                Ok(Message::Ping(payload)) => {
                    let _ = recv_out_tx.send(Message::Pong(payload));
                }
                Ok(Message::Pong(_)) => {}
                Ok(Message::Close(_)) => break,
                Err(err) => {
                    tracing::debug!(session_id, error = %err, "websocket receive error");
                    break;
                }
            }
        }
    });

    tokio::select! {
        _ = &mut send_task => {}
        _ = &mut recv_task => {}
        _ = &mut heartbeat_task => {}
        _ = &mut forward_task => {}
    }

    send_task.abort();
    recv_task.abort();
    heartbeat_task.abort();
    forward_task.abort();

    {
        let mut hub = state.lock().unwrap_or_else(|e| e.into_inner());
        hub.disconnect(session_id);
    }
    drop(out_tx);
    drop(text_tx);
    tracing::debug!(session_id, "websocket disconnected");
}

fn send_error_frame(tx: &mpsc::UnboundedSender<String>, message: &str) {
    if let Ok(payload) = serde_json::to_string(&ServerMsg::Error {
        message: message.to_string(),
    }) {
        let _ = tx.send(payload);
    }
}
