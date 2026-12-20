use axum::{
    body::{Body, Bytes},
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::Response,
    Json,
};
use owbm_core::backup::{
    export_backup_at, export_backup_to_archive_bytes, export_dotconfig_at,
    import_backup_with_options, import_dotconfig_at, import_from_staged_upload,
    preview_dotconfig_at, preview_import_from_path, stage_uploaded_archive_and_preview,
    BackupArchiveFormat, FeedsConflictMode, ImportOptions, ImportPreview, TargetConflictMode,
};
use owbm_core::config::{get_current_owrt_target_at, get_current_target_at, read_current_target};
use owbm_core::constants::{CONFIG_FILE, SRCS_DIR, SourceConfig, TARGETS_DIR};
use owbm_core::owrt::{scan_owrt_targets, OwrtTarget};
use owbm_core::status::{status_snapshot_at, GitSummary};
use owbm_core::targets::{
    list_rows_at, load_archive_at, matches_target, save_archive_at, select_source_target_at,
    switch_to_at, target_add_at, target_remove_at, SwitchDecision, SwitchOutcome,
};
use owbm_core::workspace::{list_artifacts_at, list_source_targets_at};
use owbm_protocol::events::ServerEvent;
use owbm_protocol::rest::{
    ApiError, ArtifactDto, ArtifactsResponse, CreateSourceTargetRequest, DotConfigPreviewRequest,
    DotConfigPreviewResponse, ExportImportRequest, ExportManifestDto, FeedsConflictModeDto,
    GitSummaryDto, ImportDotConfigRequest, ImportDotConfigResponse, ImportPreviewResponse,
    ImportTargetPreviewDto, ImportTargetsRequest, PlatformDto, PlatformLoadRequest,
    PlatformUseRequest, PlatformUseResponse, PlatformsResponse, SimpleOkResponse, SourceConfigDto,
    SourceTargetDto, SourceTargetsResponse, StatusResponse, SwitchDecisionDto,
    TargetConflictModeDto,
};
use serde::Deserialize;
use std::sync::Arc;

use crate::routes::{bad_request, conflict, into_err_response, not_found, ApiResult};
use crate::state::{ensure_writable, AppState};

fn git_dto(g: GitSummary) -> GitSummaryDto {
    GitSummaryDto {
        is_git_repo: g.is_git_repo,
        branch: g.branch,
        head_short: g.head_short,
        head_full: g.head_full,
        dirty_files: g.dirty_files,
    }
}

