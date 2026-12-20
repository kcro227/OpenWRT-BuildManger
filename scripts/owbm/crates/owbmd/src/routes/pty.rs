use axum::{
    extract::{Path as AxumPath, State},
    Json,
};
use owbm_core::config::get_current_target_at;
use owbm_core::constants::SRCS_DIR;
use owbm_protocol::rest::{ApiError, CreatePtyRequest, CreatePtyResponse, SimpleOkResponse};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use rand::RngCore;
use std::sync::Arc;

use crate::routes::{bad_request, internal_err, not_found, ApiResult};
use crate::state::{AppState, PtySessionEntry};

#[utoipa::path(
    post,
    path = "/api/v1/pty",
    tag = "pty",
    request_body = CreatePtyRequest,
    responses(
        (status = 200, description = "Interactive PTY session created", body = CreatePtyResponse),
        (status = 500, description = "Failed to spawn PTY", body = ApiError)
    )
)]
pub async fn create_pty(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreatePtyRequest>,
) -> ApiResult<CreatePtyResponse> {
    let cols = req.cols.unwrap_or(120).clamp(20, 400);
    let rows = req.rows.unwrap_or(32).clamp(6, 120);

    let cwd_dir = match req.cwd_mode.as_deref() {
        Some("source") => get_current_target_at(&state.workspace_root)
            .ok()
            .map(|t| state.workspace_root.join(SRCS_DIR).join(t))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| state.workspace_root.clone()),
        _ => state.workspace_root.clone(),
    };

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| internal_err(format!("创建 PTY 失败: {e}")))?;

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let mut cmd = CommandBuilder::new(&shell);
    if shell.ends_with("bash") || shell.ends_with("zsh") {
        cmd.arg("-l");
    }
    cmd.cwd(&cwd_dir);
    cmd.env("TERM", "xterm-256color");
    cmd.env("OWBM_ROOT", &state.workspace_root);

    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| internal_err(format!("启动终端 Shell 失败: {e}")))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| internal_err(format!("获取 PTY 写入端失败: {e}")))?;

    let mut id_bytes = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut id_bytes);
    let pty_id: String = id_bytes.iter().map(|b| format!("{:02x}", b)).collect();
    let cwd_str = cwd_dir.display().to_string();

    state.pty_sessions.lock().unwrap().insert(
        pty_id.clone(),
        PtySessionEntry {
            master: pair.master,
            writer,
            child,
            cwd: cwd_str.clone(),
            attached: false,
        },
    );

    Ok(Json(CreatePtyResponse {
        pty_id,
        cwd: cwd_str,
    }))
}

#[utoipa::path(
    delete,
    path = "/api/v1/pty/{id}",
    tag = "pty",
    params(("id" = String, Path, description = "PTY session ID")),
    responses(
        (status = 200, description = "PTY session closed", body = SimpleOkResponse),
        (status = 404, description = "PTY session not found", body = ApiError)
    )
)]
pub async fn delete_pty(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<SimpleOkResponse> {
    let mut guard = state.pty_sessions.lock().unwrap();
    if let Some(mut s) = guard.remove(&id) {
        let _ = s.child.kill();
        Ok(Json(SimpleOkResponse {
            ok: true,
            message: format!("已关闭 PTY 会话 {}", id),
        }))
    } else if id.is_empty() {
        Err(bad_request("无效 pty_id"))
    } else {
        Err(not_found(format!("PTY 会话 '{}' 不存在", id)))
    }
}
