use axum::{
    extract::{Path as AxumPath, Query, State},
    Json,
};
use owbm_core::build::check_build_stages_at;
use owbm_core::build_log::{build_log_root, delete_cli_build_log, list_runs};
use owbm_protocol::rest::{
    AckLogResponse, ApiError, BuildStagesResponse, CliBuildLogDto, RunStageRequest,
    SimpleOkResponse, SourceConfigDto, TaskLogsResponse, TaskSummary, TasksResponse,
};
use serde::Deserialize;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::routes::{bad_request, conflict, not_found, ApiResult};
use crate::state::{log_entry_to_dto, spawn_stage_task, spool_meta_to_summary, AppState};

#[utoipa::path(
    get,
    path = "/api/v1/build/stages",
    tag = "build",
    responses((status = 200, description = "Five-stage OpenWrt build readiness status", body = BuildStagesResponse))
)]
pub async fn get_build_stages(
    State(state): State<Arc<AppState>>,
) -> ApiResult<BuildStagesResponse> {
    let root = state.workspace_root.clone();
    let st = tokio::task::spawn_blocking(move || check_build_stages_at(&root))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;

    Ok(Json(BuildStagesResponse {
        owbm_target: st.owbm_target,
        owrt_target: st.owrt_target,
        src_dir: st.src_dir,
        source_exists: st.source_exists,
        source_config: st.source_config.map(|c| SourceConfigDto {
            url: c.url,
            revision: c.revision,
        }),
        feeds_ready: st.feeds_ready,
        config_exists: st.config_exists,
        config_dirty: st.config_dirty,
        dl_file_count: st.dl_file_count,
        dl_tiny_count: st.dl_tiny_count,
        dl_tiny_files: st.dl_tiny_files,
        latest_firmware: st.latest_firmware,
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/build/stage",
    tag = "build",
    request_body = RunStageRequest,
    responses(
        (status = 200, description = "Stage build task started", body = TaskSummary),
        (status = 409, description = "Another task or CLI build is active", body = ApiError)
    )
)]
pub async fn post_build_stage(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RunStageRequest>,
) -> ApiResult<TaskSummary> {
    let summary = spawn_stage_task(state, req).map_err(|e| conflict(format!("{e:#}")))?;
    Ok(Json(summary))
}

#[utoipa::path(
    get,
    path = "/api/v1/tasks",
    tag = "tasks",
    responses((status = 200, description = "Active task, unacked server spool logs, and recent CLI logs", body = TasksResponse))
)]
pub async fn get_tasks(State(state): State<Arc<AppState>>) -> ApiResult<TasksResponse> {
    let active = state.active_task_summary();
    let unacked = state.unacked_runs();
    let cli_logs = list_runs(&state.workspace_root, 10)
        .into_iter()
        .map(|m| CliBuildLogDto {
            id: m.id,
            started_at: m.started_at,
            started_epoch: m.started_epoch,
            ended_epoch: m.ended_epoch,
            duration_ms: m.duration_ms,
            owbm_target: m.owbm_target,
            owrt_target: m.owrt_target,
            exit_code: m.exit_code,
            success: m.success,
            interrupted: m.interrupted,
            argv: m.argv,
            log_file: m.log_file,
        })
        .collect();
    Ok(Json(TasksResponse {
        active,
        unacked,
        cli_logs,
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/tasks/{id}",
    tag = "tasks",
    params(("id" = String, Path, description = "Task run ID")),
    responses(
        (status = 200, description = "Task metadata", body = TaskSummary),
        (status = 404, description = "Task not found", body = ApiError)
    )
)]
pub async fn get_task_by_id(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<TaskSummary> {
    if let Some(active) = state.active_task_summary() {
        if active.run_id == id {
            return Ok(Json(active));
        }
    }
    let meta = state
        .spool
        .lock()
        .unwrap()
        .get_meta(&id)
        .ok_or_else(|| not_found(format!("任务 '{}' 不存在或已清理", id)))?;
    Ok(Json(spool_meta_to_summary(meta)))
}

#[utoipa::path(
    post,
    path = "/api/v1/tasks/{id}/cancel",
    tag = "tasks",
    params(("id" = String, Path, description = "Running task ID")),
    responses(
        (status = 200, description = "Cancellation signal queued", body = SimpleOkResponse),
        (status = 404, description = "Active task not found", body = ApiError)
    )
)]
pub async fn post_task_cancel(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<SimpleOkResponse> {
    let guard = state.active_task.lock().unwrap();
    match guard.as_ref() {
        Some(active) if active.summary.run_id == id => {
            active.cancel.store(true, Ordering::SeqCst);
            if let Some(pid) = *active.active_pid.lock().unwrap() {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid as i32),
                    nix::sys::signal::Signal::SIGINT,
                );
            }
            Ok(Json(SimpleOkResponse {
                ok: true,
                message: format!("已向任务 {} 发送停止信号", id),
            }))
        }
        _ => Err(not_found(format!("当前没有运行中的任务 '{}'", id))),
    }
}

