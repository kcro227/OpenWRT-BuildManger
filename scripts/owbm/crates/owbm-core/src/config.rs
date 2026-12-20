use anyhow::{Context, Result};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use crate::constants::{CONFIG_FILE, CONFIG_OWRT_TARGET_KEY, CONFIG_TARGET_KEY, SRCS_DIR, TARGETS_DIR};
use crate::owrt::{archive_packagelist, detect_from_config, OwrtTarget};

#[derive(Debug)]
pub struct MigrationReport {
    pub detected: Option<OwrtTarget>,
    pub seeded_packagelist: bool,
    pub stripped: usize,
    pub legacy_config: Option<PathBuf>,
    pub backup: Option<PathBuf>,
}

pub fn read_owrt_target_from(config_path: &Path) -> Result<Option<OwrtTarget>> {
    if !config_path.is_file() {
        return Ok(None);
    }
    let content = fs::read_to_string(config_path)
        .with_context(|| format!("读取 {} 失败", config_path.display()))?;
    let prefix = format!("{}=", CONFIG_OWRT_TARGET_KEY);
    for line in content.lines() {
        if let Some(v) = line.trim().strip_prefix(&prefix) {
            let v = v.trim();
            if v.is_empty() {
                return Ok(None);
            }
            return Ok(Some(OwrtTarget::parse(v)?));
        }
    }
    Ok(None)
}

pub fn set_owrt_target_in(config_path: &Path, t: &OwrtTarget) -> Result<()> {
    let new_line = format!("{}={}", CONFIG_OWRT_TARGET_KEY, t.id());
    let content = if config_path.is_file() {
        fs::read_to_string(config_path)
            .with_context(|| format!("读取 {} 失败", config_path.display()))?
    } else {
        String::new()
    };
    let mut lines: Vec<String> = content.lines().map(String::from).collect();
    let mut found = false;
    for line in &mut lines {
        if line.starts_with(CONFIG_OWRT_TARGET_KEY) && line.contains('=') {
            *line = new_line.clone();
            found = true;
            break;
        }
    }
    if !found {
        lines.push(new_line);
    }
    write_lines(config_path, &lines)
}

fn write_lines(config_path: &Path, lines: &[String]) -> Result<()> {
    let mut file = File::create(config_path)
        .with_context(|| format!("写入 {} 失败", config_path.display()))?;
    for line in lines {
        writeln!(file, "{}", line)
            .with_context(|| format!("写入 {} 失败", config_path.display()))?;
    }
    Ok(())
}

pub fn get_current_owrt_target_at(root: &Path) -> Result<Option<OwrtTarget>> {
    read_owrt_target_from(&root.join(CONFIG_FILE))
}

pub fn get_current_owrt_target() -> Result<Option<OwrtTarget>> {
    let cfg = env::current_dir()
        .context("无法获取当前工作目录")?
        .join(CONFIG_FILE);
    read_owrt_target_from(&cfg)
}

pub fn count_package_entries(config_path: &Path) -> Result<usize> {
    if !config_path.is_file() {
        return Ok(0);
    }
    let content = fs::read_to_string(config_path)
        .with_context(|| format!("读取 {} 失败", config_path.display()))?;
    Ok(content
        .lines()
        .filter(|l| l.starts_with("CONFIG_PACKAGE_"))
        .count())
}

pub fn clear_owrt_target_in(config_path: &Path) -> Result<bool> {
    if !config_path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(config_path)
        .with_context(|| format!("读取 {} 失败", config_path.display()))?;
    let lines: Vec<String> = content.lines().map(String::from).collect();
    let kept: Vec<String> = lines
        .iter()
        .filter(|l| !(l.starts_with(CONFIG_OWRT_TARGET_KEY) && l.contains('=')))
        .cloned()
        .collect();
    if kept.len() == lines.len() {
        return Ok(false);
    }
    write_lines(config_path, &kept)?;
    Ok(true)
}

