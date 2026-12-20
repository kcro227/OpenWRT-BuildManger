use axum::{
    extract::{Path as AxumPath, State},
    Json,
};
use owbm_core::config::{get_current_owrt_target_at, get_current_target_at};
use owbm_core::constants::{PACKAGES_DIR, TARGETS_DIR};
use owbm_core::owrt::archive_packagelist;
use owbm_core::packages::{
    append_feed_entry_at, check_feed_update_at, ensure_feed_config_file_at, feed_config_path_at,
    install_package_to_custom, list_installed_custom_packages, parse_packagelist_entries,
    read_packagelist, remove_custom_package, remove_feed_entry_at, remove_packagelist_line,
    scan_package_feeds, set_package_in_packagelist, sync_check_for_target,
    toggle_packagelist_line, FeedStatusInfo, FeedUpdateCheck, InstalledCustomPkg, PackageListState,
};
use owbm_protocol::events::ServerEvent;
use owbm_protocol::packages_dto::{
    AddPackageFeedRequest, CheckFeedUpdatesRequest, FeedStatusDto, FeedUpdateResultDto,
    FeedUpdateStatusDto, FeedUpdatesResponse, InstallPackagesRequest, InstallPackagesResponse,
    InstalledCustomPkgDto, InstalledPackagesResponse, PackageFeedsResponse, PackageListEntryDto,
    PackageListResponse, PackageListStateDto, PackageSyncCheckResponse, SavePackageListRequest,
    SaveRawTextRequest, SyncFeedsRequest,
};
use owbm_protocol::rest::{ApiError, SimpleOkResponse, TaskSummary};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::routes::{bad_request, conflict, ApiResult};
use crate::state::{ensure_writable, spawn_feed_sync_task, AppState};

fn current_packagelist_path(root: &Path) -> anyhow::Result<(String, PathBuf, String)> {
    let owbm = get_current_target_at(root)?;
    let owrt = get_current_owrt_target_at(root)?;
    let path = if let Some(t) = owrt {
        archive_packagelist(&root.join(TARGETS_DIR), &owbm, &t)
    } else {
        root.join(TARGETS_DIR).join(&owbm).join("packagelist.txt")
    };
    let text = if path.is_file() {
        fs::read_to_string(&path).unwrap_or_default()
    } else {
        String::new()
    };
    Ok((owbm, path, text))
}

fn list_state_to_dto(s: PackageListState) -> PackageListStateDto {
    match s {
        PackageListState::Enabled => PackageListStateDto::Enabled,
        PackageListState::Commented => PackageListStateDto::Commented,
        PackageListState::Absent => PackageListStateDto::Absent,
    }
}

fn feed_status_to_dto(f: FeedStatusInfo) -> FeedStatusDto {
    FeedStatusDto {
        name: f.name,
        in_feeds_config: f.in_feeds_config,
        feed_type: f.feed_type,
        url: f.url,
        config_revision: f.config_revision,
        dir_exists: f.dir_exists,
        is_git: f.is_git,
        local_branch: f.local_branch,
        local_commit: f.local_commit,
        local_short: f.local_short,
        local_date: f.local_date,
        local_subject: f.local_subject,
        remote_url: f.remote_url,
        remote_mismatch: f.remote_mismatch,
        dirty_count: f.dirty_count,
        installed_in_custom: f.installed_in_custom,
        custom_outdated: f.custom_outdated,
        list_state: list_state_to_dto(f.list_state),
    }
}

fn installed_to_dto(p: InstalledCustomPkg) -> InstalledCustomPkgDto {
    InstalledCustomPkgDto {
        name: p.name,
        path: p.path.display().to_string(),
        file_count: p.file_count,
        mtime_secs: p.mtime_secs,
        source_in_packages: p.source_in_packages,
        outdated: p.outdated,
        list_state: list_state_to_dto(p.list_state),
    }
}

