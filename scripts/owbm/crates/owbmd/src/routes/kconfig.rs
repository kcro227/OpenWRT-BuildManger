use axum::{
    extract::{Path as AxumPath, Query, State},
    Json,
};
use owbm_core::config::{get_current_owrt_target_at, get_current_target_at};
use owbm_core::constants::SRCS_DIR;
use owbm_core::owrt::scan_owrt_targets;
use owbm_core::targets::{load_archive_at, save_archive_at, SwitchDecision};
use owbm_protocol::events::ServerEvent;
use owbm_protocol::kconfig_dto::{
    KconfigChangeResponse, KconfigMenuContentDto, KconfigSearchResponse, KconfigSessionInfoDto,
    KconfigSetValueRequest, KconfigSymbolDetailDto, KconfigSyncResponse, KconfigToggleRequest,
    OpenKconfigSessionRequest,
};
use owbm_protocol::rest::{ApiError, SimpleOkResponse};
use serde::Deserialize;
use std::sync::Arc;

use crate::kconfig_session::KconfigSession;
use crate::routes::{bad_request, conflict, not_found, ApiResult};
use crate::state::{ensure_writable, AppState};

#[utoipa::path(
    post,
    path = "/api/v1/kconfig/session/open",
    tag = "kconfig",
    request_body = OpenKconfigSessionRequest,
    responses(
        (status = 200, description = "Opened or refreshed Kconfig engine session", body = KconfigSessionInfoDto),
        (status = 400, description = "Failed to load Kconfig tree", body = ApiError)
    )
)]
pub async fn post_kconfig_open(
    State(state): State<Arc<AppState>>,
    Json(req): Json<OpenKconfigSessionRequest>,
) -> ApiResult<KconfigSessionInfoDto> {
    let state_bg = state.clone();
    let info = tokio::task::spawn_blocking(move || -> anyhow::Result<KconfigSessionInfoDto> {
        let root = &state_bg.workspace_root;
        let owbm = get_current_target_at(root)?;

        // Reuse already-parsed Kconfig tree when same owbm_target and !force_reload
        if !req.force_reload {
            let mut guard = state_bg.kconfig_session.lock().unwrap();
            if let Some(ref mut sess) = *guard {
                if sess.owbm_target == owbm {
                    sess.reload_config()?;
                    return Ok(sess.session_info(root));
                }
            }
        }

        let session = KconfigSession::open(root, &owbm)?;
        let info = session.session_info(root);
        *state_bg.kconfig_session.lock().unwrap() = Some(session);
        Ok(info)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    Ok(Json(info))
}

#[utoipa::path(
    get,
    path = "/api/v1/kconfig/menus/{menu_id}",
    tag = "kconfig",
    params(("menu_id" = String, Path, description = "Menu node ID ('root' or 'mN')")),
    responses(
        (status = 200, description = "Menu submenus and visible items", body = KconfigMenuContentDto),
        (status = 404, description = "Session or menu not found", body = ApiError)
    )
)]
pub async fn get_kconfig_menu(
    State(state): State<Arc<AppState>>,
    AxumPath(menu_id): AxumPath<String>,
) -> ApiResult<KconfigMenuContentDto> {
    let guard = state.kconfig_session.lock().unwrap();
    let Some(ref sess) = *guard else {
        return Err(not_found("Kconfig 会话尚未打开，请先调用 POST /kconfig/session/open"));
    };
    let content = sess
        .menu_content(&menu_id)
        .map_err(|e| not_found(format!("{e:#}")))?;
    Ok(Json(content))
}

#[derive(Debug, Deserialize)]
pub struct KconfigSearchQuery {
    pub q: Option<String>,
    pub limit: Option<usize>,
    pub include_hidden: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/api/v1/kconfig/search",
    tag = "kconfig",
    params(
        ("q" = String, Query, description = "Search query (symbol or prompt)"),
        ("limit" = Option<usize>, Query, description = "Max results (default 100)"),
        ("include_hidden" = Option<bool>, Query, description = "Include currently hidden symbols")
    ),
    responses(
        (status = 200, description = "Matching Kconfig symbols", body = KconfigSearchResponse),
        (status = 404, description = "Session not opened", body = ApiError)
    )
)]
pub async fn get_kconfig_search(
    State(state): State<Arc<AppState>>,
    Query(q): Query<KconfigSearchQuery>,
) -> ApiResult<KconfigSearchResponse> {
    let guard = state.kconfig_session.lock().unwrap();
    let Some(ref sess) = *guard else {
        return Err(not_found("Kconfig 会话尚未打开"));
    };
    let resp = sess.search(
        q.q.as_deref().unwrap_or(""),
        q.limit.unwrap_or(120),
        q.include_hidden.unwrap_or(false),
    );
    Ok(Json(resp))
}

