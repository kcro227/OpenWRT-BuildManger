use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
};
use futures_util::{SinkExt, StreamExt};
use owbm_protocol::events::ServerEvent;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::state::AppState;

pub async fn ws_events_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_events_socket(socket, state))
}

async fn handle_events_socket(socket: WebSocket, state: Arc<AppState>) {
    state.ws_client_count.fetch_add(1, Ordering::SeqCst);
    // Cancel pending after-task shutdown if a client reconnects
    state.shutdown_after_task.store(false, Ordering::SeqCst);

    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.events_tx.subscribe();

    // Send initial snapshot immediately
    let snapshot = ServerEvent::Snapshot {
        active_task: state.active_task_summary(),
        external_lock: state.external_lock.read().unwrap().clone(),
        unacked_runs: state.unacked_runs(),
        host_metrics: state.last_metrics.read().unwrap().clone(),
    };
    if let Ok(text) = serde_json::to_string(&snapshot) {
        let _ = sender.send(Message::Text(text.into())).await;
    }

    let mut ping_interval = tokio::time::interval(Duration::from_secs(30));

    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                if sender.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            ev = rx.recv() => {
                match ev {
                    Ok(event) => {
                        if let Ok(text) = serde_json::to_string(&event) {
                            if sender.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // Client fell behind; emit a workspace refresh cue
                        if let Ok(text) = serde_json::to_string(&ServerEvent::WorkspaceChanged {
                            reason: "ws_lagged".into(),
                        }) {
                            if sender.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Ping(p))) => {
                        let _ = sender.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    state.ws_client_count.fetch_sub(1, Ordering::SeqCst);
}