fn build_feeds_response(root: &Path) -> anyhow::Result<PackageFeedsResponse> {
    let (owbm, _, pkg_text) = current_packagelist_path(root)?;
    let cfg_path = feed_config_path_at(root)
        .unwrap_or_else(|| root.join(PACKAGES_DIR).join("feeds.config"));
    let raw_config = if cfg_path.is_file() {
        fs::read_to_string(&cfg_path).unwrap_or_default()
    } else {
        String::new()
    };
    let feeds = scan_package_feeds(root, &owbm, &pkg_text)
        .into_iter()
        .map(feed_status_to_dto)
        .collect();
    Ok(PackageFeedsResponse {
        config_path: cfg_path.display().to_string(),
        raw_config,
        feeds,
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/packages/feeds",
    tag = "packages",
    responses((status = 200, description = "Custom package feeds and scan status", body = PackageFeedsResponse))
)]
pub async fn get_package_feeds(
    State(state): State<Arc<AppState>>,
) -> ApiResult<PackageFeedsResponse> {
    let root = state.workspace_root.clone();
    let resp = tokio::task::spawn_blocking(move || build_feeds_response(&root))
        .await
        .map_err(bad_request)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/packages/feeds",
    tag = "packages",
    request_body = AddPackageFeedRequest,
    responses((status = 200, description = "Appended package feed", body = PackageFeedsResponse))
)]
pub async fn post_package_feed(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AddPackageFeedRequest>,
) -> ApiResult<PackageFeedsResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<PackageFeedsResponse> {
        let feed_type = if req.feed_type.trim().is_empty() {
            "src-git"
        } else {
            req.feed_type.trim()
        };
        append_feed_entry_at(&root, feed_type, &req.name, &req.url, req.revision.as_deref())?;
        build_feeds_response(&root)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: "package_feed_added".into(),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    put,
    path = "/api/v1/packages/feeds/raw",
    tag = "packages",
    request_body = SaveRawTextRequest,
    responses((status = 200, description = "Saved raw feeds.config", body = PackageFeedsResponse))
)]
pub async fn put_package_feeds_raw(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SaveRawTextRequest>,
) -> ApiResult<PackageFeedsResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<PackageFeedsResponse> {
        let path = ensure_feed_config_file_at(&root)?;
        fs::write(&path, &req.content)?;
        build_feeds_response(&root)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: "package_feeds_raw_saved".into(),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    delete,
    path = "/api/v1/packages/feeds/{name}",
    tag = "packages",
    params(("name" = String, Path, description = "Feed name in feeds.config")),
    responses(
        (status = 200, description = "Removed feed entry from feeds.config", body = PackageFeedsResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn delete_package_feed(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> ApiResult<PackageFeedsResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let name_bg = name.clone();
    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<PackageFeedsResponse> {
        remove_feed_entry_at(&root, &name_bg)?;
        build_feeds_response(&root)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("package_feed_removed:{name}"),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/packages/feeds/check-updates",
    tag = "packages",
    request_body = CheckFeedUpdatesRequest,
    responses((status = 200, description = "Non-destructive git ls-remote update check", body = FeedUpdatesResponse))
)]
pub async fn post_check_feed_updates(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CheckFeedUpdatesRequest>,
) -> ApiResult<FeedUpdatesResponse> {
    let root = state.workspace_root.clone();
    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<FeedUpdatesResponse> {
        let (owbm, _, pkg_text) = current_packagelist_path(&root)?;
        let feeds = scan_package_feeds(&root, &owbm, &pkg_text);
        let selected: Vec<FeedStatusInfo> = if req.names.is_empty() {
            feeds
        } else {
            feeds
                .into_iter()
                .filter(|f| req.names.iter().any(|n| n == &f.name))
                .collect()
        };

        let mut handles = Vec::new();
        for info in selected {
            let root_for_thread = root.clone();
            handles.push(std::thread::spawn(move || {
                let name = info.name.clone();
                let chk = check_feed_update_at(&root_for_thread, &info);
                match chk {
                    FeedUpdateCheck::Unchecked | FeedUpdateCheck::Checking => FeedUpdateResultDto {
                        name,
                        status: FeedUpdateStatusDto::Unchecked,
                        local_short: None,
                        remote_short: None,
                        remote_commit: None,
                        target_ref: None,
                        error: None,
                    },
                    FeedUpdateCheck::NotDownloaded => FeedUpdateResultDto {
                        name,
                        status: FeedUpdateStatusDto::NotDownloaded,
                        local_short: None,
                        remote_short: None,
                        remote_commit: None,
                        target_ref: None,
                        error: None,
                    },
                    FeedUpdateCheck::UpToDate { commit_short } => FeedUpdateResultDto {
                        name,
                        status: FeedUpdateStatusDto::UpToDate,
                        local_short: Some(commit_short.clone()),
                        remote_short: Some(commit_short),
                        remote_commit: None,
                        target_ref: None,
                        error: None,
                    },
                    FeedUpdateCheck::UpdateAvailable {
                        local_short,
                        remote_short,
                        remote_commit,
                        target_ref,
                    } => FeedUpdateResultDto {
                        name,
                        status: FeedUpdateStatusDto::UpdateAvailable,
                        local_short: Some(local_short),
                        remote_short: Some(remote_short),
                        remote_commit: Some(remote_commit),
                        target_ref: Some(target_ref),
                        error: None,
                    },
                    FeedUpdateCheck::Error(e) => FeedUpdateResultDto {
                        name,
                        status: FeedUpdateStatusDto::Error,
                        local_short: None,
                        remote_short: None,
                        remote_commit: None,
                        target_ref: None,
                        error: Some(e),
                    },
                }
            }));
        }

        let mut results = Vec::with_capacity(handles.len());
        for h in handles {
            if let Ok(r) = h.join() {
                results.push(r);
            }
        }
        Ok(FeedUpdatesResponse { results })
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/packages/feeds/sync",
    tag = "packages",
    request_body = SyncFeedsRequest,
    responses(
        (status = 200, description = "Started feed sync task", body = TaskSummary),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn post_sync_feeds(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SyncFeedsRequest>,
) -> ApiResult<TaskSummary> {
    let summary = spawn_feed_sync_task(state, req.names).map_err(conflict)?;
    Ok(Json(summary))
}

fn build_packagelist_response(path: &Path, text: String) -> PackageListResponse {
    let entries = parse_packagelist_entries(&text)
        .into_iter()
        .map(|e| PackageListEntryDto {
            line_idx: e.line_idx,
            name: e.name,
            enabled: e.enabled,
        })
        .collect();
    PackageListResponse {
        file_path: path.display().to_string(),
        raw_text: text,
        entries,
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/packages/list",
    tag = "packages",
    responses((status = 200, description = "Current platform packagelist.txt", body = PackageListResponse))
)]
pub async fn get_package_list(
    State(state): State<Arc<AppState>>,
) -> ApiResult<PackageListResponse> {
    let (_, path, text) =
        current_packagelist_path(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(build_packagelist_response(&path, text)))
}

#[utoipa::path(
    put,
    path = "/api/v1/packages/list",
    tag = "packages",
    request_body = SavePackageListRequest,
    responses((status = 200, description = "Updated platform packagelist.txt", body = PackageListResponse))
)]
pub async fn put_package_list(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SavePackageListRequest>,
) -> ApiResult<PackageListResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let (_, path, current_text) =
        current_packagelist_path(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;

    let mut next_text = req.raw_text.unwrap_or(current_text);
    if let Some(line_idx) = req.toggle_line {
        next_text = toggle_packagelist_line(&next_text, line_idx);
    }
    if let Some(line_idx) = req.remove_line {
        next_text = remove_packagelist_line(&next_text, line_idx);
    }
    if let Some(item) = req.set_package {
        next_text = set_package_in_packagelist(&next_text, &item.package, item.enable);
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| bad_request(format!("创建目录失败: {e}")))?;
    }
    fs::write(&path, &next_text).map_err(|e| bad_request(format!("写入 packagelist.txt 失败: {e}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: "packagelist_updated".into(),
    });
    Ok(Json(build_packagelist_response(&path, next_text)))
}

#[utoipa::path(
    get,
    path = "/api/v1/packages/sync-check",
    tag = "packages",
    responses((status = 200, description = "Packages missing from packages/ and srcs/", body = PackageSyncCheckResponse))
)]
pub async fn get_package_sync_check(
    State(state): State<Arc<AppState>>,
) -> ApiResult<PackageSyncCheckResponse> {
    let root = state.workspace_root.clone();
    let missing = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<String>> {
        let (owbm, path, _) = current_packagelist_path(&root)?;
        sync_check_for_target(&root, Some(&owbm), &path)
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(PackageSyncCheckResponse { missing }))
}

#[utoipa::path(
    get,
    path = "/api/v1/packages/installed",
    tag = "packages",
    responses((status = 200, description = "Custom packages installed in srcs/<target>/package/custom", body = InstalledPackagesResponse))
)]
pub async fn get_installed_packages(
    State(state): State<Arc<AppState>>,
) -> ApiResult<InstalledPackagesResponse> {
    let root = state.workspace_root.clone();
    let items = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<InstalledCustomPkgDto>> {
        let (owbm, _, pkg_text) = current_packagelist_path(&root)?;
        Ok(list_installed_custom_packages(&root, &owbm, &pkg_text)
            .into_iter()
            .map(installed_to_dto)
            .collect())
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(InstalledPackagesResponse { items }))
}

