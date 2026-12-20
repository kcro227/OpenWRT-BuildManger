use axum::{
    extract::{Path as AxumPath, State},
    Json,
};
use owbm_core::config::get_current_target_at;
use owbm_core::pipeline::{
    custom_scripts_dir, list_custom_scripts, load_pipelines, save_custom_script, save_pipelines,
    starter_templates, validate_script_filename, Pipeline, PipelineStep, PipelineStore,
    PipelineTrigger, StepKind, StepWorkdir,
};
use owbm_protocol::events::ServerEvent;
use owbm_protocol::pipelines_dto::{
    CustomScriptDto, PipelineDto, PipelineStepDto, PipelineStepKindDto, PipelineStoreDto,
    PipelineTemplatesResponse, PipelineTriggerDto, RunScriptRequest, SaveScriptRequest,
    ScriptContentDto, ScriptsResponse, StepWorkdirDto,
};
use owbm_protocol::rest::{ApiError, SimpleOkResponse, TaskSummary};
use std::fs;
use std::sync::Arc;

use crate::routes::{bad_request, conflict, not_found, ApiResult};
use crate::state::{ensure_writable, spawn_pipeline_task, AppState};

#[utoipa::path(
    get,
    path = "/api/v1/scripts",
    tag = "pipelines",
    responses((status = 200, description = "Custom scripts under current target", body = ScriptsResponse))
)]
pub async fn get_scripts(State(state): State<Arc<AppState>>) -> ApiResult<ScriptsResponse> {
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let dir = custom_scripts_dir(&state.workspace_root, &owbm);
    let scripts = list_custom_scripts(&state.workspace_root, &owbm)
        .into_iter()
        .map(|s| CustomScriptDto {
            file_name: s.file_name,
            short_name: s.short_name,
            interpreter: s.interpreter,
            description: s.description,
        })
        .collect();
    Ok(Json(ScriptsResponse {
        owbm_target: owbm,
        scripts_dir: dir.display().to_string(),
        scripts,
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/scripts/{name}",
    tag = "pipelines",
    params(("name" = String, Path, description = "Script filename")),
    responses(
        (status = 200, description = "Script content", body = ScriptContentDto),
        (status = 404, description = "Script not found", body = ApiError)
    )
)]
pub async fn get_script_content(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> ApiResult<ScriptContentDto> {
    let safe = validate_script_filename(&name).map_err(|e| bad_request(format!("{e:#}")))?;
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let path = custom_scripts_dir(&state.workspace_root, &owbm).join(&safe);
    if !path.is_file() {
        return Err(not_found(format!("脚本 '{}' 不存在", safe)));
    }
    let content = fs::read_to_string(&path).map_err(|e| bad_request(format!("读取失败: {e}")))?;
    let info = list_custom_scripts(&state.workspace_root, &owbm)
        .into_iter()
        .find(|s| s.file_name == safe);
    Ok(Json(ScriptContentDto {
        file_name: safe.clone(),
        short_name: info.as_ref().map(|i| i.short_name.clone()).unwrap_or(safe),
        interpreter: info
            .as_ref()
            .map(|i| i.interpreter.clone())
            .unwrap_or_else(|| "bash".into()),
        description: info
            .as_ref()
            .map(|i| i.description.clone())
            .unwrap_or_default(),
        content,
    }))
}

#[utoipa::path(
    put,
    path = "/api/v1/scripts/{name}",
    tag = "pipelines",
    params(("name" = String, Path, description = "Script filename")),
    request_body = SaveScriptRequest,
    responses((status = 200, description = "Saved script", body = CustomScriptDto))
)]
pub async fn put_script(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<SaveScriptRequest>,
) -> ApiResult<CustomScriptDto> {
    ensure_writable(&state).map_err(conflict)?;
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let safe = validate_script_filename(&name).map_err(|e| bad_request(format!("{e:#}")))?;
    save_custom_script(&state.workspace_root, &owbm, &safe, &req.content)
        .map_err(|e| bad_request(format!("{e:#}")))?;

    let info = list_custom_scripts(&state.workspace_root, &owbm)
        .into_iter()
        .find(|s| s.file_name == safe);
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("script_saved:{safe}"),
    });
    Ok(Json(CustomScriptDto {
        file_name: safe.clone(),
        short_name: info.as_ref().map(|i| i.short_name.clone()).unwrap_or(safe),
        interpreter: info
            .as_ref()
            .map(|i| i.interpreter.clone())
            .unwrap_or_else(|| "bash".into()),
        description: info
            .as_ref()
            .map(|i| i.description.clone())
            .unwrap_or_default(),
    }))
}