pub fn strip_package_entries(config_path: &Path) -> Result<usize> {
    if !config_path.is_file() {
        return Ok(0);
    }
    let content = fs::read_to_string(config_path)
        .with_context(|| format!("读取 {} 失败", config_path.display()))?;
    let mut kept: Vec<String> = Vec::new();
    let mut removed = 0usize;
    for line in content.lines() {
        if line.starts_with("CONFIG_PACKAGE_") {
            removed += 1;
        } else {
            kept.push(line.to_string());
        }
    }
    if removed > 0 {
        write_lines(config_path, &kept)?;
    }
    Ok(removed)
}

pub fn migrate_owrt_state(
    project_root: &Path,
    owbm: &str,
    known: &[OwrtTarget],
) -> Result<MigrationReport> {
    let root_cfg = project_root.join(CONFIG_FILE);
    let mut report = MigrationReport {
        detected: None,
        seeded_packagelist: false,
        stripped: 0,
        legacy_config: None,
        backup: None,
    };

    let legacy = project_root.join(TARGETS_DIR).join(owbm).join(".config");
    if legacy.is_file() {
        report.legacy_config = Some(legacy);
    }

    if read_owrt_target_from(&root_cfg)?.is_none() {
        let src_cfg = project_root.join(SRCS_DIR).join(owbm).join(CONFIG_FILE);
        if let Some(t) = detect_from_config(&src_cfg, known)? {
            set_owrt_target_in(&root_cfg, &t)?;
            let seed = project_root
                .join(TARGETS_DIR)
                .join(owbm)
                .join("packagelist.txt");
            let dst = archive_packagelist(&project_root.join(TARGETS_DIR), owbm, &t);
            if seed.is_file() && !dst.exists() {
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&seed, &dst)?;
                report.seeded_packagelist = true;
            }
            report.detected = Some(t);
        }
    }

    if count_package_entries(&root_cfg)? > 0 {
        let stamp = crate::owrt::fmt_utc(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        let backup = project_root.join(format!(".config.owbm-migrate-{}", stamp));
        fs::copy(&root_cfg, &backup)?;
        report.backup = Some(backup);
    }
    report.stripped = strip_package_entries(&root_cfg)?;
    Ok(report)
}

pub fn get_current_target_at(root: &Path) -> Result<String> {
    let config_path = root.join(CONFIG_FILE);
    if !config_path.exists() {
        anyhow::bail!("没有找到 .config 文件，请先运行 owbm select 选择源码目标。");
    }
    let target = read_current_target(&config_path)?;
    target.ok_or_else(|| {
        anyhow::anyhow!("当前 .config 中未设置 CONFIG_TARGET，请运行 owbm select 选择源码目标。")
    })
}

pub fn get_current_target() -> Result<String> {
    let root = env::current_dir().context("无法获取当前工作目录")?;
    get_current_target_at(&root)
}

pub fn read_current_target(config_path: &Path) -> Result<Option<String>> {
    if !config_path.exists() {
        return Ok(None);
    }
    let file = File::open(config_path).context("打开 .config 失败")?;
    let reader = BufReader::new(file);
    for line in reader.lines() {
        let line = line.context("读取 .config 时发生 I/O 错误")?;
        if let Some((CONFIG_TARGET_KEY, value)) = line.split_once('=') {
            let value = value.trim();
            return Ok((!value.is_empty()).then(|| value.to_owned()));
        }
    }
    Ok(None)
}

pub fn update_config_at(root: &Path, key: &str, value: &str) -> Result<()> {
    let config_path = root.join(CONFIG_FILE);
    let new_line = format!("{}={}", key, value);

    if !config_path.exists() {
        fs::write(&config_path, new_line + "\n").context("写入 .config 失败")?;
        return Ok(());
    }

    let content = fs::read_to_string(&config_path).context("读取 .config 失败")?;
    let mut lines: Vec<String> = content.lines().map(String::from).collect();
    let mut found = false;

    for line in &mut lines {
        if line.split_once('=').is_some_and(|(k, _)| k == key) {
            *line = new_line.clone();
            found = true;
            break;
        }
    }

    if !found {
        lines.push(new_line);
    }

    write_lines(&config_path, &lines)
}

pub fn update_config(key: &str, value: &str) -> Result<()> {
    let root = env::current_dir().context("无法获取当前工作目录")?;
    update_config_at(&root, key, value)
}