#[utoipa::path(
    post,
    path = "/api/v1/packages/install",
    tag = "packages",
    request_body = InstallPackagesRequest,
    responses(
        (status = 200, description = "Installed custom packages into srcs/<target>/package/custom", body = InstallPackagesResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn post_install_packages(
    State(state): State<Arc<AppState>>,
    Json(req): Json<InstallPackagesRequest>,
) -> ApiResult<InstallPackagesResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let root = state.workspace_root.clone();
    let resp = tokio::task::spawn_blocking(move || -> anyhow::Result<InstallPackagesResponse> {
        let (owbm, pkg_path, _) = current_packagelist_path(&root)?;
        let targets = if req.packages.is_empty() {
            read_packagelist(&pkg_path)?
        } else {
            req.packages
        };
        let mut installed = Vec::new();
        let mut errors = Vec::new();
        for pkg in targets {
            match install_package_to_custom(&root, &owbm, &pkg) {
                Ok(msg) => installed.push(msg),
                Err(e) => errors.push(format!("{pkg}: {e:#}")),
            }
        }
        Ok(InstallPackagesResponse { installed, errors })
    })
    .await
    .map_err(bad_request)?
    .map_err(|e| bad_request(format!("{e:#}")))?;

    state.emit(ServerEvent::WorkspaceChanged {
        reason: "packages_installed".into(),
    });
    Ok(Json(resp))
}

#[utoipa::path(
    delete,
    path = "/api/v1/packages/installed/{name}",
    tag = "packages",
    params(("name" = String, Path, description = "Installed custom package directory name")),
    responses(
        (status = 200, description = "Removed custom package from source tree", body = SimpleOkResponse),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn delete_installed_package(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    remove_custom_package(&state.workspace_root, &owbm, &name)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("package_removed:{name}"),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已从源码 package/custom/ 移除 {}", name),
    }))
}
