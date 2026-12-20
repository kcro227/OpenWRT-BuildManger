use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{
    clear_owrt_target_in, read_current_target, read_owrt_target_from, remove_config_key_at,
    set_owrt_target_in, update_config_at,
};
use crate::constants::{CONFIG_FILE, CONFIG_TARGET_KEY, SRCS_DIR, SourceConfig, TARGETS_DIR};
use crate::owrt::{archive_config, detect_from_config, is_dirty, scan_owrt_targets, OwrtTarget};
use crate::packages::ensure_feed_config_file_at;

#[derive(Debug, Serialize, Deserialize)]
pub struct ExportManifest {
    pub version: u32,
    pub package_config: String,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchDecision {
    Save,
    Discard,
    Cancel,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SwitchOutcome {
    Switched,
    BackedUp(PathBuf),
    NoArchive,
    Cancelled,
}

pub fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    if !src.exists() {
        anyhow::bail!("模板目录 '{}' 不存在", src.display());
    }
    fs::create_dir_all(dst).context("创建目标目录失败")?;

    for entry in fs::read_dir(src).context("读取模板目录失败")? {
        let entry = entry.context("读取模板目录项失败")?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_type = entry.file_type().context("读取目录项类型失败")?;

        if file_type.is_dir() {
            copy_dir_all(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path).with_context(|| {
                format!(
                    "复制 '{}' 到 '{}' 失败",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

pub fn validate_target_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if matches!(name, "" | "." | "..") || name.contains('/') || name.contains('\\') {
        anyhow::bail!("请输入单个源码目标名（如 immortal），可用 owbm list 查看。");
    }
    Ok(name)
}

pub fn read_source_config_at(root: &Path, target: &str) -> Result<Option<SourceConfig>> {
    let path = root.join(TARGETS_DIR).join(target).join("source.json");
    if !path.is_file() {
        return Ok(None);
    }
    let content = fs::read_to_string(&path)
        .with_context(|| format!("读取 {} 失败", path.display()))?;
    let cfg: SourceConfig = serde_json::from_str(&content)
        .with_context(|| format!("解析 {} 失败", path.display()))?;
    Ok(Some(cfg))
}

pub fn write_source_config_at(root: &Path, target: &str, cfg: &SourceConfig) -> Result<()> {
    let dir = root.join(TARGETS_DIR).join(target);
    fs::create_dir_all(&dir)?;
    let s = serde_json::to_string_pretty(cfg)?;
    fs::write(dir.join("source.json"), s)?;
    Ok(())
}

pub fn target_add_at(
    root: &Path,
    name: &str,
    custom_source: Option<SourceConfig>,
) -> Result<PathBuf> {
    let target_name = validate_target_name(name)?;
    let targets_root = root.join(TARGETS_DIR);
    let target_dir = targets_root.join(target_name);
    if target_dir.exists() {
        anyhow::bail!("目标 '{}' 已存在", target_name);
    }

    let template_dir = targets_root.join("default");
    if template_dir.exists() {
        copy_dir_all(&template_dir, &target_dir).with_context(|| {
            format!(
                "从模板目录 '{}' 复制到新目标 '{}' 失败",
                template_dir.display(),
                target_dir.display()
            )
        })?;
    } else {
        fs::create_dir_all(target_dir.join("custom")).context("创建目标自定义脚本目录失败")?;
        fs::create_dir_all(target_dir.join("resource")).context("创建目标 resource 目录失败")?;
        fs::create_dir_all(target_dir.join("resources")).context("创建目标 resources 目录失败")?;

        let template = SourceConfig {
            url: "https://github.com/example/repo.git".to_string(),
            revision: "main".to_string(),
        };
        let template_content =
            serde_json::to_string_pretty(&template).context("序列化 target template 失败")?;
        fs::write(target_dir.join("source.json"), template_content)
            .context("写入 source.json 失败")?;

        let package_template = "# 按需添加包名，一行一个\n# 例如：\n# qmodem\n# openclash\n";
        fs::write(target_dir.join("packagelist.txt"), package_template)
            .context("写入 packagelist.txt 失败")?;
    }

    if let Some(cfg) = custom_source {
        write_source_config_at(root, target_name, &cfg)?;
    }

    Ok(target_dir)
}

pub fn target_remove_at(root: &Path, name: &str, remove_src: bool) -> Result<bool> {
    let target_name = validate_target_name(name)?;
    if target_name == "default" {
        anyhow::bail!("不能删除模板目标 'default'");
    }

    let target_dir = root.join(TARGETS_DIR).join(target_name);
    if !target_dir.exists() {
        anyhow::bail!("目标 '{}' 不存在", target_name);
    }

    fs::remove_dir_all(&target_dir)
        .with_context(|| format!("删除目标目录 '{}' 失败", target_dir.display()))?;

    let current_target = read_current_target(&root.join(CONFIG_FILE))?;
    let mut cleared_current = false;
    if current_target.as_deref() == Some(target_name) {
        remove_config_key_at(root, CONFIG_TARGET_KEY)?;
        let _ = clear_owrt_target_in(&root.join(CONFIG_FILE));
        cleared_current = true;
    }

    if remove_src {
        let src_dir = root.join(SRCS_DIR).join(target_name);
        if src_dir.exists() {
            fs::remove_dir_all(&src_dir)
                .with_context(|| format!("删除源码目录 '{}' 失败", src_dir.display()))?;
        }
    }

    Ok(cleared_current)
}

pub fn select_source_target_at(root: &Path, name: &str) -> Result<bool> {
    let target_name = validate_target_name(name)?;
    let target_dir = root.join(TARGETS_DIR).join(target_name);
    if !target_dir.is_dir() {
        anyhow::bail!("源码目标 '{}' 不存在", target_name);
    }
    let config_path = root.join(CONFIG_FILE);
    let prev = read_current_target(&config_path)?;
    let changed = prev.as_deref() != Some(target_name);
    update_config_at(root, CONFIG_TARGET_KEY, target_name)?;
    if changed {
        let _ = clear_owrt_target_in(&config_path)?;
    }
    // Try auto-detect platform if source tree exists
    let src_dir = root.join(SRCS_DIR).join(target_name);
    if src_dir.is_dir() {
        if let Ok(known) = scan_owrt_targets(&src_dir) {
            if !known.is_empty() {
                let _ = crate::config::migrate_owrt_state(root, target_name, &known);
            }
        }
    }
    Ok(changed)
}

pub fn export_targets_at(root: &Path, output: &Path) -> Result<ExportManifest> {
    let export_root = if output.is_absolute() {
        output.to_path_buf()
    } else {
        root.join(output)
    };
    if export_root.exists() && export_root.is_file() {
        anyhow::bail!("导出路径 '{}' 不能是文件", export_root.display());
    }
    if export_root.exists() {
        fs::remove_dir_all(&export_root).context("清理已有导出目录失败")?;
    }
    fs::create_dir_all(&export_root).context("创建导出目录失败")?;

    let package_src = ensure_feed_config_file_at(root)?;

    let target_root = root.join(TARGETS_DIR);
    let mut target_names = Vec::new();
    if target_root.exists() {
        for entry in fs::read_dir(&target_root).context("读取目标目录失败")? {
            let entry = entry.context("读取目标目录项失败")?;
            let file_type = entry.file_type().context("读取目标目录项类型失败")?;
            if file_type.is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    if name != "default" {
                        target_names.push(name.to_string());
                    }
                }
            }
        }
    }
    target_names.sort();

    let packages_dir = export_root.join("packages");
    fs::create_dir_all(&packages_dir).context("创建 packages 导出目录失败")?;
    fs::copy(&package_src, packages_dir.join("feeds.config")).with_context(|| {
        format!(
            "复制 '{}' 到 '{}' 失败",
            package_src.display(),
            packages_dir.join("feeds.config").display()
        )
    })?;

    let export_targets_dir = export_root.join("targets");
    fs::create_dir_all(&export_targets_dir).context("创建 targets 导出目录失败")?;
    for name in &target_names {
        let src_dir = target_root.join(name);
        let dst_dir = export_targets_dir.join(name);
        copy_dir_all(&src_dir, &dst_dir).with_context(|| format!("导出目标 '{}' 失败", name))?;
    }

    let manifest = ExportManifest {
        version: 1,
        package_config: "packages/feeds.config".to_string(),
        targets: target_names,
    };
    let manifest_path = export_root.join("manifest.json");
    let manifest_content =
        serde_json::to_string_pretty(&manifest).context("序列化导出清单失败")?;
    fs::write(&manifest_path, manifest_content).context("写入导出清单失败")?;
    Ok(manifest)
}

pub fn import_targets_at(root: &Path, input: &Path) -> Result<ExportManifest> {
    let import_root = if input.is_absolute() {
        input.to_path_buf()
    } else {
        root.join(input)
    };
    if !import_root.exists() {
        anyhow::bail!("导入目录 '{}' 不存在", import_root.display());
    }
    let manifest_path = import_root.join("manifest.json");
    if !manifest_path.exists() {
        anyhow::bail!(
            "导入目录 '{}' 中没有 manifest.json，无法恢复配置",
            import_root.display()
        );
    }

    let manifest: ExportManifest = serde_json::from_str(
        &fs::read_to_string(&manifest_path).context("读取导出清单失败")?,
    )
    .context("解析导出清单失败")?;

    let package_src = import_root.join(&manifest.package_config);
    if !package_src.exists() {
        anyhow::bail!("导入目录中缺少包源配置文件 '{}'", package_src.display());
    }
    let package_dst = root.join("packages").join("feeds.config");
    if let Some(parent) = package_dst.parent() {
        fs::create_dir_all(parent).context("创建 packages 目录失败")?;
    }
    fs::copy(&package_src, &package_dst).with_context(|| {
        format!(
            "复制 '{}' 到 '{}' 失败",
            package_src.display(),
            package_dst.display()
        )
    })?;

    let target_root = root.join(TARGETS_DIR);
    let import_targets_dir = import_root.join("targets");
    if import_targets_dir.exists() {
        for target_name in &manifest.targets {
            let src_dir = import_targets_dir.join(target_name);
            let dst_dir = target_root.join(target_name);
            if dst_dir.exists() {
                fs::remove_dir_all(&dst_dir)
                    .with_context(|| format!("删除旧目标 '{}' 失败", dst_dir.display()))?;
            }
            copy_dir_all(&src_dir, &dst_dir)
                .with_context(|| format!("导入目标 '{}' 失败", target_name))?;
        }
    }

    Ok(manifest)
}

fn backup_path(src_dir: &Path, current: Option<&OwrtTarget>, target: &OwrtTarget) -> PathBuf {
    let old_name = current
        .map(|t| t.dir_name())
        .unwrap_or_else(|| target.dir_name());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let stamp = crate::owrt::fmt_utc(now.as_secs());
    let mut path = src_dir.join(format!(".config.bak-{}-{}", old_name, stamp));
    if path.exists() {
        path = src_dir.join(format!(
            ".config.bak-{}-{}-{:09}",
            old_name,
            stamp,
            now.subsec_nanos()
        ));
    }
    path
}

pub fn eval_switch_state(
    project_root: &Path,
    owbm: &str,
    target: &OwrtTarget,
) -> Result<(Option<OwrtTarget>, bool)> {
    let targets_dir = project_root.join(TARGETS_DIR);
    let src_cfg = project_root.join(SRCS_DIR).join(owbm).join(CONFIG_FILE);
    let root_cfg = project_root.join(CONFIG_FILE);

    let current = read_owrt_target_from(&root_cfg)?;
    let dirty = if src_cfg.is_file() {
        let reference = current.clone().unwrap_or_else(|| target.clone());
        let arc = archive_config(&targets_dir, owbm, &reference);
        if current.is_some() || arc.is_file() {
            is_dirty(&src_cfg, &arc)?
        } else {
            false
        }
    } else {
        false
    };
    Ok((current, dirty))
}

pub fn switch_to_at(
    project_root: &Path,
    owbm: &str,
    target: &OwrtTarget,
    decision: Option<SwitchDecision>,
) -> Result<SwitchOutcome> {
    let targets_dir = project_root.join(TARGETS_DIR);
    let src_dir = project_root.join(SRCS_DIR).join(owbm);
    let src_cfg = src_dir.join(CONFIG_FILE);
    let root_cfg = project_root.join(CONFIG_FILE);

    let (current, dirty) = eval_switch_state(project_root, owbm, target)?;
    let prev_src: Option<Vec<u8>> = if src_cfg.is_file() {
        Some(fs::read(&src_cfg)?)
    } else {
        None
    };

    if dirty {
        let label = current
            .as_ref()
            .map(|t| t.id())
            .unwrap_or_else(|| target.id());
        match decision {
            None => anyhow::bail!(
                "当前 .config 未保存（与 {} 的存档不一致）。用 owbm target use {} --save 保存后切换，或用 --force 放弃修改。",
                label,
                target.id()
            ),
            Some(SwitchDecision::Cancel) => return Ok(SwitchOutcome::Cancelled),
            Some(SwitchDecision::Save) => {
                let real = crate::owrt::detect_from_config_anywhere(&src_cfg)?.ok_or_else(|| {
                    anyhow::anyhow!(
                        "{} 里识别不出唯一的 OpenWrt target，未做任何修改；请先在该源码树里选好 target",
                        src_cfg.display()
                    )
                })?;
                let arc = archive_config(&targets_dir, owbm, &real);
                if let Some(parent) = arc.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&src_cfg, &arc)?;
                set_owrt_target_in(&root_cfg, &real)?;
            }
            Some(SwitchDecision::Discard) => {}
        }
    }

    let new_arc = archive_config(&targets_dir, owbm, target);
    let outcome = if new_arc.is_file() {
        if let Some(parent) = src_cfg.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&new_arc, &src_cfg)?;
        SwitchOutcome::Switched
    } else if src_cfg.is_file() {
        let bak = backup_path(&src_dir, current.as_ref(), target);
        fs::rename(&src_cfg, &bak)?;
        SwitchOutcome::BackedUp(bak)
    } else {
        SwitchOutcome::NoArchive
    };

    if let Err(err) = set_owrt_target_in(&root_cfg, target) {
        match &prev_src {
            Some(bytes) => {
                let _ = fs::write(&src_cfg, bytes);
            }
            None => {
                let _ = fs::remove_file(&src_cfg);
            }
        }
        return Err(err.context("写入状态失败，已回滚源码树 .config"));
    }

    Ok(outcome)
}

pub fn save_archive_at(
    project_root: &Path,
    owbm: &str,
    known: &[OwrtTarget],
) -> Result<OwrtTarget> {
    let src_cfg = project_root.join(SRCS_DIR).join(owbm).join(CONFIG_FILE);
    if !src_cfg.is_file() {
        anyhow::bail!(
            "{} 不存在，请先 owbm target config 生成配置",
            src_cfg.display()
        );
    }
    let real = detect_from_config(&src_cfg, known)?.ok_or_else(|| {
        anyhow::anyhow!(
            "{} 里识别不出唯一的 OpenWrt target，请先在该源码树里选好 target",
            src_cfg.display()
        )
    })?;
    let arc = archive_config(&project_root.join(TARGETS_DIR), owbm, &real);
    if let Some(parent) = arc.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&src_cfg, &arc)?;
    set_owrt_target_in(&project_root.join(CONFIG_FILE), &real)?;
    Ok(real)
}

pub fn load_archive_at(
    project_root: &Path,
    owbm: &str,
    target: &OwrtTarget,
    decision: Option<SwitchDecision>,
) -> Result<bool> {
    let arc = archive_config(&project_root.join(TARGETS_DIR), owbm, target);
    if !arc.is_file() {
        anyhow::bail!(
            "{} 还没有存档（{} 不存在），请先配置并保存存档",
            target.id(),
            arc.display()
        );
    }
    let (_, dirty) = eval_switch_state(project_root, owbm, target)?;
    if dirty {
        match decision {
            None => anyhow::bail!("当前 .config 有未保存更改，请先保存或明确选择覆盖载入"),
            Some(SwitchDecision::Cancel) => return Ok(false),
            Some(SwitchDecision::Save) => {
                let known = scan_owrt_targets(&project_root.join(SRCS_DIR).join(owbm))?;
                let _ = save_archive_at(project_root, owbm, &known)?;
            }
            Some(SwitchDecision::Discard) => {}
        }
    }
    let src_cfg = project_root.join(SRCS_DIR).join(owbm).join(CONFIG_FILE);
    if let Some(parent) = src_cfg.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&arc, &src_cfg)?;
    set_owrt_target_in(&project_root.join(CONFIG_FILE), target)?;
    Ok(true)
}