pub fn remove_config_key_at(root: &Path, key: &str) -> Result<()> {
    let config_path = root.join(CONFIG_FILE);
    if !config_path.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(&config_path).context("读取 .config 失败")?;
    let filtered: Vec<String> = content
        .lines()
        .filter(|line| !line.split_once('=').is_some_and(|(k, _)| k == key))
        .map(String::from)
        .collect();
    write_lines(&config_path, &filtered)
}

pub fn ensure_dir_exists(path: &Path) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("目录 '{}' 不存在", path.display());
    }
    if !path.is_dir() {
        anyhow::bail!("'{}' 不是一个目录", path.display());
    }
    Ok(())
}

pub fn read_targets(path: &Path) -> Result<Vec<String>> {
    if !path.is_dir() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(path).context("读取目标目录失败")?;
    let mut targets = Vec::new();

    for entry in entries {
        let entry = entry.context("遍历目标目录时发生 I/O 错误")?;
        let file_type = entry.file_type().context("读取目录项类型失败")?;
        if file_type.is_dir() {
            if let Some(name) = entry.file_name().to_str() {
                targets.push(name.to_string());
            }
        }
    }

    targets.sort();
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::{temp_dir_for_test, OwrtTarget};

    #[test]
    fn test_set_and_get_owrt_target() {
        let dir = temp_dir_for_test("state-rw");
        let cfg = dir.join(".config");
        std::fs::write(&cfg, "CONFIG_TARGET=immortal\nCONFIG_SRC=u;r\n").unwrap();
        set_owrt_target_in(
            &cfg,
            &OwrtTarget {
                board: "mediatek".into(),
                subtarget: Some("filogic".into()),
            },
        )
        .unwrap();
        let got = read_owrt_target_from(&cfg).unwrap().unwrap();
        assert_eq!(got.id(), "mediatek/filogic");
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("CONFIG_OWRT_TARGET=mediatek/filogic"));
        assert!(text.contains("CONFIG_TARGET=immortal"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_strip_package_entries() {
        let dir = temp_dir_for_test("strip-pkg");
        let cfg = dir.join(".config");
        std::fs::write(
            &cfg,
            "CONFIG_TARGET=immortal\nCONFIG_PACKAGE_mwan3=y\nCONFIG_OWRT_TARGET=armsr\n",
        )
        .unwrap();
        let removed = strip_package_entries(&cfg).unwrap();
        assert_eq!(removed, 1);
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(!text.contains("CONFIG_PACKAGE_"));
        assert!(text.contains("CONFIG_OWRT_TARGET=armsr"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_migrate_reports_legacy_config_without_moving_it() {
        let dir = temp_dir_for_test("migrate-legacy");
        std::fs::create_dir_all(dir.join("targets/immortal")).unwrap();
        let legacy = dir.join("targets/immortal/.config");
        std::fs::write(&legacy, "CONFIG_TARGET_mediatek=y\n").unwrap();
        std::fs::write(dir.join(".config"), "CONFIG_TARGET=immortal\n").unwrap();
        let known = vec![OwrtTarget {
            board: "mediatek".into(),
            subtarget: Some("filogic".into()),
        }];
        let report = migrate_owrt_state(&dir, "immortal", &known).unwrap();
        assert_eq!(report.legacy_config.as_deref(), Some(legacy.as_path()));
        assert!(legacy.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_migrate_backs_up_root_config_before_strip() {
        let dir = temp_dir_for_test("migrate-backup");
        std::fs::write(
            dir.join(".config"),
            "CONFIG_TARGET=immortal\nCONFIG_PACKAGE_mwan3=y\n",
        )
        .unwrap();
        let known = vec![OwrtTarget {
            board: "mediatek".into(),
            subtarget: Some("filogic".into()),
        }];
        let report = migrate_owrt_state(&dir, "immortal", &known).unwrap();
        assert_eq!(report.stripped, 1);
        let bak = report.backup.clone().expect("backup path");
        let text = std::fs::read_to_string(&bak).unwrap();
        assert!(text.contains("CONFIG_PACKAGE_mwan3=y"));
        let after = std::fs::read_to_string(dir.join(".config")).unwrap();
        assert!(!after.contains("CONFIG_PACKAGE_"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
