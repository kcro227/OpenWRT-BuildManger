use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

pub const TARGETS_DIR: &str = "targets";
pub const SRCS_DIR: &str = "srcs";
pub const PACKAGES_DIR: &str = "packages";
pub const CONFIG_FILE: &str = ".config";
pub const CONFIG_TARGET_KEY: &str = "CONFIG_TARGET";
pub const CONFIG_OWRT_TARGET_KEY: &str = "CONFIG_OWRT_TARGET";
pub const CONFIG_SRC_KEY: &str = "CONFIG_SRC";
pub const FEED_CONFIG_FILE: &str = "feed.config";
pub const OWBM_STATE_DIR: &str = ".owbm";
pub const DEFAULT_CLI_BUILD_LOG_KEEP: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceConfig {
    pub url: String,
    pub revision: String,
}

pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);
