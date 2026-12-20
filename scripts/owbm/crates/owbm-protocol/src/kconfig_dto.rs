use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct OpenKconfigSessionRequest {
    #[serde(default)]
    pub force_reload: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigBreadcrumbDto {
    pub menu_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigMenuNodeDto {
    pub menu_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub path: Vec<String>,
    pub is_choice: bool,
    pub visible_item_count: usize,
    pub enabled_item_count: usize,
    pub has_children: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigItemDto {
    pub symbol: String,
    pub prompt: String,
    pub kind: String,
    pub value: String,
    pub tri: String,
    pub badge: String,
    pub visible: bool,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub is_choice_member: bool,
    pub choice_title: Option<String>,
    pub choice_optional: bool,
    pub min_tri: String,
    pub max_tri: String,
    pub menu_id: String,
    pub menu_path: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigSessionInfoDto {
    pub owbm_target: String,
    pub owrt_target: String,
    pub total_items: usize,
    pub visible_items: usize,
    pub total_menus: usize,
    pub dirty: bool,
    pub root_menus: Vec<KconfigMenuNodeDto>,
    pub root_items: Vec<KconfigItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigMenuContentDto {
    pub menu_id: String,
    pub title: String,
    pub breadcrumbs: Vec<KconfigBreadcrumbDto>,
    pub submenus: Vec<KconfigMenuNodeDto>,
    pub items: Vec<KconfigItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigSearchResponse {
    pub query: String,
    pub total_matches: usize,
    pub items: Vec<KconfigItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigSymbolRefDto {
    pub symbol: String,
    pub prompt: String,
    pub tri: String,
    pub menu_id: String,
    pub menu_path: Vec<String>,
    pub contrib: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigSymbolDetailDto {
    pub item: KconfigItemDto,
    pub help: String,
    pub depends_text: String,
    pub default_text: String,
    pub range_min: Option<i64>,
    pub range_max: Option<i64>,
    pub selects: Vec<KconfigSymbolRefDto>,
    pub active_selectors: Vec<KconfigSymbolRefDto>,
    pub active_impliers: Vec<KconfigSymbolRefDto>,
    pub rev_selects: Vec<KconfigSymbolRefDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigToggleRequest {
    pub symbol: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigSetValueRequest {
    pub symbol: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigChangedEntryDto {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigChangeResponse {
    pub symbol: String,
    pub new_value: String,
    pub changed_entries: Vec<KconfigChangedEntryDto>,
    pub auto_enabled: Vec<String>,
    pub auto_disabled: Vec<String>,
    pub dirty: bool,
    pub item: KconfigItemDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
pub struct KconfigSyncResponse {
    pub ok: bool,
    pub message: String,
    pub output: String,
    pub dirty: bool,
}