fn to_switch_decision(d: Option<SwitchDecisionDto>) -> Option<SwitchDecision> {
    d.map(|x| match x {
        SwitchDecisionDto::Save => SwitchDecision::Save,
        SwitchDecisionDto::Discard => SwitchDecision::Discard,
        SwitchDecisionDto::Cancel => SwitchDecision::Cancel,
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/status",
    tag = "workspace",
    responses(
        (status = 200, description = "Workspace status overview", body = StatusResponse),
        (status = 401, description = "Unauthorized", body = ApiError)
    )
)]
pub async fn get_status(State(state): State<Arc<AppState>>) -> ApiResult<StatusResponse> {
    let root = state.workspace_root.clone();
    let snap = tokio::task::spawn_blocking(move || status_snapshot_at(&root, true))
        .await
        .map_err(|e| bad_request(e))?
        .map_err(|e| bad_request(format!("{e:#}")))?;

    Ok(Json(StatusResponse {
        workspace_root: snap.workspace_root,
        owbm_target: snap.owbm_target,
        owrt_target: snap.owrt_target,
        src_dir: snap.src_dir,
        src_exists: snap.src_exists,
        src_config: snap.src_config,
        src_config_exists: snap.src_config_exists,
        archive_config: snap.archive_config,
        archive_config_exists: snap.archive_config_exists,
        dirty: snap.dirty,
        firmware_path: snap.firmware_path,
        firmware_time_epoch: snap.firmware_time_epoch,
        archived_platform_count: snap.archived_platform_count,
        total_platform_count: snap.total_platform_count,
        custom_script_count: snap.custom_script_count,
        pipeline_count: snap.pipeline_count,
        source_git: git_dto(snap.source_git),
        active_task: state.active_task_summary(),
        external_lock: state.external_lock.read().unwrap().clone(),
        unacked_runs: state.unacked_runs(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/refresh",
    tag = "workspace",
    responses((status = 200, description = "Trigger workspace refresh broadcast", body = SimpleOkResponse))
)]
pub async fn post_refresh(State(state): State<Arc<AppState>>) -> ApiResult<SimpleOkResponse> {
    state.emit(ServerEvent::WorkspaceChanged {
        reason: "manual_refresh".into(),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: "已触发状态刷新".into(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/source-targets",
    tag = "source-targets",
    responses((status = 200, description = "List owbm source targets", body = SourceTargetsResponse))
)]
pub async fn get_source_targets(
    State(state): State<Arc<AppState>>,
) -> ApiResult<SourceTargetsResponse> {
    let root = state.workspace_root.clone();
    let (current, list) = tokio::task::spawn_blocking(move || {
        let cur = read_current_target(&root.join(CONFIG_FILE))?;
        let items = list_source_targets_at(&root, true)?;
        Ok::<_, anyhow::Error>((cur, items))
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    let items = list
        .into_iter()
        .map(|s| SourceTargetDto {
            name: s.name,
            is_current: s.is_current,
            is_template: s.is_template,
            has_source_dir: s.has_source_dir,
            source_config: s.source_config.map(|c| SourceConfigDto {
                url: c.url,
                revision: c.revision,
            }),
            archived_platform_count: s.archived_platform_count,
            source_git: s.source_git.map(git_dto),
        })
        .collect();

    Ok(Json(SourceTargetsResponse { current, items }))
}

#[utoipa::path(
    post,
    path = "/api/v1/source-targets",
    tag = "source-targets",
    request_body = CreateSourceTargetRequest,
    responses(
        (status = 200, description = "Source target created", body = SimpleOkResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn create_source_target(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateSourceTargetRequest>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let custom_cfg = req.source_config.map(|c| SourceConfig {
        url: c.url,
        revision: c.revision,
    });
    let dir = target_add_at(&state.workspace_root, &req.name, custom_cfg)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("source_target_created:{}", req.name),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已创建源码目标 {}（{}）", req.name, dir.display()),
    }))
}

#[derive(Debug, Deserialize)]
pub struct DeleteSourceTargetQuery {
    pub remove_src: Option<bool>,
}

#[utoipa::path(
    delete,
    path = "/api/v1/source-targets/{name}",
    tag = "source-targets",
    params(
        ("name" = String, Path, description = "Source target name"),
        ("remove_src" = Option<bool>, Query, description = "Also delete srcs/<name> directory (default true)")
    ),
    responses(
        (status = 200, description = "Source target deleted", body = SimpleOkResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn delete_source_target(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
    Query(q): Query<DeleteSourceTargetQuery>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let remove_src = q.remove_src.unwrap_or(true);
    let root = state.workspace_root.clone();
    let name_c = name.clone();
    tokio::task::spawn_blocking(move || target_remove_at(&root, &name_c, remove_src))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("source_target_deleted:{name}"),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已删除源码目标 {}", name),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/source-targets/{name}/select",
    tag = "source-targets",
    params(("name" = String, Path, description = "Source target name")),
    responses(
        (status = 200, description = "Source target selected", body = SimpleOkResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn select_source_target(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    select_source_target_at(&state.workspace_root, &name)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    state.invalidate_kconfig_session();
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("source_target_selected:{name}"),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已切换当前源码目标为 {}", name),
    }))
}

fn preview_to_dto(p: ImportPreview) -> ImportPreviewResponse {
    ImportPreviewResponse {
        version: p.version,
        source_kind: p.source_kind,
        resolved_path: p.resolved_path,
        upload_id: p.upload_id,
        has_feeds_config: p.has_feeds_config,
        feeds_count: p.feeds_count,
        new_feeds_count: p.new_feeds_count,
        feeds_differs: p.feeds_differs,
        targets: p
            .targets
            .into_iter()
            .map(|t| ImportTargetPreviewDto {
                name: t.name,
                exists_locally: t.exists_locally,
                has_source_json: t.has_source_json,
                source_url: t.source_url,
                source_revision: t.source_revision,
                archived_platforms: t.archived_platforms,
                custom_scripts: t.custom_scripts,
                has_pipelines: t.has_pipelines,
                patch_count: t.patch_count,
            })
            .collect(),
    }
}

fn to_import_options(req: &ImportTargetsRequest) -> ImportOptions {
    ImportOptions {
        targets: req.targets.clone(),
        import_feeds: req.import_feeds,
        feeds_mode: match req.feeds_mode {
            Some(FeedsConflictModeDto::Merge) => FeedsConflictMode::Merge,
            Some(FeedsConflictModeDto::Overwrite) | None => FeedsConflictMode::Overwrite,
        },
        target_conflict: match req.target_conflict {
            Some(TargetConflictModeDto::Merge) => TargetConflictMode::Merge,
            Some(TargetConflictModeDto::Skip) => TargetConflictMode::Skip,
            Some(TargetConflictModeDto::Overwrite) | None => TargetConflictMode::Overwrite,
        },
        select_target: req.select_target.clone(),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/source-targets/export",
    tag = "source-targets",
    request_body = ExportImportRequest,
    responses((status = 200, description = "Exported targets backup (directory, .zip, or .tar.gz)", body = ExportManifestDto))
)]
pub async fn export_source_targets(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ExportImportRequest>,
) -> ApiResult<ExportManifestDto> {
    let root = state.workspace_root.clone();
    let path = req.path.clone();
    let (resolved, m) = tokio::task::spawn_blocking(move || export_backup_at(&root, &path))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(ExportManifestDto {
        version: m.version,
        package_config: m.package_config,
        targets: m.targets,
        skipped_targets: Vec::new(),
        feeds_imported: false,
        feeds_added_count: 0,
        normalized_scripts: 0,
        selected_target: None,
        resolved_path: Some(resolved.display().to_string()),
        message: Some(format!("已导出配置到 {}", resolved.display())),
    }))
}

#[derive(Debug, Deserialize)]
pub struct ExportArchiveQuery {
    pub format: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/source-targets/export/archive",
    tag = "source-targets",
    params(("format" = Option<String>, Query, description = "Archive format: zip (default) or tar.gz")),
    responses((status = 200, description = "Exported owbm backup archive binary"))
)]
pub async fn download_export_archive(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ExportArchiveQuery>,
) -> Response {
    let fmt = BackupArchiveFormat::from_name(q.format.as_deref().unwrap_or("zip"));
    let fmt = if fmt == BackupArchiveFormat::Directory {
        BackupArchiveFormat::Zip
    } else {
        fmt
    };
    let root = state.workspace_root.clone();
    let result = tokio::task::spawn_blocking(move || export_backup_to_archive_bytes(&root, fmt))
        .await;
    let (bytes, _manifest) = match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return into_err_response(bad_request(format!("{e:#}"))),
        Err(e) => return into_err_response(bad_request(e)),
    };

    let filename = match fmt {
        BackupArchiveFormat::Zip => "owbm-backup.zip",
        BackupArchiveFormat::TarGz => "owbm-backup.tar.gz",
        BackupArchiveFormat::Directory => "owbm-backup.zip",
    };
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    resp
}

#[utoipa::path(
    post,
    path = "/api/v1/source-targets/import/preview",
    tag = "source-targets",
    request_body = ExportImportRequest,
    responses((status = 200, description = "Preview targets backup from directory or archive path", body = ImportPreviewResponse))
)]
pub async fn preview_import_source_targets(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ExportImportRequest>,
) -> ApiResult<ImportPreviewResponse> {
    let root = state.workspace_root.clone();
    let path = req.path.clone();
    let preview = tokio::task::spawn_blocking(move || preview_import_from_path(&root, &path))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(preview_to_dto(preview)))
}

#[derive(Debug, Deserialize)]
pub struct UploadPreviewQuery {
    pub filename: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/source-targets/import/upload-preview",
    tag = "source-targets",
    params(("filename" = Option<String>, Query, description = "Original archive filename (.zip or .tar.gz)")),
    responses((status = 200, description = "Staged uploaded backup archive and returned preview", body = ImportPreviewResponse))
)]
pub async fn upload_preview_import_source_targets(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UploadPreviewQuery>,
    body: Bytes,
) -> ApiResult<ImportPreviewResponse> {
    let root = state.workspace_root.clone();
    let filename = q.filename.unwrap_or_else(|| "owbm-backup.zip".to_string());
    let data = body.to_vec();
    let preview = tokio::task::spawn_blocking(move || {
        stage_uploaded_archive_and_preview(&root, &filename, &data)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(preview_to_dto(preview)))
}

#[utoipa::path(
    post,
    path = "/api/v1/source-targets/import",
    tag = "source-targets",
    request_body = ImportTargetsRequest,
    responses((status = 200, description = "Imported targets backup", body = ExportManifestDto))
)]
pub async fn import_source_targets(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ImportTargetsRequest>,
) -> ApiResult<ExportManifestDto> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let opts = to_import_options(&req);
    let path_opt = req.path.clone().filter(|s| !s.trim().is_empty());
    let upload_opt = req.upload_id.clone().filter(|s| !s.trim().is_empty());

    let summary = tokio::task::spawn_blocking(move || match (upload_opt, path_opt) {
        (Some(uid), _) => import_from_staged_upload(&root, &uid, &opts),
        (None, Some(path)) => import_backup_with_options(&root, &path, &opts),
        (None, None) => anyhow::bail!("请提供导入路径 (path) 或上传暂存 ID (upload_id)"),
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.invalidate_kconfig_session();
    state.emit(ServerEvent::WorkspaceChanged {
        reason: "source_targets_imported".into(),
    });
    Ok(Json(ExportManifestDto {
        version: summary.version,
        package_config: summary.package_config,
        targets: summary.imported_targets,
        skipped_targets: summary.skipped_targets,
        feeds_imported: summary.feeds_imported,
        feeds_added_count: summary.feeds_added_count,
        normalized_scripts: summary.normalized_scripts,
        selected_target: summary.selected_target,
        resolved_path: None,
        message: Some(summary.message),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/platforms/config/preview",
    tag = "platforms",
    request_body = DotConfigPreviewRequest,
    responses((status = 200, description = "Preview OpenWrt .config before importing", body = DotConfigPreviewResponse))
)]
pub async fn post_preview_dotconfig(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DotConfigPreviewRequest>,
) -> ApiResult<DotConfigPreviewResponse> {
    let root = state.workspace_root.clone();
    let content = req.content;
    let p = tokio::task::spawn_blocking(move || preview_dotconfig_at(&root, &content))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(DotConfigPreviewResponse {
        line_count: p.line_count,
        enabled_y_count: p.enabled_y_count,
        module_m_count: p.module_m_count,
        detected_platform: p.detected_platform,
        current_owbm_target: p.current_owbm_target,
        current_platform: p.current_platform,
        archive_exists: p.archive_exists,
        is_valid_config: p.is_valid_config,
        warnings: p.warnings,
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/platforms/config/import",
    tag = "platforms",
    request_body = ImportDotConfigRequest,
    responses((status = 200, description = "Imported single-platform OpenWrt .config", body = ImportDotConfigResponse))
)]
pub async fn post_import_dotconfig(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ImportDotConfigRequest>,
) -> ApiResult<ImportDotConfigResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        import_dotconfig_at(
            &root,
            &req.content,
            req.target_platform.as_deref(),
            req.apply_to_src,
            req.save_archive,
        )
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.invalidate_kconfig_session();
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("platform_config_imported:{}", outcome.platform),
    });
    Ok(Json(ImportDotConfigResponse {
        ok: true,
        owbm_target: outcome.owbm_target,
        platform: outcome.platform,
        applied_to_src: outcome.applied_to_src,
        saved_archive: outcome.saved_archive,
        message: outcome.message,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ExportDotConfigQuery {
    pub source: Option<String>,
    pub target: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/platforms/config/export",
    tag = "platforms",
    params(
        ("source" = Option<String>, Query, description = "active (default) or archive"),
        ("target" = Option<String>, Query, description = "Optional platform ID (e.g. mediatek/filogic)")
    ),
    responses((status = 200, description = "Exported OpenWrt .config text"))
)]
pub async fn get_export_dotconfig(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ExportDotConfigQuery>,
) -> Response {
    let from_source = !matches!(q.source.as_deref(), Some("archive"));
    let root = state.workspace_root.clone();
    let target = q.target;
    let res = tokio::task::spawn_blocking(move || {
        export_dotconfig_at(&root, target.as_deref(), from_source)
    })
    .await;

    let (fname, content) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return into_err_response(not_found(format!("{e:#}"))),
        Err(e) => return into_err_response(bad_request(e)),
    };

    let mut resp = Response::new(Body::from(content));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    resp
}

#[derive(Debug, Deserialize)]
pub struct PlatformsQuery {
    pub filter: Option<String>,
    pub archived_only: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/api/v1/platforms",
    tag = "platforms",
    params(
        ("filter" = Option<String>, Query, description = "Substring filter"),
        ("archived_only" = Option<bool>, Query, description = "Return only archived platforms")
    ),
    responses((status = 200, description = "Available OpenWrt hardware platforms", body = PlatformsResponse))
)]
pub async fn get_platforms(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PlatformsQuery>,
) -> ApiResult<PlatformsResponse> {
    let root = state.workspace_root.clone();
    let filter_str = q.filter.unwrap_or_default().trim().to_ascii_lowercase();
    let archived_only = q.archived_only.unwrap_or(false);

    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<PlatformsResponse> {
        let owbm = get_current_target_at(&root)?;
        let src_dir = root.join(SRCS_DIR).join(&owbm);
        if !src_dir.is_dir() {
            return Ok(PlatformsResponse {
                owbm_target: owbm,
                current_platform: None,
                total_count: 0,
                archived_count: 0,
                items: Vec::new(),
            });
        }
        let known = scan_owrt_targets(&src_dir)?;
        let current = get_current_owrt_target_at(&root)?;
        let rows = list_rows_at(&root.join(TARGETS_DIR), &owbm, &known, current.as_ref());
        let archived_count = rows.iter().filter(|(_, a, _)| *a).count();
        let total_count = rows.len();

        let mut items: Vec<PlatformDto> = known
            .into_iter()
            .zip(rows.into_iter())
            .filter(|(_, (id, archived, _))| {
                matches_target(id, *archived, &filter_str, archived_only)
            })
            .map(|(t, (id, archived, is_current))| PlatformDto {
                id,
                board: t.board,
                subtarget: t.subtarget,
                archived,
                is_current,
            })
            .collect();

        // Sort: current first, then archived, then alphabetical
        items.sort_by(|a, b| {
            b.is_current
                .cmp(&a.is_current)
                .then_with(|| b.archived.cmp(&a.archived))
                .then_with(|| a.id.cmp(&b.id))
        });

        Ok(PlatformsResponse {
            owbm_target: owbm,
            current_platform: current.map(|t| t.id()),
            total_count,
            archived_count,
            items,
        })
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/platforms/use",
    tag = "platforms",
    request_body = PlatformUseRequest,
    responses(
        (status = 200, description = "Switched OpenWrt platform", body = PlatformUseResponse),
        (status = 409, description = "Workspace write locked or unsaved dirty config", body = ApiError)
    )
)]
pub async fn post_platform_use(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PlatformUseRequest>,
) -> ApiResult<PlatformUseResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root).map_err(|e| bad_request(format!("{e:#}")))?;
    let src_dir = root.join(SRCS_DIR).join(&owbm);
    let known = scan_owrt_targets(&src_dir).map_err(|e| bad_request(format!("{e:#}")))?;
    let target = OwrtTarget::resolve(&req.target, &known).map_err(|e| bad_request(format!("{e:#}")))?;

    let outcome = switch_to_at(&root, &owbm, &target, to_switch_decision(req.decision))
        .map_err(|e| conflict(format!("{e:#}")))?;
    state.invalidate_kconfig_session();

    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("platform_use:{}", target.id()),
    });

    let resp = match outcome {
        SwitchOutcome::Switched => PlatformUseResponse {
            outcome: "switched".into(),
            backup_path: None,
            message: format!("已切换到 {} 并载入存档", target.id()),
        },
        SwitchOutcome::BackedUp(p) => PlatformUseResponse {
            outcome: "backed_up".into(),
            backup_path: Some(p.display().to_string()),
            message: format!("已切换到 {}（原 .config 已备份为 {}）", target.id(), p.display()),
        },
        SwitchOutcome::NoArchive => PlatformUseResponse {
            outcome: "no_archive".into(),
            backup_path: None,
            message: format!("已切换到 {}（该平台尚无存档）", target.id()),
        },
        SwitchOutcome::Cancelled => PlatformUseResponse {
            outcome: "cancelled".into(),
            backup_path: None,
            message: "已取消切换".into(),
        },
    };
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/platforms/save",
    tag = "platforms",
    responses((status = 200, description = "Saved active .config archive", body = SimpleOkResponse))
)]
pub async fn post_platform_save(State(state): State<Arc<AppState>>) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root).map_err(|e| bad_request(format!("{e:#}")))?;
    let known =
        scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm)).map_err(|e| bad_request(format!("{e:#}")))?;
    let saved = save_archive_at(&root, &owbm, &known).map_err(|e| bad_request(format!("{e:#}")))?;
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("platform_saved:{}", saved.id()),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已保存平台 {} 的配置存档", saved.id()),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/platforms/load",
    tag = "platforms",
    request_body = PlatformLoadRequest,
    responses((status = 200, description = "Loaded platform .config archive", body = SimpleOkResponse))
)]
pub async fn post_platform_load(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PlatformLoadRequest>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root).map_err(|e| bad_request(format!("{e:#}")))?;
    let known =
        scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm)).map_err(|e| bad_request(format!("{e:#}")))?;
    let target = match req.target {
        Some(ref s) if !s.trim().is_empty() => {
            OwrtTarget::resolve(s, &known).map_err(|e| bad_request(format!("{e:#}")))?
        }
        _ => get_current_owrt_target_at(&root)
            .map_err(|e| bad_request(format!("{e:#}")))?
            .ok_or_else(|| bad_request("当前未选择硬件平台"))?,
    };
    let loaded = load_archive_at(&root, &owbm, &target, to_switch_decision(req.decision))
        .map_err(|e| conflict(format!("{e:#}")))?;
    if loaded {
        state.invalidate_kconfig_session();
        state.emit(ServerEvent::WorkspaceChanged {
            reason: format!("platform_loaded:{}", target.id()),
        });
    }
    Ok(Json(SimpleOkResponse {
        ok: loaded,
        message: if loaded {
            format!("已载入 {} 的配置存档", target.id())
        } else {
            "已取消载入".into()
        },
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/artifacts",
    tag = "artifacts",
    responses((status = 200, description = "List compiled firmware artifacts with SHA256", body = ArtifactsResponse))
)]
pub async fn get_artifacts(State(state): State<Arc<AppState>>) -> ApiResult<ArtifactsResponse> {
    let root = state.workspace_root.clone();
    let list = tokio::task::spawn_blocking(move || list_artifacts_at(&root, true))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;

    Ok(Json(ArtifactsResponse {
        items: list
            .into_iter()
            .map(|a| ArtifactDto {
                id: a.id,
                file_name: a.file_name,
                full_path: a.full_path,
                size_bytes: a.size_bytes,
                modified_epoch: a.modified_epoch,
                sha256: a.sha256,
                owbm_target: a.owbm_target,
                owrt_target: a.owrt_target,
            })
            .collect(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/artifacts/{id}/download",
    tag = "artifacts",
    params(("id" = String, Path, description = "Artifact deterministic ID")),
    responses(
        (status = 200, description = "Firmware binary stream"),
        (status = 404, description = "Artifact not found", body = ApiError)
    )
)]
pub async fn download_artifact(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let root = state.workspace_root.clone();
    let list = match tokio::task::spawn_blocking(move || list_artifacts_at(&root, true)).await {
        Ok(Ok(v)) => v,
        _ => return into_err_response(not_found("无法列出固件产物")),
    };
    let Some(item) = list.into_iter().find(|a| a.id == id) else {
        return into_err_response(not_found(format!("固件产物 '{}' 不存在", id)));
    };
    let bytes = match tokio::fs::read(&item.full_path).await {
        Ok(b) => b,
        Err(e) => return into_err_response(not_found(format!("读取固件失败: {e}"))),
    };

    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", item.file_name)) {
        headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha) = HeaderValue::from_str(&item.sha256) {
        headers.insert("x-owbm-sha256", sha);
    }
    resp
}
