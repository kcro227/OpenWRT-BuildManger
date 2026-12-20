use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::config::{read_current_target, read_targets};
use crate::constants::{CONFIG_FILE, SRCS_DIR, SourceConfig, TARGETS_DIR};
use crate::owrt::{archive_config, scan_owrt_targets, sha256_file};
use crate::status::{git_summary_at, list_firmwares, GitSummary};
use crate::targets::read_source_config_at;

#[derive(Debug, Clone)]
pub struct WorkspaceCtx {
    pub root: PathBuf,
}

impl WorkspaceCtx {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn targets_dir(&self) -> PathBuf {
        self.root.join(TARGETS_DIR)
    }

    pub fn srcs_dir(&self) -> PathBuf {
        self.root.join(SRCS_DIR)
    }

    pub fn root_config(&self) -> PathBuf {
        self.root.join(CONFIG_FILE)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceTargetSummary {
    pub name: String,
    pub is_current: bool,
    pub is_template: bool,
    pub has_source_dir: bool,
    pub source_config: Option<SourceConfig>,
    pub archived_platform_count: usize,
    pub source_git: Option<GitSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactInfo {
    pub id: String,
    pub file_name: String,
    pub full_path: String,
    pub size_bytes: u64,
    pub modified_epoch: u64,
    pub sha256: String,
    pub owbm_target: String,
    pub owrt_target: String,
}

pub fn list_source_targets_at(root: &Path, include_git: bool) -> Result<Vec<SourceTargetSummary>> {
    let targets_dir = root.join(TARGETS_DIR);
    let names = read_targets(&targets_dir)?;
    let current = read_current_target(&root.join(CONFIG_FILE))?;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let is_current = current.as_deref() == Some(name.as_str());
        let is_template = name == "default";
        let src_dir = root.join(SRCS_DIR).join(&name);
        let has_source_dir = src_dir.is_dir();
        let source_config = read_source_config_at(root, &name).ok().flatten();
        let archived_platform_count = if has_source_dir {
            scan_owrt_targets(&src_dir)
                .map(|known| {
                    known
                        .iter()
                        .filter(|t| archive_config(&targets_dir, &name, t).is_file())
                        .count()
                })
                .unwrap_or(0)
        } else {
            // Fallback: count subdirectories containing .config under targets/<name>/
            std::fs::read_dir(targets_dir.join(&name))
                .ok()
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.path().join(".config").is_file())
                        .count()
                })
                .unwrap_or(0)
        };
        let source_git = if include_git && has_source_dir {
            Some(git_summary_at(&src_dir))
        } else {
            None
        };
        out.push(SourceTargetSummary {
            name,
            is_current,
            is_template,
            has_source_dir,
            source_config,
            archived_platform_count,
            source_git,
        });
    }
    Ok(out)
}

pub fn list_artifacts_at(root: &Path, compute_sha256: bool) -> Result<Vec<ArtifactInfo>> {
    let owbm = match read_current_target(&root.join(CONFIG_FILE))? {
        Some(t) => t,
        None => return Ok(Vec::new()),
    };
    let Some(owrt) = crate::config::get_current_owrt_target_at(root)? else {
        return Ok(Vec::new());
    };
    let src_dir = root.join(SRCS_DIR).join(&owbm);
    let files = list_firmwares(&src_dir, &owrt);
    let mut out = Vec::with_capacity(files.len());
    for p in files {
        let file_name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let md = std::fs::metadata(&p)?;
        let modified_epoch = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let sha256 = if compute_sha256 {
            sha256_file(&p)?.unwrap_or_default()
        } else {
            String::new()
        };
        // Stable deterministic ID based on owbm + owrt + filename
        let id = crate::owrt::sha256_hex(
            format!("{}:{}:{}", owbm, owrt.id(), file_name).as_bytes(),
        )[..16]
            .to_string();
        out.push(ArtifactInfo {
            id,
            file_name,
            full_path: p.display().to_string(),
            size_bytes: md.len(),
            modified_epoch,
            sha256,
            owbm_target: owbm.clone(),
            owrt_target: owrt.id(),
        });
    }
    Ok(out)
}
