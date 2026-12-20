use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct CustomScriptDto {
    pub file_name: String,
    pub short_name: String,
    pub interpreter: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ScriptsResponse {
    pub owbm_target: String,
    pub scripts_dir: String,
    pub scripts: Vec<CustomScriptDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ScriptContentDto {
    pub file_name: String,
    pub short_name: String,
    pub interpreter: String,
    pub description: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SaveScriptRequest {
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct RunScriptRequest {
    #[serde(default)]
    pub args: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PipelineTriggerDto {
    Manual,
    PreBuild,
    PostBuildSuccess,
    PostBuildAlways,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepWorkdirDto {
    ProjectRoot,
    SrcDir,
    CustomDir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PipelineStepKindDto {
    SourceInit {
        #[serde(default)]
        force_reclone: bool,
    },
    SourceFeeds,
    Defconfig,
    Download {
        #[serde(default)]
        args: String,
    },
    Build {
        #[serde(default)]
        args: String,
    },
    CustomScript {
        script: String,
        #[serde(default)]
        args: String,
    },
    Shell {
        command: String,
        #[serde(default = "default_workdir_dto")]
        workdir: StepWorkdirDto,
    },
    PackageInstall {
        #[serde(default)]
        packages: Vec<String>,
    },
}

fn default_workdir_dto() -> StepWorkdirDto {
    StepWorkdirDto::ProjectRoot
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PipelineStepDto {
    pub name: String,
    #[serde(default = "default_true_dto")]
    pub enabled: bool,
    pub kind: PipelineStepKindDto,
    #[serde(default)]
    pub continue_on_error: bool,
}

fn default_true_dto() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PipelineDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true_dto")]
    pub enabled: bool,
    #[serde(default)]
    pub targets: Vec<String>,
    pub trigger: PipelineTriggerDto,
    #[serde(default)]
    pub steps: Vec<PipelineStepDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PipelineStoreDto {
    pub schema: u32,
    pub pipelines: Vec<PipelineDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PipelineTemplatesResponse {
    pub templates: Vec<PipelineDto>,
}
