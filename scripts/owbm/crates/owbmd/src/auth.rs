use anyhow::{Context, Result};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use owbm_core::owrt::sha256_hex;
use owbm_protocol::rest::ApiError;
use rand::RngCore;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::state::AppState;

pub fn workspace_hash(root: &Path) -> String {
    let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    sha256_hex(canonical.to_string_lossy().as_bytes())[..16].to_string()
}

pub fn default_token_path(root: &Path) -> PathBuf {
    if let Ok(explicit) = std::env::var("OWBM_TOKEN_FILE") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home)
        .join(".config")
        .join("owbm")
        .join("tokens")
        .join(format!("{}.token", workspace_hash(root)))
}

pub fn load_or_create_token(root: &Path, explicit_path: Option<&Path>) -> Result<(String, PathBuf)> {
    let path = explicit_path
        .map(PathBuf::from)
        .unwrap_or_else(|| default_token_path(root));

    if path.is_file() {
        let existing = fs::read_to_string(&path)
            .with_context(|| format!("读取 token 文件 {} 失败", path.display()))?
            .trim()
            .to_string();
        if existing.len() >= 32 {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            return Ok((existing, path));
        }
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建 token 目录 {} 失败", parent.display()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    fs::write(&path, format!("{token}\n"))
        .with_context(|| format!("写入 token 文件 {} 失败", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("设置 {} 权限为 0600 失败", path.display()))?;

    Ok((token, path))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn host_allowed(host_header: &str, allowed_hosts: &[String]) -> bool {
    let host_only = if let Some(rest) = host_header.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_header.split(':').next().unwrap_or("")
    };
    allowed_hosts
        .iter()
        .any(|h| h == "*" || h.eq_ignore_ascii_case(host_only))
}

pub async fn auth_and_csrf_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    // Block browser-originated requests (CSRF / DNS rebinding defense)
    if req.headers().contains_key(header::ORIGIN) {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiError {
                code: "origin_forbidden".into(),
                message: "拒绝携带浏览器 Origin 头的跨域请求".into(),
            }),
        )
            .into_response();
    }

    // Validate Host header when present
    if let Some(host_val) = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()) {
        if !host_allowed(host_val, &state.allowed_hosts) {
            return (
                StatusCode::FORBIDDEN,
                Json(ApiError {
                    code: "host_forbidden".into(),
                    message: format!("Host 头 '{}' 不在允许白名单内", host_val),
                }),
            )
                .into_response();
        }
    }

    // /api/v1/health is intentionally unauthenticated for discovery & protocol version handshake
    if req.uri().path() == "/api/v1/health" {
        return next.run(req).await;
    }

    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);

    match provided {
        Some(tok) if constant_time_eq(tok.as_bytes(), state.token.as_bytes()) => {
            next.run(req).await
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(ApiError {
                code: "unauthorized".into(),
                message: "缺少或无效的 Bearer Token".into(),
            }),
        )
            .into_response(),
    }
}
