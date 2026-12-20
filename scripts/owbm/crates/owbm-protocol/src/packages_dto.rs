use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PackageListStateDto {
    Enabled,
    Commented,
    Absent,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct FeedStatusDto {
    pub name: String,
    pub in_feeds_config: bool,
    pub feed_type: String,
    pub url: String,
    pub config_revision: Option<String>,
    pub dir_exists: bool,
    pub is_git: bool,
    pub local_branch: String,
    pub local_commit: String,
    pub local_short: String,
    pub local_date: String,
    pub local_subject: String,
    pub remote_url: String,
    pub remote_mismatch: bool,
    pub dirty_count: usize,
    pub installed_in_custom: bool,
    pub custom_outdated: bool,
    pub list_state: PackageListStateDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PackageFeedsResponse {
    pub config_path: String,
    pub raw_config: String,
    pub feeds: Vec<FeedStatusDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct AddPackageFeedRequest {
    #[serde(default = "default_src_git")]
    pub feed_type: String,
    pub name: String,
    pub url: String,
    pub revision: Option<String>,
}

fn default_src_git() -> String {
    "src-git".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SaveRawTextRequest {
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct CheckFeedUpdatesRequest {
    #[serde(default)]
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedUpdateStatusDto {
    Unchecked,
    NotDownloaded,
    UpToDate,
    UpdateAvailable,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct FeedUpdateResultDto {
    pub name: String,
    pub status: FeedUpdateStatusDto,
    pub local_short: Option<String>,
    pub remote_short: Option<String>,
    pub remote_commit: Option<String>,
    pub target_ref: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct FeedUpdatesResponse {
    pub results: Vec<FeedUpdateResultDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SyncFeedsRequest {
    #[serde(default)]
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PackageListEntryDto {
    pub line_idx: usize,
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PackageListResponse {
    pub file_path: String,
    pub raw_text: String,
    pub entries: Vec<PackageListEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SetPackageListItemRequest {
    pub package: String,
    pub enable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct SavePackageListRequest {
    pub raw_text: Option<String>,
    pub toggle_line: Option<usize>,
    pub remove_line: Option<usize>,
    pub set_package: Option<SetPackageListItemRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct PackageSyncCheckResponse {
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct InstalledCustomPkgDto {
    pub name: String,
    pub path: String,
    pub file_count: usize,
    pub mtime_secs: u64,
    pub source_in_packages: Option<String>,
    pub outdated: bool,
    pub list_state: PackageListStateDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct InstalledPackagesResponse {
    pub items: Vec<InstalledCustomPkgDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct InstallPackagesRequest {
    #[serde(default)]
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct InstallPackagesResponse {
    pub installed: Vec<String>,
    pub errors: Vec<String>,
}
