pub mod auth;
pub mod background;
pub mod kconfig_session;
pub mod routes;
pub mod state;
pub mod ws_events;
pub mod ws_pty;

use axum::{
    extract::DefaultBodyLimit,
    middleware,
    routing::{delete, get, post, put},
    Router,
};
use owbm_protocol::events::{PtyControlMessage, ServerEvent};
use owbm_protocol::kconfig_dto::*;
use owbm_protocol::packages_dto::*;
use owbm_protocol::pipelines_dto::*;
use owbm_protocol::rest::*;
use std::sync::Arc;
use utoipa::OpenApi;

use crate::auth::auth_and_csrf_middleware;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "owbmd API",
        version = "1.1.0",
        description = "OpenWrt Build Manager Daemon REST + WebSocket API"
    ),
    paths(
        routes::system::get_health,
        routes::system::get_daemon_config,
        routes::system::patch_daemon_config,
        routes::system::post_daemon_shutdown,
        routes::system::get_host_metrics,
        routes::workspace::get_status,
        routes::workspace::post_refresh,
        routes::workspace::get_source_targets,
        routes::workspace::create_source_target,
        routes::workspace::delete_source_target,
        routes::workspace::select_source_target,
        routes::workspace::export_source_targets,
        routes::workspace::download_export_archive,
        routes::workspace::preview_import_source_targets,
        routes::workspace::upload_preview_import_source_targets,
        routes::workspace::import_source_targets,
        routes::workspace::get_platforms,
        routes::workspace::post_platform_use,
        routes::workspace::post_platform_save,
        routes::workspace::post_platform_load,
        routes::workspace::post_preview_dotconfig,
        routes::workspace::post_import_dotconfig,
        routes::workspace::get_export_dotconfig,
        routes::workspace::get_artifacts,
        routes::workspace::download_artifact,
        routes::tasks::get_build_stages,
        routes::tasks::post_build_stage,
        routes::tasks::get_tasks,
        routes::tasks::get_task_by_id,
        routes::tasks::post_task_cancel,
        routes::tasks::get_task_logs,
        routes::tasks::post_log_ack,
        routes::tasks::get_cli_log_content,
        routes::tasks::delete_cli_log,
        routes::kconfig::post_kconfig_open,
        routes::kconfig::get_kconfig_menu,
        routes::kconfig::get_kconfig_search,
        routes::kconfig::get_kconfig_symbol,
        routes::kconfig::post_kconfig_toggle,
        routes::kconfig::post_kconfig_set_value,
        routes::kconfig::post_kconfig_sync_olddefconfig,
        routes::kconfig::post_kconfig_save_archive,
        routes::kconfig::post_kconfig_discard,
        routes::pipelines::get_scripts,
        routes::pipelines::get_script_content,
        routes::pipelines::put_script,
        routes::pipelines::delete_script,
        routes::pipelines::post_script_run,
        routes::pipelines::get_pipelines,
        routes::pipelines::put_pipelines,
        routes::pipelines::get_pipeline_templates,
        routes::pipelines::post_pipeline_run,
        routes::packages::get_package_feeds,
        routes::packages::post_package_feed,
        routes::packages::put_package_feeds_raw,
        routes::packages::delete_package_feed,
        routes::packages::post_check_feed_updates,
        routes::packages::post_sync_feeds,
        routes::packages::get_package_list,
        routes::packages::put_package_list,
        routes::packages::get_package_sync_check,
        routes::packages::get_installed_packages,
        routes::packages::post_install_packages,
        routes::packages::delete_installed_package,
        routes::pty::create_pty,
        routes::pty::delete_pty,
    ),
    components(schemas(
        ApiError,
        ShutdownMode,
        SwitchDecisionDto,
        BuildStageKind,
        LogStreamDto,
        LogLevelDto,
        ExternalLockInfo,
        TaskSummary,
        HealthResponse,
        DaemonConfigDto,
        UpdateDaemonConfigRequest,
        ShutdownRequest,
        ShutdownResponse,
        HostMetricsDto,
        GitSummaryDto,
        StatusResponse,
        SourceConfigDto,
        SourceTargetDto,
        SourceTargetsResponse,
        CreateSourceTargetRequest,
        ExportImportRequest,
        FeedsConflictModeDto,
        TargetConflictModeDto,
        ImportTargetPreviewDto,
        ImportPreviewResponse,
        ImportTargetsRequest,
        ExportManifestDto,
        DotConfigPreviewRequest,
        DotConfigPreviewResponse,
        ImportDotConfigRequest,
        ImportDotConfigResponse,
        SimpleOkResponse,
        PlatformDto,
        PlatformsResponse,
        PlatformUseRequest,
        PlatformUseResponse,
        PlatformLoadRequest,
        BuildStagesResponse,
        RunStageRequest,
        CliBuildLogDto,
        TasksResponse,
        LogEntryDto,
        TaskLogsResponse,
        AckLogResponse,
        ArtifactDto,
        ArtifactsResponse,
        CreatePtyRequest,
        CreatePtyResponse,
        OpenKconfigSessionRequest,
        KconfigBreadcrumbDto,
        KconfigMenuNodeDto,
        KconfigItemDto,
        KconfigSessionInfoDto,
        KconfigMenuContentDto,
        KconfigSearchResponse,
        KconfigSymbolRefDto,
        KconfigSymbolDetailDto,
        KconfigToggleRequest,
        KconfigSetValueRequest,
        KconfigChangedEntryDto,
        KconfigChangeResponse,
        KconfigSyncResponse,
        CustomScriptDto,
        ScriptsResponse,
        ScriptContentDto,
        SaveScriptRequest,
        RunScriptRequest,
        PipelineTriggerDto,
        StepWorkdirDto,
        PipelineStepKindDto,
        PipelineStepDto,
        PipelineDto,
        PipelineStoreDto,
        PipelineTemplatesResponse,
        PackageListStateDto,
        FeedStatusDto,
        PackageFeedsResponse,
        AddPackageFeedRequest,
        SaveRawTextRequest,
        CheckFeedUpdatesRequest,
        FeedUpdateStatusDto,
        FeedUpdateResultDto,
        FeedUpdatesResponse,
        SyncFeedsRequest,
        PackageListEntryDto,
        PackageListResponse,
        SetPackageListItemRequest,
        SavePackageListRequest,
        PackageSyncCheckResponse,
        InstalledCustomPkgDto,
        InstalledPackagesResponse,
        InstallPackagesRequest,
        InstallPackagesResponse,
        ServerEvent,
        PtyControlMessage,
    ))
)]
pub struct ApiDoc;