#[derive(Debug, Deserialize)]
pub struct TaskLogsQuery {
    pub after_seq: Option<u64>,
    pub limit: Option<usize>,
}

#[utoipa::path(
    get,
    path = "/api/v1/tasks/{id}/logs",
    tag = "tasks",
    params(
        ("id" = String, Path, description = "Task run ID"),
        ("after_seq" = Option<u64>, Query, description = "Return entries with seq > after_seq"),
        ("limit" = Option<usize>, Query, description = "Max entries per page (default 1000, max 5000)")
    ),
    responses(
        (status = 200, description = "Incremental log entries", body = TaskLogsResponse),
        (status = 404, description = "Log spool not found", body = ApiError)
    )
)]
pub async fn get_task_logs(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<TaskLogsQuery>,
) -> ApiResult<TaskLogsResponse> {
    let after_seq = q.after_seq.unwrap_or(0);
    let limit = q.limit.unwrap_or(1000);
    let (entries, has_more, final_seq) = {
        let spool = state.spool.lock().unwrap();
        let meta = spool
            .get_meta(&id)
            .ok_or_else(|| not_found(format!("临时日志 '{}' 不存在或已被确认删除", id)))?;
        let (items, more) = spool
            .read_after_seq(&id, after_seq, limit)
            .map_err(|e| bad_request(format!("{e:#}")))?;
        let final_seq = state
            .active_task_summary()
            .filter(|a| a.run_id == id)
            .map(|a| a.final_seq)
            .unwrap_or(meta.final_seq);
        (items, more, final_seq)
    };

    Ok(Json(TaskLogsResponse {
        run_id: id,
        entries: entries.into_iter().map(log_entry_to_dto).collect(),
        has_more,
        final_seq,
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/logs/{run_id}/ack",
    tag = "tasks",
    params(("run_id" = String, Path, description = "Completed task run ID archived on client")),
    responses(
        (status = 200, description = "Server spool deleted", body = AckLogResponse),
        (status = 409, description = "Cannot ACK while task is still running", body = ApiError)
    )
)]
pub async fn post_log_ack(
    State(state): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
) -> ApiResult<AckLogResponse> {
    if state
        .active_task_summary()
        .is_some_and(|a| a.run_id == run_id)
    {
        return Err(conflict("任务仍在运行中，完成后才能确认删除临时日志"));
    }
    let deleted = state
        .spool
        .lock()
        .unwrap()
        .ack_and_delete(&run_id)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(AckLogResponse { run_id, deleted }))
}

#[utoipa::path(
    get,
    path = "/api/v1/cli-logs/{run_id}",
    tag = "tasks",
    params(("run_id" = String, Path, description = "CLI build log ID")),
    responses(
        (status = 200, description = "Raw CLI build log text", body = String),
        (status = 404, description = "CLI log not found", body = ApiError)
    )
)]
pub async fn get_cli_log_content(
    State(state): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<String, (axum::http::StatusCode, Json<ApiError>)> {
    if run_id.is_empty() || run_id.contains('/') || run_id.contains('\\') || run_id.contains("..") {
        return Err(bad_request("非法 run_id"));
    }
    let path = build_log_root(&state.workspace_root)
        .join(&run_id)
        .join("build.log");
    tokio::fs::read_to_string(&path)
        .await
        .map_err(|_| not_found(format!("CLI 日志 '{}' 不存在", run_id)))
}

#[utoipa::path(
    delete,
    path = "/api/v1/cli-logs/{run_id}",
    tag = "tasks",
    params(("run_id" = String, Path, description = "CLI build log ID to prune after client archive")),
    responses((status = 200, description = "CLI log deleted", body = AckLogResponse))
)]
pub async fn delete_cli_log(
    State(state): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
) -> ApiResult<AckLogResponse> {
    let deleted = delete_cli_build_log(&state.workspace_root, &run_id)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(AckLogResponse { run_id, deleted }))
}
