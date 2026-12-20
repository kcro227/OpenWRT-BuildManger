use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use futures_util::{SinkExt, StreamExt};
use owbm_protocol::{events::PtyControlMessage, rest::ApiError};
use portable_pty::PtySize;
use std::io::Read;
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::state::AppState;

pub async fn ws_pty_handler(
    ws: WebSocketUpgrade,
    AxumPath(pty_id): AxumPath<String>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let reader_res = {
        let mut guard = state.pty_sessions.lock().unwrap();
        match guard.get_mut(&pty_id) {
            Some(session) if !session.attached => {
                session.attached = true;
                session.master.try_clone_reader().ok()
            }
            Some(_) => {
                return (
                    StatusCode::CONFLICT,
                    Json(ApiError {
                        code: "pty_already_attached".into(),
                        message: "该 PTY 会话已被其他连接挂载".into(),
                    }),
                )
                    .into_response();
            }
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(ApiError {
                        code: "pty_not_found".into(),
                        message: format!("PTY 会话 '{}' 不存在", pty_id),
                    }),
                )
                    .into_response();
            }
        }
    };

    let Some(reader) = reader_res else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                code: "pty_reader_failed".into(),
                message: "无法获取 PTY 输出流".into(),
            }),
        )
            .into_response();
    };

    ws.on_upgrade(move |socket| handle_pty_socket(socket, pty_id, reader, state))
}

async fn handle_pty_socket(
    socket: WebSocket,
    pty_id: String,
    mut reader: Box<dyn Read + Send>,
    state: Arc<AppState>,
) {
    let (mut sender, mut receiver) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(128);

    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            chunk = out_rx.recv() => {
                match chunk {
                    Some(bytes) => {
                        if sender.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        let code = {
                            let mut guard = state.pty_sessions.lock().unwrap();
                            guard.get_mut(&pty_id).and_then(|s| s.child.try_wait().ok().flatten()).map(|st| st.exit_code() as i32)
                        };
                        if let Ok(txt) = serde_json::to_string(&PtyControlMessage::Exit { code }) {
                            let _ = sender.send(Message::Text(txt.into())).await;
                        }
                        break;
                    }
                }
            }
            msg = receiver.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        let mut guard = state.pty_sessions.lock().unwrap();
                        if let Some(s) = guard.get_mut(&pty_id) {
                            let _ = s.writer.write_all(&bytes);
                            let _ = s.writer.flush();
                        }
                    }
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(PtyControlMessage::Resize { cols, rows }) = serde_json::from_str::<PtyControlMessage>(&txt) {
                            let mut guard = state.pty_sessions.lock().unwrap();
                            if let Some(s) = guard.get_mut(&pty_id) {
                                let _ = s.master.resize(PtySize {
                                    rows: rows.max(4),
                                    cols: cols.max(10),
                                    pixel_width: 0,
                                    pixel_height: 0,
                                });
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    // Cleanup PTY session on WebSocket disconnect
    let mut guard = state.pty_sessions.lock().unwrap();
    if let Some(mut s) = guard.remove(&pty_id) {
        let _ = s.child.kill();
    }
}