#[utoipa::path(
    delete,
    path = "/api/v1/scripts/{name}",
    tag = "pipelines",
    params(("name" = String, Path, description = "Script filename")),
    responses((status = 200, description = "Deleted script", body = SimpleOkResponse))
)]
pub async fn delete_script(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> ApiResult<SimpleOkResponse> {
    ensure_writable(&state).map_err(conflict)?;
    let safe = validate_script_filename(&name).map_err(|e| bad_request(format!("{e:#}")))?;
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let path = custom_scripts_dir(&state.workspace_root, &owbm).join(&safe);
    if !path.is_file() {
        return Err(not_found(format!("脚本 '{}' 不存在", safe)));
    }
    fs::remove_file(&path).map_err(|e| bad_request(format!("删除脚本失败: {e}")))?;
    state.emit(ServerEvent::WorkspaceChanged {
        reason: format!("script_deleted:{safe}"),
    });
    Ok(Json(SimpleOkResponse {
        ok: true,
        message: format!("已删除脚本 {}", safe),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/scripts/{name}/run",
    tag = "pipelines",
    params(("name" = String, Path, description = "Script filename")),
    request_body = RunScriptRequest,
    responses(
        (status = 200, description = "Started script execution task", body = TaskSummary),
        (status = 409, description = "Another task is active", body = ApiError)
    )
)]
pub async fn post_script_run(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<RunScriptRequest>,
) -> ApiResult<TaskSummary> {
    let safe = validate_script_filename(&name).map_err(|e| bad_request(format!("{e:#}")))?;
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let path = custom_scripts_dir(&state.workspace_root, &owbm).join(&safe);
    if !path.is_file() {
        return Err(not_found(format!("脚本 '{}' 不存在", safe)));
    }
    let step = PipelineStep {
        name: format!("脚本: {safe}"),
        enabled: true,
        kind: StepKind::CustomScript {
            script: safe.clone(),
            args: req.args,
        },
        continue_on_error: false,
    };
    let summary = spawn_pipeline_task(
        state,
        "script".to_string(),
        format!("执行脚本 {safe}"),
        vec![step],
    )
    .map_err(conflict)?;
    Ok(Json(summary))
}

#[utoipa::path(
    get,
    path = "/api/v1/pipelines",
    tag = "pipelines",
    responses((status = 200, description = "Pipeline store for current target", body = PipelineStoreDto))
)]
pub async fn get_pipelines(State(state): State<Arc<AppState>>) -> ApiResult<PipelineStoreDto> {
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let store = load_pipelines(&state.workspace_root, &owbm);
    Ok(Json(store_to_dto(store)))
}

#[utoipa::path(
    put,
    path = "/api/v1/pipelines",
    tag = "pipelines",
    request_body = PipelineStoreDto,
    responses((status = 200, description = "Saved pipeline store", body = PipelineStoreDto))
)]
pub async fn put_pipelines(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PipelineStoreDto>,
) -> ApiResult<PipelineStoreDto> {
    ensure_writable(&state).map_err(conflict)?;
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let core_store = dto_to_store(req);
    save_pipelines(&state.workspace_root, &owbm, &core_store)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    state.emit(ServerEvent::WorkspaceChanged {
        reason: "pipelines_saved".into(),
    });
    Ok(Json(store_to_dto(core_store)))
}

#[utoipa::path(
    get,
    path = "/api/v1/pipelines/templates",
    tag = "pipelines",
    responses((status = 200, description = "Starter pipeline templates", body = PipelineTemplatesResponse))
)]
pub async fn get_pipeline_templates(
    State(state): State<Arc<AppState>>,
) -> ApiResult<PipelineTemplatesResponse> {
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let scripts = list_custom_scripts(&state.workspace_root, &owbm);
    let templates = starter_templates(&scripts)
        .into_iter()
        .map(pipeline_to_dto)
        .collect();
    Ok(Json(PipelineTemplatesResponse { templates }))
}