#[utoipa::path(
    get,
    path = "/api/v1/kconfig/symbols/{name}",
    tag = "kconfig",
    params(("name" = String, Path, description = "Symbol name (with or without CONFIG_ prefix)")),
    responses(
        (status = 200, description = "Detailed symbol inspection", body = KconfigSymbolDetailDto),
        (status = 404, description = "Session or symbol not found", body = ApiError)
    )
)]
pub async fn get_kconfig_symbol(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> ApiResult<KconfigSymbolDetailDto> {
    let guard = state.kconfig_session.lock().unwrap();
    let Some(ref sess) = *guard else {
        return Err(not_found("Kconfig 会话尚未打开"));
    };
    let detail = sess
        .symbol_detail(&name)
        .map_err(|e| not_found(format!("{e:#}")))?;
    Ok(Json(detail))
}

#[utoipa::path(
    post,
    path = "/api/v1/kconfig/toggle",
    tag = "kconfig",
    request_body = KconfigToggleRequest,
    responses(
        (status = 200, description = "Toggled Kconfig symbol with dependency diff", body = KconfigChangeResponse),
        (status = 400, description = "Symbol locked or invalid", body = ApiError),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn post_kconfig_toggle(
    State(state): State<Arc<AppState>>,
    Json(req): Json<KconfigToggleRequest>,
) -> ApiResult<KconfigChangeResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let mut guard = state.kconfig_session.lock().unwrap();
    let Some(ref mut sess) = *guard else {
        return Err(not_found("Kconfig 会话尚未打开"));
    };
    let resp = sess
        .toggle_symbol(&state.workspace_root, &req.symbol)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    drop(guard);
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("kconfig_changed:{}", resp.symbol),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/kconfig/set-value",
    tag = "kconfig",
    request_body = KconfigSetValueRequest,
    responses(
        (status = 200, description = "Updated Kconfig symbol value", body = KconfigChangeResponse),
        (status = 400, description = "Validation or lock error", body = ApiError),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn post_kconfig_set_value(
    State(state): State<Arc<AppState>>,
    Json(req): Json<KconfigSetValueRequest>,
) -> ApiResult<KconfigChangeResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let mut guard = state.kconfig_session.lock().unwrap();
    let Some(ref mut sess) = *guard else {
        return Err(not_found("Kconfig 会话尚未打开"));
    };
    let resp = sess
        .set_symbol_value(&state.workspace_root, &req.symbol, &req.value)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    drop(guard);
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("kconfig_changed:{}", resp.symbol),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/kconfig/sync-olddefconfig",
    tag = "kconfig",
    responses(
        (status = 200, description = "Synchronized .config via conf --olddefconfig", body = KconfigSyncResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn post_kconfig_sync_olddefconfig(
    State(state): State<Arc<AppState>>,
) -> ApiResult<KconfigSyncResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let state_bg = state.clone();
    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<KconfigSyncResponse> {
        let mut guard = state_bg.kconfig_session.lock().unwrap();
        let Some(ref mut sess) = *guard else {
            anyhow::bail!("Kconfig 会话尚未打开");
        };
        sess.sync_olddefconfig(&state_bg.workspace_root)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: "kconfig_olddefconfig".into(),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/kconfig/save-archive",
    tag = "kconfig",
    responses((status = 200, description = "Saved .config to platform archive", body = SimpleOkResponse))
)]
pub async fn post_kconfig_save_archive(
    State(state): State<Arc<AppState>>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root).map_err(|e| bad_request(format!("{e:#}")))?;
    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm))
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let saved = save_archive_at(&root, &owbm, &known).map_err(|e| bad_request(format!("{e:#}")))?;
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("kconfig_saved:{}", saved.id()),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已将当前 .config 保存到 {} 存档", saved.id()),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/kconfig/discard",
    tag = "kconfig",
    responses((status = 200, description = "Discarded unsaved .config edits from archive", body = SimpleOkResponse))
)]
pub async fn post_kconfig_discard(
    State(state): State<Arc<AppState>>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root).map_err(|e| bad_request(format!("{e:#}")))?;
    let target = get_current_owrt_target_at(&root)
        .map_err(|e| bad_request(format!("{e:#}")))?
        .ok_or_else(|| bad_request("当前未选择硬件平台"))?;

    let loaded = load_archive_at(&root, &owbm, &target, Some(SwitchDecision::Discard))
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if !loaded {
        return Err(bad_request(format!("平台 {} 尚无存档可供恢复", target.id())));
    }
    if let Some(ref mut sess) = *state.kconfig_session.lock().unwrap() {
        let _ = sess.reload_config();
    }
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("kconfig_discarded:{}", target.id()),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已放弃未保存更改并从 {} 存档恢复 .config", target.id()),
    }))
}
