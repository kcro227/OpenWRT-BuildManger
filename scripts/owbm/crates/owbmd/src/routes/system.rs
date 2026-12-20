use axum::{extract::State, Json};
use owbm_core::metrics::HostMonitor;
use owbm_protocol::events::ServerEvent;
use owbm_protocol::rest::{
    ApiError, DaemonConfigDto, HealthResponse, HostMetricsDto, ShutdownMode, ShutdownRequest,
    ShutdownResponse, UpdateDaemonConfigRequest,
};
use owbm_protocol::{MIN_CLIENT_VERSION, PROTOCOL_VERSION};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::routes::ApiResult;
use crate::state::{metrics_to_dto, AppState};

#[utoipa::path(
    get,
    path = "/api/v1/health",
    tag = "system",
    responses((status = 200, description = "Daemon health and protocol handshake", body = HealthResponse))
)]
pub async fn get_health(State(state): State<Arc<AppState>>) -> ApiResult<HealthResponse> {
    let active_task = state.active_task_summary();
    let external_lock = state.external_lock.read().unwrap().clone();
    let unacked_log_count = state.unacked_runs().len();
    Ok(Json(HealthResponse {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION.to_string(),
        min_client_version: MIN_CLIENT_VERSION.to_string(),
        workspace_root: state.workspace_root.display().to_string(),
        workspace_hash: state.workspace_hash.clone(),
        managed_by_client: state.managed_by_client,
        pid: std::process::id(),
        uptime_secs: state.started_at.elapsed().as_secs(),
        active_task,
        external_lock,
        unacked_log_count,
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/daemon/config",
    tag = "system",
    responses(
        (status = 200, description = "Current daemon runtime configuration", body = DaemonConfigDto),
        (status = 401, description = "Unauthorized", body = ApiError)
    )
)]
pub async fn get_daemon_config(State(state): State<Arc<AppState>>) -> ApiResult<DaemonConfigDto> {
    Ok(Json(state.daemon_config_dto()))
}

#[utoipa::path(
    patch,
    path = "/api/v1/daemon/config",
    tag = "system",
    request_body = UpdateDaemonConfigRequest,
    responses(
        (status = 200, description = "Updated daemon runtime configuration", body = DaemonConfigDto),
        (status = 401, description = "Unauthorized", body = ApiError)
    )
)]
pub async fn patch_daemon_config(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpdateDaemonConfigRequest>,
) -> ApiResult<DaemonConfigDto> {
    {
        let mut cfg = state.runtime_cfg.write().unwrap();
        if let Some(t) = req.idle_timeout_secs {
            cfg.idle_timeout_secs = t;
        }
        if let Some(n) = req.max_unacked_runs {
            cfg.spool_quota.max_unacked_runs = n.clamp(1, 20);
        }
        if let Some(b) = req.max_total_spool_bytes {
            cfg.spool_quota.max_total_bytes = b.max(1024 * 1024);
        }
        let quota = cfg.spool_quota;
        state.spool.lock().unwrap().set_quota(quota);
    }
    Ok(Json(state.daemon_config_dto()))
}

#[utoipa::path(
    post,
    path = "/api/v1/daemon/shutdown",
    tag = "system",
    request_body = ShutdownRequest,
    responses(
        (status = 200, description = "Shutdown scheduling result", body = ShutdownResponse),
        (status = 401, description = "Unauthorized", body = ApiError)
    )
)]
pub async fn post_daemon_shutdown(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ShutdownRequest>,
) -> ApiResult<ShutdownResponse> {
    if !state.managed_by_client && !req.force_even_if_unmanaged {
        return Ok(Json(ShutdownResponse {
            scheduled: false,
            mode: req.mode,
            message: "owbmd 由手动/systemd 启动，保持常驻不自动退出".into(),
        }));
    }

    match req.mode {
        ShutdownMode::Immediate => {
            if let Some(ref active) = *state.active_task.lock().unwrap() {
                active.cancel.store(true, Ordering::SeqCst);
            }
            state.emit(ServerEvent::DaemonShuttingDown {
                reason: "client_immediate_shutdown".into(),
            });
            let notify = state.shutdown_notify.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                notify.notify_one();
            });
            Ok(Json(ShutdownResponse {
                scheduled: true,
                mode: req.mode,
                message: "已安排立即优雅关闭 owbmd".into(),
            }))
        }
        ShutdownMode::AfterActiveTask => {
            let has_task = state.active_task.lock().unwrap().is_some();
            if has_task {
                state.shutdown_after_task.store(true, Ordering::SeqCst);
                Ok(Json(ShutdownResponse {
                    scheduled: true,
                    mode: req.mode,
                    message: "已标记：当前后台任务完成后自动退出 owbmd".into(),
                }))
            } else {
                state.emit(ServerEvent::DaemonShuttingDown {
                    reason: "client_exit_idle".into(),
                });
                let notify = state.shutdown_notify.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    notify.notify_one();
                });
                Ok(Json(ShutdownResponse {
                    scheduled: true,
                    mode: req.mode,
                    message: "当前无运行中任务，已安排退出 owbmd".into(),
                }))
            }
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/host/metrics",
    tag = "system",
    responses(
        (status = 200, description = "Latest Linux/WSL host resource metrics", body = HostMetricsDto),
        (status = 401, description = "Unauthorized", body = ApiError)
    )
)]
pub async fn get_host_metrics(State(state): State<Arc<AppState>>) -> ApiResult<HostMetricsDto> {
    let cached = state.last_metrics.read().unwrap().clone();
    if cached.cpu_cores > 0 {
        return Ok(Json(cached));
    }
    let mut mon = HostMonitor::new();
    let fresh = metrics_to_dto(mon.sample(&state.workspace_root));
    *state.last_metrics.write().unwrap() = fresh.clone();
    Ok(Json(fresh))
}
