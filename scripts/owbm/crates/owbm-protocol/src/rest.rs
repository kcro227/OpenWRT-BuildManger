use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownMode {
    Immediate,
    AfterActiveTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SwitchDecisionDto {
    Save,
    Discard,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuildStageKind {
    SourceInit,
    SourceUpdate,
    SourceReclone,
    Feeds,
    Defconfig,
    Download,
    Compile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogStreamDto {
    Stdout,
    Stderr,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogLevelDto {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ExternalLockInfo {
    pub pid: i32,
    pub owner: String,
    pub kind: String,
    pub task_id: Option<String>,
    pub started_epoch: u64,
    pub log_path: Option<String>,
    pub cmdline: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct TaskSummary {
    pub run_id: String,
    pub task_kind: String,
    pub title: String,
    pub status: String,
    pub started_epoch: u64,
    pub ended_epoch: u64,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub interrupted: bool,
    pub final_seq: u64,
    pub total_bytes: u64,
    pub truncated: bool,
    pub owbm_target: String,
    pub owrt_target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct HealthResponse {
    pub server_version: String,
    pub protocol_version: String,
    pub min_client_version: String,
    pub workspace_root: String,
    pub workspace_hash: String,
    pub managed_by_client: bool,
    pub pid: u32,
    pub uptime_secs: u64,
    pub active_task: Option<TaskSummary>,
    pub external_lock: Option<ExternalLockInfo>,
    pub unacked_log_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct DaemonConfigDto {
    pub idle_timeout_secs: u64,
    pub max_unacked_runs: usize,
    pub max_total_spool_bytes: u64,
    pub max_single_run_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct UpdateDaemonConfigRequest {
    pub idle_timeout_secs: Option<u64>,
    pub max_unacked_runs: Option<usize>,
    pub max_total_spool_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ShutdownRequest {
    pub mode: ShutdownMode,
    #[serde(default)]
    pub force_even_if_unmanaged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ShutdownResponse {
    pub scheduled: bool,
    pub mode: ShutdownMode,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct HostMetricsDto {
    pub cpu_percent: f32,
    pub cpu_cores: usize,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub swap_used_mb: u64,
    pub swap_total_mb: u64,
    pub zram_used_mb: u64,
    pub zram_total_mb: u64,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
    pub load_avg_1m: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct GitSummaryDto {
    pub is_git_repo: bool,
    pub branch: String,
    pub head_short: String,
    pub head_full: String,
    pub dirty_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct StatusResponse {
    pub workspace_root: String,
    pub owbm_target: String,
    pub owrt_target: String,
    pub src_dir: String,
    pub src_exists: bool,
    pub src_config: String,
    pub src_config_exists: bool,
    pub archive_config: String,
    pub archive_config_exists: bool,
    pub dirty: bool,
    pub firmware_path: String,
    pub firmware_time_epoch: Option<u64>,
    pub archived_platform_count: usize,
    pub total_platform_count: usize,
    pub custom_script_count: usize,
    pub pipeline_count: usize,
    pub source_git: GitSummaryDto,
    pub active_task: Option<TaskSummary>,
    pub external_lock: Option<ExternalLockInfo>,
    pub unacked_runs: Vec<TaskSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SourceConfigDto {
    pub url: String,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SourceTargetDto {
    pub name: String,
    pub is_current: bool,
    pub is_template: bool,
    pub has_source_dir: bool,
    pub source_config: Option<SourceConfigDto>,
    pub archived_platform_count: usize,
    pub source_git: Option<GitSummaryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SourceTargetsResponse {
    pub current: Option<String>,
    pub items: Vec<SourceTargetDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct CreateSourceTargetRequest {
    pub name: String,
    pub source_config: Option<SourceConfigDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ExportImportRequest {
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedsConflictModeDto {
    Merge,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetConflictModeDto {
    Overwrite,
    Merge,
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ImportTargetPreviewDto {
    pub name: String,
    pub exists_locally: bool,
    pub has_source_json: bool,
    pub source_url: String,
    pub source_revision: String,
    pub archived_platforms: Vec<String>,
    pub custom_scripts: Vec<String>,
    pub has_pipelines: bool,
    pub patch_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ImportPreviewResponse {
    pub version: u32,
    pub source_kind: String,
    pub resolved_path: String,
    pub upload_id: Option<String>,
    pub has_feeds_config: bool,
    pub feeds_count: usize,
    pub new_feeds_count: usize,
    pub feeds_differs: bool,
    pub targets: Vec<ImportTargetPreviewDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ImportTargetsRequest {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub upload_id: Option<String>,
    #[serde(default)]
    pub targets: Option<Vec<String>>,
    #[serde(default = "default_true_opt")]
    pub import_feeds: bool,
    #[serde(default)]
    pub feeds_mode: Option<FeedsConflictModeDto>,
    #[serde(default)]
    pub target_conflict: Option<TargetConflictModeDto>,
    #[serde(default)]
    pub select_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ExportManifestDto {
    pub version: u32,
    pub package_config: String,
    pub targets: Vec<String>,
    #[serde(default)]
    pub skipped_targets: Vec<String>,
    #[serde(default)]
    pub feeds_imported: bool,
    #[serde(default)]
    pub feeds_added_count: usize,
    #[serde(default)]
    pub normalized_scripts: usize,
    #[serde(default)]
    pub selected_target: Option<String>,
    #[serde(default)]
    pub resolved_path: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct DotConfigPreviewRequest {
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct DotConfigPreviewResponse {
    pub line_count: usize,
    pub enabled_y_count: usize,
    pub module_m_count: usize,
    pub detected_platform: Option<String>,
    pub current_owbm_target: String,
    pub current_platform: Option<String>,
    pub archive_exists: bool,
    pub is_valid_config: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ImportDotConfigRequest {
    pub content: String,
    #[serde(default)]
    pub target_platform: Option<String>,
    #[serde(default = "default_true_opt")]
    pub apply_to_src: bool,
    #[serde(default = "default_true_opt")]
    pub save_archive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ImportDotConfigResponse {
    pub ok: bool,
    pub owbm_target: String,
    pub platform: String,
    pub applied_to_src: bool,
    pub saved_archive: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SimpleOkResponse {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PlatformDto {
    pub id: String,
    pub board: String,
    pub subtarget: Option<String>,
    pub archived: bool,
    pub is_current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PlatformsResponse {
    pub owbm_target: String,
    pub current_platform: Option<String>,
    pub total_count: usize,
    pub archived_count: usize,
    pub items: Vec<PlatformDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PlatformUseRequest {
    pub target: String,
    pub decision: Option<SwitchDecisionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PlatformUseResponse {
    pub outcome: String,
    pub backup_path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PlatformLoadRequest {
    pub target: Option<String>,
    pub decision: Option<SwitchDecisionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct BuildStagesResponse {
    pub owbm_target: String,
    pub owrt_target: String,
    pub src_dir: String,
    pub source_exists: bool,
    pub source_config: Option<SourceConfigDto>,
    pub feeds_ready: bool,
    pub config_exists: bool,
    pub config_dirty: bool,
    pub dl_file_count: usize,
    pub dl_tiny_count: usize,
    pub dl_tiny_files: Vec<String>,
    pub latest_firmware: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct RunStageRequest {
    pub stage: BuildStageKind,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default = "default_true_opt")]
    pub run_hooks: bool,
}

fn default_true_opt() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct CliBuildLogDto {
    pub id: String,
    pub started_at: String,
    pub started_epoch: u64,
    pub ended_epoch: u64,
    pub duration_ms: u64,
    pub owbm_target: String,
    pub owrt_target: String,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub interrupted: bool,
    pub argv: Vec<String>,
    pub log_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct TasksResponse {
    pub active: Option<TaskSummary>,
    pub unacked: Vec<TaskSummary>,
    pub cli_logs: Vec<CliBuildLogDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct LogEntryDto {
    pub seq: u64,
    pub ts_ms: u64,
    pub stream: LogStreamDto,
    pub level: LogLevelDto,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct TaskLogsResponse {
    pub run_id: String,
    pub entries: Vec<LogEntryDto>,
    pub has_more: bool,
    pub final_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct AckLogResponse {
    pub run_id: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ArtifactDto {
    pub id: String,
    pub file_name: String,
    pub full_path: String,
    pub size_bytes: u64,
    pub modified_epoch: u64,
    pub sha256: String,
    pub owbm_target: String,
    pub owrt_target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct ArtifactsResponse {
    pub items: Vec<ArtifactDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct CreatePtyRequest {
    pub cwd_mode: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct CreatePtyResponse {
    pub pty_id: String,
    pub cwd: String,
}
