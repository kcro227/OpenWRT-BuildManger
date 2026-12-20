use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::constants::{CONFIG_FILE, SRCS_DIR, TARGETS_DIR};
use crate::owrt::{archive_config, is_dirty, scan_owrt_targets, OwrtTarget};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitSummary {
    pub is_git_repo: bool,
    pub branch: String,
    pub head_short: String,
    pub head_full: String,
    pub dirty_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusSnapshot {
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
    pub source_git: GitSummary,
}

pub fn firmware_suffixes() -> &'static [&'static str] {
    &[
        "-sysupgrade.bin",
        "-sysupgrade.itb",
        "-sysupgrade.img.gz",
        "-efi.img.gz",
    ]
}

pub fn list_firmwares(src_dir: &Path, t: &OwrtTarget) -> Vec<PathBuf> {
    let dir = src_dir.join("bin").join("targets").join(t.bin_rel_path());
    if !dir.is_dir() {
        return Vec::new();
    }
    let suffixes = firmware_suffixes();
    let mut items: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !suffixes.iter().any(|s| name.ends_with(s)) {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(std::time::UNIX_EPOCH);
        items.push((mtime, name.to_string(), path));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    items.into_iter().map(|(_, _, p)| p).collect()
}

pub fn find_firmware(src_dir: &Path, t: &OwrtTarget) -> Option<PathBuf> {
    list_firmwares(src_dir, t).into_iter().next()
}

pub fn git_summary_at(dir: &Path) -> GitSummary {
    if !dir.is_dir() {
        return GitSummary::default();
    }
    let run = |args: &[&str]| -> Option<String> {
        let o = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
        if !o.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let Some(head_full) = run(&["rev-parse", "HEAD"]) else {
        return GitSummary::default();
    };
    let head_short = run(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| {
        head_full.chars().take(8).collect()
    });
    let branch = run(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let dirty_files = run(&["status", "--porcelain"])
        .map(|s| s.lines().filter(|l| !l.is_empty()).count())
        .unwrap_or(0);
    GitSummary {
        is_git_repo: true,
        branch,
        head_short,
        head_full,
        dirty_files,
    }
}

pub fn status_fields_at(project_root: &Path) -> Result<Vec<(String, String)>> {
    let root_cfg = project_root.join(CONFIG_FILE);
    let owbm = crate::config::read_current_target(&root_cfg)?.unwrap_or_default();
    let owrt = crate::config::read_owrt_target_from(&root_cfg)?;
    let src_dir = project_root.join(SRCS_DIR).join(&owbm);
    let src_cfg = src_dir.join(CONFIG_FILE);

    let mut out: Vec<(String, String)> = Vec::new();
    out.push(("OWBM_TARGET".to_string(), owbm.clone()));
    out.push((
        "OWRT_TARGET".to_string(),
        owrt.as_ref().map(|t| t.id()).unwrap_or_default(),
    ));
    out.push(("SRC_DIR".to_string(), src_dir.display().to_string()));
    out.push(("SRC_CONFIG".to_string(), src_cfg.display().to_string()));

    let (archive, dirty) = match &owrt {
        Some(t) => {
            let arc = archive_config(&project_root.join(TARGETS_DIR), &owbm, t);
            let d = is_dirty(&src_cfg, &arc)?;
            (arc.display().to_string(), d.to_string())
        }
        None => (String::new(), "true".to_string()),
    };
    out.push(("ARCHIVE_CONFIG".to_string(), archive));
    out.push(("DIRTY".to_string(), dirty));

    let fw = owrt.as_ref().and_then(|t| find_firmware(&src_dir, t));
    out.push((
        "FIRMWARE".to_string(),
        fw.as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    ));
    let fw_time = fw
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default();
    out.push(("FIRMWARE_TIME".to_string(), fw_time));
    Ok(out)
}

pub fn status_snapshot_at(project_root: &Path, include_git: bool) -> Result<StatusSnapshot> {
    let fields: HashMap<String, String> = status_fields_at(project_root)?.into_iter().collect();
    let owbm_target = fields.get("OWBM_TARGET").cloned().unwrap_or_default();
    let owrt_target = fields.get("OWRT_TARGET").cloned().unwrap_or_default();
    let src_dir = fields.get("SRC_DIR").cloned().unwrap_or_default();
    let src_config = fields.get("SRC_CONFIG").cloned().unwrap_or_default();
    let archive_config_s = fields.get("ARCHIVE_CONFIG").cloned().unwrap_or_default();
    let dirty = fields.get("DIRTY").map(|s| s == "true").unwrap_or(true);
    let firmware_path = fields.get("FIRMWARE").cloned().unwrap_or_default();
    let firmware_time_epoch = fields
        .get("FIRMWARE_TIME")
        .and_then(|s| s.parse::<u64>().ok());

    let src_path = Path::new(&src_dir);
    let src_exists = !owbm_target.is_empty() && src_path.is_dir();
    let (archived_platform_count, total_platform_count) = if src_exists {
        if let Ok(known) = scan_owrt_targets(src_path) {
            let targets_dir = project_root.join(TARGETS_DIR);
            let archived = known
                .iter()
                .filter(|t| archive_config(&targets_dir, &owbm_target, t).is_file())
                .count();
            (archived, known.len())
        } else {
            (0, 0)
        }
    } else {
        (0, 0)
    };

    let custom_script_count = if !owbm_target.is_empty() {
        crate::pipeline::list_custom_scripts(project_root, &owbm_target).len()
    } else {
        0
    };
    let pipeline_count = if !owbm_target.is_empty() {
        crate::pipeline::load_pipelines(project_root, &owbm_target)
            .pipelines
            .len()
    } else {
        0
    };

    let source_git = if include_git && src_exists {
        git_summary_at(src_path)
    } else {
        GitSummary::default()
    };

    Ok(StatusSnapshot {
        workspace_root: project_root.display().to_string(),
        owbm_target,
        owrt_target,
        src_dir,
        src_exists,
        src_config_exists: Path::new(&src_config).is_file(),
        src_config,
        archive_config_exists: !archive_config_s.is_empty()
            && Path::new(&archive_config_s).is_file(),
        archive_config: archive_config_s,
        dirty,
        firmware_path,
        firmware_time_epoch,
        archived_platform_count,
        total_platform_count,
        custom_script_count,
        pipeline_count,
        source_git,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::{temp_dir_for_test, OwrtTarget};

    #[test]
    fn test_find_firmware_itb() {
        let dir = temp_dir_for_test("fw-itb");
        let bin = dir.join("bin/targets/mediatek/filogic");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("immortalwrt-mediatek-filogic-n60-pro-squashfs-sysupgrade.itb"),
            "x",
        )
        .unwrap();
        let t = OwrtTarget {
            board: "mediatek".into(),
            subtarget: Some("filogic".into()),
        };
        let got = find_firmware(&dir, &t).unwrap();
        assert!(got.file_name().unwrap().to_string_lossy().ends_with(".itb"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_firmware_path_without_subtarget() {
        let dir = temp_dir_for_test("fw-nosub");
        let bin = dir.join("bin/targets/armsr");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("openwrt-armsr-armv8-generic-squashfs-sysupgrade.img.gz"),
            "x",
        )
        .unwrap();
        let t = OwrtTarget {
            board: "armsr".into(),
            subtarget: None,
        };
        assert!(find_firmware(&dir, &t)
            .unwrap()
            .ends_with("openwrt-armsr-armv8-generic-squashfs-sysupgrade.img.gz"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_find_firmware_ignores_other_subtarget() {
        let dir = temp_dir_for_test("fw-other");
        let bin = dir.join("bin/targets/rockchip/armv8");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("x-squashfs-sysupgrade.img.gz"), "x").unwrap();
        let t = OwrtTarget {
            board: "mediatek".into(),
            subtarget: Some("filogic".into()),
        };
        assert!(find_firmware(&dir, &t).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