pub fn list_rows_at(
    targets_dir: &Path,
    owbm: &str,
    known: &[OwrtTarget],
    current: Option<&OwrtTarget>,
) -> Vec<(String, bool, bool)> {
    known
        .iter()
        .map(|t| {
            (
                t.id(),
                archive_config(targets_dir, owbm, t).is_file(),
                current == Some(t),
            )
        })
        .collect()
}

pub fn matches_target(id: &str, archived: bool, query: &str, archived_only: bool) -> bool {
    (!archived_only || archived)
        && (query.is_empty() || id.to_ascii_lowercase().contains(query))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;

    #[test]
    fn test_switch_to_missing_archive_backs_up_config() {
        let dir = temp_dir_for_test("switch-backup");
        let src_cfg = dir.join("srcs/immortal/.config");
        std::fs::create_dir_all(src_cfg.parent().unwrap()).unwrap();
        std::fs::write(&src_cfg, "CONFIG_TARGET_mediatek_filogic=y\n").unwrap();
        let t = OwrtTarget {
            board: "rockchip".into(),
            subtarget: Some("armv8".into()),
        };
        let out = switch_to_at(&dir, "immortal", &t, None).unwrap();
        assert!(matches!(out, SwitchOutcome::BackedUp(_)));
        assert!(!src_cfg.exists());
        let baks: Vec<_> = std::fs::read_dir(dir.join("srcs/immortal"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".config.bak-"))
            .collect();
        assert_eq!(baks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_add_select_remove_target_at() {
        let dir = temp_dir_for_test("target-crud");
        target_add_at(&dir, "demo", Some(SourceConfig {
            url: "https://example.com/owrt.git".into(),
            revision: "master".into(),
        })).unwrap();
        assert!(dir.join("targets/demo/source.json").is_file());
        assert!(select_source_target_at(&dir, "demo").unwrap());
        assert_eq!(
            read_current_target(&dir.join(".config")).unwrap().as_deref(),
            Some("demo")
        );
        assert!(target_remove_at(&dir, "demo", true).unwrap());
        assert!(!dir.join("targets/demo").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