pub fn build_router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/health", get(routes::system::get_health))
        .route(
            "/daemon/config",
            get(routes::system::get_daemon_config).patch(routes::system::patch_daemon_config),
        )
        .route("/daemon/shutdown", post(routes::system::post_daemon_shutdown))
        .route("/host/metrics", get(routes::system::get_host_metrics))
        .route("/status", get(routes::workspace::get_status))
        .route("/refresh", post(routes::workspace::post_refresh))
        .route(
            "/source-targets",
            get(routes::workspace::get_source_targets).post(routes::workspace::create_source_target),
        )
        .route(
            "/source-targets/{name}",
            delete(routes::workspace::delete_source_target),
        )
        .route(
            "/source-targets/{name}/select",
            post(routes::workspace::select_source_target),
        )
        .route(
            "/source-targets/export",
            post(routes::workspace::export_source_targets),
        )
        .route(
            "/source-targets/export/archive",
            get(routes::workspace::download_export_archive),
        )
        .route(
            "/source-targets/import/preview",
            post(routes::workspace::preview_import_source_targets),
        )
        .route(
            "/source-targets/import/upload-preview",
            post(routes::workspace::upload_preview_import_source_targets)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/source-targets/import",
            post(routes::workspace::import_source_targets),
        )
        .route("/platforms", get(routes::workspace::get_platforms))
        .route("/platforms/use", post(routes::workspace::post_platform_use))
        .route("/platforms/save", post(routes::workspace::post_platform_save))
        .route("/platforms/load", post(routes::workspace::post_platform_load))
        .route(
            "/platforms/config/preview",
            post(routes::workspace::post_preview_dotconfig),
        )
        .route(
            "/platforms/config/import",
            post(routes::workspace::post_import_dotconfig),
        )
        .route(
            "/platforms/config/export",
            get(routes::workspace::get_export_dotconfig),
        )
        .route("/artifacts", get(routes::workspace::get_artifacts))
        .route(
            "/artifacts/{id}/download",
            get(routes::workspace::download_artifact),
        )
        .route("/build/stages", get(routes::tasks::get_build_stages))
        .route("/build/stage", post(routes::tasks::post_build_stage))
        .route("/tasks", get(routes::tasks::get_tasks))
        .route("/tasks/{id}", get(routes::tasks::get_task_by_id))
        .route("/tasks/{id}/cancel", post(routes::tasks::post_task_cancel))
        .route("/tasks/{id}/logs", get(routes::tasks::get_task_logs))
        .route("/logs/{run_id}/ack", post(routes::tasks::post_log_ack))
        .route(
            "/cli-logs/{run_id}",
            get(routes::tasks::get_cli_log_content).delete(routes::tasks::delete_cli_log),
        )
        // Kconfig Session Engine
        .route(
            "/kconfig/session/open",
            post(routes::kconfig::post_kconfig_open),
        )
        .route(
            "/kconfig/menus/{menu_id}",
            get(routes::kconfig::get_kconfig_menu),
        )
        .route("/kconfig/search", get(routes::kconfig::get_kconfig_search))
        .route(
            "/kconfig/symbols/{name}",
            get(routes::kconfig::get_kconfig_symbol),
        )
        .route("/kconfig/toggle", post(routes::kconfig::post_kconfig_toggle))
        .route(
            "/kconfig/set-value",
            post(routes::kconfig::post_kconfig_set_value),
        )
        .route(
            "/kconfig/sync-olddefconfig",
            post(routes::kconfig::post_kconfig_sync_olddefconfig),
        )
        .route(
            "/kconfig/save-archive",
            post(routes::kconfig::post_kconfig_save_archive),
        )
        .route(
            "/kconfig/discard",
            post(routes::kconfig::post_kconfig_discard),
        )
        // Scripts & Pipelines
        .route("/scripts", get(routes::pipelines::get_scripts))
        .route(
            "/scripts/{name}",
            get(routes::pipelines::get_script_content)
                .put(routes::pipelines::put_script)
                .delete(routes::pipelines::delete_script),
        )
        .route(
            "/scripts/{name}/run",
            post(routes::pipelines::post_script_run),
        )
        .route(
            "/pipelines",
            get(routes::pipelines::get_pipelines).put(routes::pipelines::put_pipelines),
        )
        .route(
            "/pipelines/templates",
            get(routes::pipelines::get_pipeline_templates),
        )
        .route(
            "/pipelines/{id}/run",
            post(routes::pipelines::post_pipeline_run),
        )
        // Packages Center
        .route(
            "/packages/feeds",
            get(routes::packages::get_package_feeds).post(routes::packages::post_package_feed),
        )
        .route(
            "/packages/feeds/raw",
            put(routes::packages::put_package_feeds_raw),
        )
        .route(
            "/packages/feeds/{name}",
            delete(routes::packages::delete_package_feed),
        )
        .route(
            "/packages/feeds/check-updates",
            post(routes::packages::post_check_feed_updates),
        )
        .route(
            "/packages/feeds/sync",
            post(routes::packages::post_sync_feeds),
        )
        .route(
            "/packages/list",
            get(routes::packages::get_package_list).put(routes::packages::put_package_list),
        )
        .route(
            "/packages/sync-check",
            get(routes::packages::get_package_sync_check),
        )
        .route(
            "/packages/installed",
            get(routes::packages::get_installed_packages),
        )
        .route(
            "/packages/install",
            post(routes::packages::post_install_packages),
        )
        .route(
            "/packages/installed/{name}",
            delete(routes::packages::delete_installed_package),
        )
        // Interactive PTY & Events WS
        .route("/pty", post(routes::pty::create_pty))
        .route("/pty/{id}", delete(routes::pty::delete_pty))
        .route("/ws/events", get(ws_events::ws_events_handler))
        .route("/ws/pty/{id}", get(ws_pty::ws_pty_handler));

    Router::new()
        .nest("/api/v1", api)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_and_csrf_middleware,
        ))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request, StatusCode};
    use owbm_core::spool::{LogStream, SpoolRunMeta};
    use std::fs;
    use tower::ServiceExt;

    const TEST_TOKEN: &str = "super-secret-test-token-1234567890";

    fn test_state(tag: &str) -> (std::path::PathBuf, Arc<AppState>) {
        let dir = std::env::temp_dir().join(format!("owbmd-test-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("srcs/demo/target/linux/test")).unwrap();
        fs::write(
            dir.join("srcs/demo/target/linux/test/Makefile"),
            "BOARD:=test\nSUBTARGETS:=alpha beta\n",
        )
        .unwrap();
        fs::write(
            dir.join("srcs/demo/Config.in"),
            r#"
mainmenu "OpenWrt Test Config"

menu "Network"
config PACKAGE_FOO
    bool "Foo networking daemon"
    default n
    select PACKAGE_BAR
    help
      Enables foo daemon.

config PACKAGE_BAR
    bool "Bar shared library"
    default n
    help
      Required by Foo.

config NET_PORT
    int "Listen port"
    range 1 65535
    default 8080
endmenu
"#,
        )
        .unwrap();
        fs::write(
            dir.join("srcs/demo/.config"),
            "CONFIG_TARGET_test_alpha=y\n# CONFIG_PACKAGE_FOO is not set\n# CONFIG_PACKAGE_BAR is not set\nCONFIG_NET_PORT=8080\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("targets/demo/test_alpha")).unwrap();
        fs::write(
            dir.join("targets/demo/test_alpha/.config"),
            "CONFIG_TARGET_test_alpha=y\n# CONFIG_PACKAGE_FOO is not set\n# CONFIG_PACKAGE_BAR is not set\nCONFIG_NET_PORT=8080\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("packages/my-demo-pkg")).unwrap();
        fs::write(
            dir.join("packages/my-demo-pkg/Makefile"),
            "include $(TOPDIR)/rules.mk\n",
        )
        .unwrap();
        fs::write(
            dir.join(".config"),
            "CONFIG_TARGET=demo\nCONFIG_OWRT_TARGET=test/alpha\n",
        )
        .unwrap();
        let tok_path = dir.join("test.token");
        let st = AppState::new(
            dir.clone(),
            true,
            300,
            TEST_TOKEN.into(),
            tok_path,
            vec!["127.0.0.1".into(), "localhost".into()],
        );
        (dir, st)
    }

    fn auth_req(method: &str, uri: &str, body: Option<String>) -> Request<Body> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:27410")
            .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"));
        if body.is_some() {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        b.body(body.map(Body::from).unwrap_or_else(Body::empty))
            .unwrap()
    }

    #[tokio::test]
    async fn health_auth_csrf_and_status_work() {
        let (dir, st) = test_state("auth");
        let app = build_router(st.clone());

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .header(header::HOST, "127.0.0.1:27410")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .header(header::HOST, "127.0.0.1:27410")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header(header::HOST, "127.0.0.1:27410")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/status", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Spool replay & ACK-to-delete
        {
            let spool = st.spool.lock().unwrap();
            let mut w = spool
                .create_run(SpoolRunMeta {
                    run_id: "run-ack-1".into(),
                    task_kind: "compile".into(),
                    title: "Compile".into(),
                    status: "running".into(),
                    started_epoch: 100,
                    ended_epoch: 0,
                    duration_ms: 0,
                    exit_code: None,
                    success: false,
                    interrupted: false,
                    final_seq: 0,
                    total_bytes: 0,
                    truncated: false,
                    owbm_target: "demo".into(),
                    owrt_target: "test/alpha".into(),
                    build_meta: None,
                })
                .unwrap();
            w.append(LogStream::Stdout, "hello world".into());
            w.finish("succeeded", Some(0), true, false, 50).unwrap();
        }
        let resp = app
            .clone()
            .oneshot(auth_req("POST", "/api/v1/logs/run-ack-1/ack", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(st.spool.lock().unwrap().get_meta("run-ack-1").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn kconfig_session_toggle_and_inspector_work() {
        let (dir, st) = test_state("kconfig");
        let app = build_router(st.clone());

        // 1. Open Kconfig session
        let resp = app
            .clone()
            .oneshot(auth_req(
                "POST",
                "/api/v1/kconfig/session/open",
                Some(r#"{"force_reload":true}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let info: KconfigSessionInfoDto = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(info.root_menus.len(), 1);
        assert_eq!(info.root_menus[0].title, "Network");
        let net_id = info.root_menus[0].menu_id.clone();

        // 2. Fetch menu content
        let resp = app
            .clone()
            .oneshot(auth_req("GET", &format!("/api/v1/kconfig/menus/{net_id}"), None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let content: KconfigMenuContentDto = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(content.items.len(), 3);

        // 3. Toggle PACKAGE_FOO -> auto-selects PACKAGE_BAR
        let resp = app
            .clone()
            .oneshot(auth_req(
                "POST",
                "/api/v1/kconfig/toggle",
                Some(r#"{"symbol":"PACKAGE_FOO"}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let ch: KconfigChangeResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(ch.new_value, "y");
        assert!(ch.auto_enabled.contains(&"PACKAGE_BAR".to_string()));
        assert!(ch.dirty);

        // 4. Inspect PACKAGE_BAR -> shows locked by active selector PACKAGE_FOO
        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/kconfig/symbols/PACKAGE_BAR", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let detail: KconfigSymbolDetailDto = serde_json::from_slice(&bytes).unwrap();
        assert!(detail.item.locked);
        assert_eq!(detail.item.badge, "-*-");
        assert_eq!(detail.active_selectors.len(), 1);
        assert_eq!(detail.active_selectors[0].symbol, "PACKAGE_FOO");

        // 5. Search & set scalar value
        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/kconfig/search?q=port", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let search: KconfigSearchResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(search.total_matches, 1);
        assert_eq!(search.items[0].symbol, "NET_PORT");

        let resp = app
            .clone()
            .oneshot(auth_req(
                "POST",
                "/api/v1/kconfig/set-value",
                Some(r#"{"symbol":"NET_PORT","value":"9090"}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // 6. Save archive -> clears dirty
        let resp = app
            .clone()
            .oneshot(auth_req("POST", "/api/v1/kconfig/save-archive", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn scripts_pipelines_and_packages_work() {
        let (dir, st) = test_state("pipepkg");
        let app = build_router(st.clone());

        // Scripts CRUD
        let resp = app
            .clone()
            .oneshot(auth_req(
                "PUT",
                "/api/v1/scripts/hello.sh",
                Some(r##"{"content":"#!/bin/sh\necho hi-owbmd\n"}"##.into()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/scripts", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let scripts: ScriptsResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(scripts.scripts.len(), 1);

        // Pipelines save & templates
        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/pipelines/templates", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let store = PipelineStoreDto {
            schema: 1,
            pipelines: vec![PipelineDto {
                id: "pl-1".into(),
                name: "Demo Shell".into(),
                description: "test".into(),
                enabled: true,
                targets: vec![],
                trigger: PipelineTriggerDto::Manual,
                steps: vec![PipelineStepDto {
                    name: "Echo".into(),
                    enabled: true,
                    kind: PipelineStepKindDto::Shell {
                        command: "echo ok-from-pipeline".into(),
                        workdir: StepWorkdirDto::ProjectRoot,
                    },
                    continue_on_error: false,
                }],
            }],
        };
        let resp = app
            .clone()
            .oneshot(auth_req(
                "PUT",
                "/api/v1/pipelines",
                Some(serde_json::to_string(&store).unwrap()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Run pipeline & verify task starts
        let resp = app
            .clone()
            .oneshot(auth_req("POST", "/api/v1/pipelines/pl-1/run", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        // Wait briefly for the echo pipeline task to finish so workspace lock releases
        for _ in 0..40 {
            if st.active_task_summary().is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(st.active_task_summary().is_none());

        // Packages: packagelist toggle + install + list + remove
        let resp = app
            .clone()
            .oneshot(auth_req(
                "PUT",
                "/api/v1/packages/list",
                Some(r#"{"raw_text":"my-demo-pkg\n"}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/packages/sync-check", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let chk: PackageSyncCheckResponse = serde_json::from_slice(&bytes).unwrap();
        assert!(chk.missing.is_empty());

        let resp = app
            .clone()
            .oneshot(auth_req(
                "POST",
                "/api/v1/packages/install",
                Some(r#"{"packages":[]}"#.into()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let inst: InstallPackagesResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(inst.installed.len(), 1);
        assert!(inst.errors.is_empty());

        let resp = app
            .clone()
            .oneshot(auth_req("GET", "/api/v1/packages/installed", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let installed: InstalledPackagesResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(installed.items.len(), 1);
        assert_eq!(installed.items[0].name, "my-demo-pkg");

        let resp = app
            .clone()
            .oneshot(auth_req("DELETE", "/api/v1/packages/installed/my-demo-pkg", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = fs::remove_dir_all(&dir);
    }
}