#[utoipa::path(
    post,
    path = "/api/v1/pipelines/{id}/run",
    tag = "pipelines",
    params(("id" = String, Path, description = "Pipeline ID")),
    responses(
        (status = 200, description = "Started pipeline run", body = TaskSummary),
        (status = 404, description = "Pipeline not found", body = ApiError),
        (status = 409, description = "Workspace write locked", body = ApiError)
    )
)]
pub async fn post_pipeline_run(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<TaskSummary> {
    let owbm =
        get_current_target_at(&state.workspace_root).map_err(|e| bad_request(format!("{e:#}")))?;
    let store = load_pipelines(&state.workspace_root, &owbm);
    let Some(pl) = store.pipelines.into_iter().find(|p| p.id == id) else {
        return Err(not_found(format!("未找到流水线 '{}'", id)));
    };
    if pl.steps.is_empty() {
        return Err(bad_request("该流水线没有任何执行步骤"));
    }
    let summary = spawn_pipeline_task(
        state,
        "pipeline".to_string(),
        format!("流水线: {}", pl.name),
        pl.steps,
    )
    .map_err(conflict)?;
    Ok(Json(summary))
}

fn trigger_to_dto(t: PipelineTrigger) -> PipelineTriggerDto {
    match t {
        PipelineTrigger::Manual => PipelineTriggerDto::Manual,
        PipelineTrigger::PreBuild => PipelineTriggerDto::PreBuild,
        PipelineTrigger::PostBuildSuccess => PipelineTriggerDto::PostBuildSuccess,
        PipelineTrigger::PostBuildAlways => PipelineTriggerDto::PostBuildAlways,
    }
}

fn dto_to_trigger(t: PipelineTriggerDto) -> PipelineTrigger {
    match t {
        PipelineTriggerDto::Manual => PipelineTrigger::Manual,
        PipelineTriggerDto::PreBuild => PipelineTrigger::PreBuild,
        PipelineTriggerDto::PostBuildSuccess => PipelineTrigger::PostBuildSuccess,
        PipelineTriggerDto::PostBuildAlways => PipelineTrigger::PostBuildAlways,
    }
}

fn workdir_to_dto(w: StepWorkdir) -> StepWorkdirDto {
    match w {
        StepWorkdir::ProjectRoot => StepWorkdirDto::ProjectRoot,
        StepWorkdir::SrcDir => StepWorkdirDto::SrcDir,
        StepWorkdir::CustomDir => StepWorkdirDto::CustomDir,
    }
}

fn dto_to_workdir(w: StepWorkdirDto) -> StepWorkdir {
    match w {
        StepWorkdirDto::ProjectRoot => StepWorkdir::ProjectRoot,
        StepWorkdirDto::SrcDir => StepWorkdir::SrcDir,
        StepWorkdirDto::CustomDir => StepWorkdir::CustomDir,
    }
}

fn step_kind_to_dto(k: StepKind) -> PipelineStepKindDto {
    match k {
        StepKind::SourceInit { force_reclone } => {
            PipelineStepKindDto::SourceInit { force_reclone }
        }
        StepKind::SourceFeeds => PipelineStepKindDto::SourceFeeds,
        StepKind::Defconfig => PipelineStepKindDto::Defconfig,
        StepKind::Download { args } => PipelineStepKindDto::Download { args },
        StepKind::Build { args } => PipelineStepKindDto::Build { args },
        StepKind::CustomScript { script, args } => {
            PipelineStepKindDto::CustomScript { script, args }
        }
        StepKind::Shell { command, workdir } => PipelineStepKindDto::Shell {
            command,
            workdir: workdir_to_dto(workdir),
        },
        StepKind::PackageInstall { packages } => PipelineStepKindDto::PackageInstall { packages },
    }
}

fn dto_to_step_kind(k: PipelineStepKindDto) -> StepKind {
    match k {
        PipelineStepKindDto::SourceInit { force_reclone } => {
            StepKind::SourceInit { force_reclone }
        }
        PipelineStepKindDto::SourceFeeds => StepKind::SourceFeeds,
        PipelineStepKindDto::Defconfig => StepKind::Defconfig,
        PipelineStepKindDto::Download { args } => StepKind::Download { args },
        PipelineStepKindDto::Build { args } => StepKind::Build { args },
        PipelineStepKindDto::CustomScript { script, args } => {
            StepKind::CustomScript { script, args }
        }
        PipelineStepKindDto::Shell { command, workdir } => StepKind::Shell {
            command,
            workdir: dto_to_workdir(workdir),
        },
        PipelineStepKindDto::PackageInstall { packages } => StepKind::PackageInstall { packages },
    }
}

pub fn pipeline_to_dto(p: Pipeline) -> PipelineDto {
    PipelineDto {
        id: p.id,
        name: p.name,
        description: p.description,
        enabled: p.enabled,
        targets: p.targets,
        trigger: trigger_to_dto(p.trigger),
        steps: p
            .steps
            .into_iter()
            .map(|s| PipelineStepDto {
                name: s.name,
                enabled: s.enabled,
                kind: step_kind_to_dto(s.kind),
                continue_on_error: s.continue_on_error,
            })
            .collect(),
    }
}

fn store_to_dto(store: PipelineStore) -> PipelineStoreDto {
    PipelineStoreDto {
        schema: store.schema,
        pipelines: store.pipelines.into_iter().map(pipeline_to_dto).collect(),
    }
}

fn dto_to_store(dto: PipelineStoreDto) -> PipelineStore {
    PipelineStore {
        schema: if dto.schema == 0 { 1 } else { dto.schema },
        pipelines: dto
            .pipelines
            .into_iter()
            .map(|p| Pipeline {
                id: p.id,
                name: p.name,
                description: p.description,
                enabled: p.enabled,
                targets: p.targets,
                trigger: dto_to_trigger(p.trigger),
                steps: p
                    .steps
                    .into_iter()
                    .map(|s| PipelineStep {
                        name: s.name,
                        enabled: s.enabled,
                        kind: dto_to_step_kind(s.kind),
                        continue_on_error: s.continue_on_error,
                    })
                    .collect(),
            })
            .collect(),
    }
}
