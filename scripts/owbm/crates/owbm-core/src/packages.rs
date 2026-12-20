use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use walkdir::WalkDir;

use crate::constants::{FEED_CONFIG_FILE, PACKAGES_DIR, SRCS_DIR};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FeedEntry {
    pub feed_type: String,
    pub feed_name: String,
    pub base_url: String,
    pub revision: Option<String>,
}

pub fn parse_requested_packages(args: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for arg in args {
        for part in arg.split(';') {
            let item = part.trim();
            if !item.is_empty() {
                result.push(item.to_string());
            }
        }
    }
    result
}

pub fn ensure_feed_config_file_at(root: &Path) -> Result<PathBuf> {
    let preferred = root.join(PACKAGES_DIR).join("feeds.config");
    let legacy = root.join(PACKAGES_DIR).join(FEED_CONFIG_FILE);

    if preferred.exists() {
        return Ok(preferred);
    }
    if legacy.exists() {
        return Ok(legacy);
    }

    if let Some(parent) = preferred.parent() {
        fs::create_dir_all(parent).context("创建 packages 目录失败")?;
    }

    let template = "# 格式说明\n# src-git <名称> <仓库URL>;<分支>\n#\n# 示例：\n# src-git luci-app-alist https://github.com/sbwml/luci-app-alist.git;lua\n";
    fs::write(&preferred, template).context("创建 feeds.config 模板失败")?;
    Ok(preferred)
}

pub fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).context("创建目标目录失败")?;
    for entry in fs::read_dir(src).context("读取源目录失败")? {
        let entry = entry.context("遍历源目录失败")?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path).context("复制文件失败")?;
        }
    }
    Ok(())
}

pub fn read_packagelist(path: &Path) -> Result<Vec<String>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("读取 {} 失败", path.display()))?;
    Ok(content
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.to_string())
        .collect())
}

pub fn append_packagelist(path: &Path, pkgs: &[String]) -> Result<usize> {
    let existing = read_packagelist(path)?;
    let mut to_add: Vec<String> = Vec::new();
    for p in pkgs {
        if !existing.iter().any(|e| e == p) && !to_add.iter().any(|e| e == p) {
            to_add.push(p.clone());
        }
    }
    if to_add.is_empty() {
        return Ok(0);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = if path.is_file() {
        std::fs::read_to_string(path).with_context(|| format!("读取 {} 失败", path.display()))?
    } else {
        String::new()
    };
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for p in &to_add {
        out.push_str(p);
        out.push('\n');
    }
    std::fs::write(path, out).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(to_add.len())
}

fn package_exists_for_target(project_root: &Path, owbm_target: Option<&str>, name: &str) -> Result<bool> {
    if find_package_dir_at(project_root, name)?.is_some() {
        return Ok(true);
    }

    let base = name.rsplit('/').next().unwrap_or(name);
    let srcs = project_root.join(SRCS_DIR);
    if srcs.is_dir() {
        let target_dirs: Vec<PathBuf> = if let Some(t) = owbm_target.filter(|s| !s.is_empty()) {
            let p = srcs.join(t);
            if p.is_dir() { vec![p] } else { Vec::new() }
        } else {
            std::fs::read_dir(&srcs)
                .with_context(|| format!("读取 {} 失败", srcs.display()))?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.is_dir())
                .collect()
        };

        for tdir in target_dirs {
            let pkg_root = tdir.join("package");
            if !pkg_root.is_dir() {
                continue;
            }
            for walk in WalkDir::new(&pkg_root).max_depth(4).into_iter().filter_map(|x| x.ok()) {
                if walk.file_type().is_dir() && walk.file_name().to_string_lossy() == base {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub fn sync_check(project_root: &Path, packagelist: &Path) -> Result<Vec<String>> {
    sync_check_for_target(project_root, None, packagelist)
}

pub fn sync_check_for_target(
    project_root: &Path,
    owbm_target: Option<&str>,
    packagelist: &Path,
) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    for name in read_packagelist(packagelist)? {
        if !package_exists_for_target(project_root, owbm_target, &name)? {
            missing.push(name);
        }
    }
    Ok(missing)
}

fn detect_remote_branch(repo_dir: &Path, revision: Option<&str>) -> Result<String> {
    if let Some(rev) = revision {
        return Ok(rev.to_string());
    }
    let symbolic = process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .output()
        .context("检测远程 HEAD 分支失败")?;
    if symbolic.status.success() {
        let value = String::from_utf8_lossy(&symbolic.stdout).trim().to_string();
        if !value.is_empty() {
            let branch = value.strip_prefix("origin/").unwrap_or(&value);
            if !branch.is_empty() {
                return Ok(branch.to_string());
            }
        }
    }
    let show = process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["remote", "show", "origin"])
        .output()
        .context("git remote show origin 失败")?;
    if show.status.success() {
        let text = String::from_utf8_lossy(&show.stdout);
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(b) = trimmed.strip_prefix("HEAD branch:") {
                let branch = b.trim();
                if !branch.is_empty() {
                    return Ok(branch.to_string());
                }
            }
        }
    }
    let branch_output = process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args([
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/remotes/origin",
        ])
        .output()
        .context("列出远程引用失败")?;
    if branch_output.status.success() {
        let text = String::from_utf8_lossy(&branch_output.stdout);
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed == "origin/HEAD" {
                continue;
            }
            if let Some(branch) = trimmed.strip_prefix("origin/") {
                if !branch.is_empty() {
                    return Ok(branch.to_string());
                }
            }
        }
    }
    Ok("main".to_string())
}

// ============================================================================
// GUI / Non-interactive Custom Package & Feed Management
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageListState {
    Enabled,
    Commented,
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedUpdateCheck {
    Unchecked,
    Checking,
    NotDownloaded,
    UpToDate {
        commit_short: String,
    },
    UpdateAvailable {
        local_short: String,
        remote_short: String,
        remote_commit: String,
        target_ref: String,
    },
    Error(String),
}

#[derive(Clone, Debug)]
pub struct FeedStatusInfo {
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
    pub list_state: PackageListState,
}

#[derive(Clone, Debug)]
pub struct InstalledCustomPkg {
    pub name: String,
    pub path: PathBuf,
    pub file_count: usize,
    pub mtime_secs: u64,
    pub source_in_packages: Option<String>,
    pub outdated: bool,
    pub list_state: PackageListState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageListEntry {
    pub line_idx: usize,
    pub name: String,
    pub enabled: bool,
}

pub fn feed_config_path_at(root: &Path) -> Option<PathBuf> {
    let preferred = root.join(PACKAGES_DIR).join("feeds.config");
    if preferred.is_file() {
        return Some(preferred);
    }
    let legacy = root.join(PACKAGES_DIR).join(FEED_CONFIG_FILE);
    if legacy.is_file() {
        return Some(legacy);
    }
    None
}

pub fn parse_feed_entries_at(root: &Path) -> Result<Vec<FeedEntry>> {
    let Some(path) = feed_config_path_at(root) else {
        return Ok(Vec::new());
    };
    let content = fs::read_to_string(&path)
        .with_context(|| format!("读取 {} 失败", path.display()))?;
    let mut entries = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let feed_type = parts[0].to_string();
        let feed_name = parts[1].to_string();
        let url_and_rev = parts[2];
        let (base_url, revision) = if let Some(semi_pos) = url_and_rev.find(';') {
            let (url, rev) = url_and_rev.split_at(semi_pos);
            let rev = rev.trim_start_matches(';').trim();
            if rev.is_empty() {
                (url.to_string(), None)
            } else {
                (url.to_string(), Some(rev.to_string()))
            }
        } else {
            (url_and_rev.to_string(), None)
        };
        entries.push(FeedEntry {
            feed_type,
            feed_name,
            base_url,
            revision,
        });
    }
    Ok(entries)
}

pub fn append_feed_entry_at(
    root: &Path,
    feed_type: &str,
    name: &str,
    url: &str,
    revision: Option<&str>,
) -> Result<PathBuf> {
    let name = name.trim();
    let url = url.trim();
    if name.is_empty() || name.contains(char::is_whitespace) || name.contains('/') || name.contains("..") {
        anyhow::bail!("无效的包源名称：{}", name);
    }
    if url.is_empty() || url.contains(char::is_whitespace) {
        anyhow::bail!("无效的仓库地址：{}", url);
    }
    let existing = parse_feed_entries_at(root)?;
    if existing.iter().any(|e| e.feed_name == name) {
        anyhow::bail!("包源 '{}' 已存在于 feeds.config 中", name);
    }
    let path = feed_config_path_at(root).unwrap_or_else(|| root.join(PACKAGES_DIR).join("feeds.config"));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).context("创建 packages 目录失败")?;
    }
    let mut text = if path.is_file() {
        fs::read_to_string(&path).with_context(|| format!("读取 {} 失败", path.display()))?
    } else {
        "# 格式说明\n# src-git <名称> <仓库URL>;<分支>\n".to_string()
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    match revision.map(str::trim).filter(|r| !r.is_empty()) {
        Some(rev) => text.push_str(&format!("{feed_type} {name} {url};{rev}\n")),
        None => text.push_str(&format!("{feed_type} {name} {url}\n")),
    }
    fs::write(&path, text).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(path)
}

pub fn remove_feed_entry_at(root: &Path, name: &str) -> Result<bool> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!("包源名称不能为空");
    }
    let Some(path) = feed_config_path_at(root) else {
        return Ok(false);
    };
    let text = fs::read_to_string(&path)
        .with_context(|| format!("读取 {} 失败", path.display()))?;
    let mut removed = false;
    let mut kept = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim();
        let is_match = if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            parts.len() >= 3 && parts[1] == name
        } else {
            false
        };
        if is_match {
            removed = true;
        } else {
            kept.push(raw);
        }
    }
    if removed {
        let mut out = kept.join("\n");
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        fs::write(&path, out).with_context(|| format!("写入 {} 失败", path.display()))?;
    }
    Ok(removed)
}

/// Fast deterministic directory comparison (skipping `.git`), returning true when
/// `src` and `dst` differ in file layout, symlinks, file sizes, or file bytes.
pub fn dirs_content_differs_skip_git(src: &Path, dst: &Path) -> bool {
    use std::collections::BTreeMap;

    fn collect(root: &Path) -> Option<BTreeMap<PathBuf, (u8, u64, PathBuf)>> {
        let mut map = BTreeMap::new();
        for entry in WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| e.file_name() != ".git")
        {
            let Ok(entry) = entry else { return None; };
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(root) else { continue; };
            if rel.as_os_str().is_empty() {
                continue;
            }
            let ft = entry.file_type();
            if ft.is_symlink() {
                map.insert(rel.to_path_buf(), (2, 0, path.to_path_buf()));
            } else if ft.is_file() {
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                map.insert(rel.to_path_buf(), (1, len, path.to_path_buf()));
            }
        }
        Some(map)
    }

    let (Some(src_map), Some(dst_map)) = (collect(src), collect(dst)) else {
        return true;
    };
    if src_map.len() != dst_map.len() {
        return true;
    }
    for (rel, (s_kind, s_len, s_path)) in &src_map {
        let Some((d_kind, d_len, d_path)) = dst_map.get(rel) else {
            return true;
        };
        if s_kind != d_kind || s_len != d_len {
            return true;
        }
        if *s_kind == 2 {
            if fs::read_link(s_path).ok() != fs::read_link(d_path).ok() {
                return true;
            }
        } else if *s_kind == 1 {
            let Ok(sb) = fs::read(s_path) else { return true; };
            let Ok(db) = fs::read(d_path) else { return true; };
            if sb != db {
                return true;
            }
        }
    }
    false
}

fn git_cmd_output(dir: &Path, args: &[&str]) -> Option<String> {
    process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn dir_latest_mtime_and_count(dir: &Path) -> (u64, usize) {
    let mut latest = 0u64;
    let mut count = 0usize;
    for entry in WalkDir::new(dir)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git")
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_file() {
            count += 1;
            if let Ok(md) = entry.metadata() {
                if let Ok(m) = md.modified() {
                    if let Ok(d) = m.duration_since(std::time::UNIX_EPOCH) {
                        latest = latest.max(d.as_secs());
                    }
                }
            }
        }
    }
    (latest, count)
}

pub fn packagelist_state_of(text: &str, name: &str) -> PackageListState {
    let mut commented = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let cand = rest.trim();
            if pkg_entry_matches(cand, name) {
                commented = true;
            }
        } else if pkg_entry_matches(trimmed, name) {
            return PackageListState::Enabled;
        }
    }
    if commented {
        PackageListState::Commented
    } else {
        PackageListState::Absent
    }
}

fn pkg_entry_matches(entry: &str, target: &str) -> bool {
    if entry.is_empty() || entry.contains(char::is_whitespace) {
        return false;
    }
    entry == target
        || entry.ends_with(&format!("/{target}"))
        || entry.starts_with(&format!("{target}/"))
}

pub fn parse_packagelist_entries(text: &str) -> Vec<PackageListEntry> {
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let cand = rest.trim();
            // Treat single-token ASCII package-like comment lines (e.g. "# qmodem", "# netpath/openwrt")
            // as commented package entries; ignore Chinese descriptions / multi-word notes.
            if !cand.is_empty()
                && !cand.contains(char::is_whitespace)
                && cand
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+'))
            {
                out.push(PackageListEntry {
                    line_idx: idx,
                    name: cand.to_string(),
                    enabled: false,
                });
            }
        } else {
            out.push(PackageListEntry {
                line_idx: idx,
                name: trimmed.to_string(),
                enabled: true,
            });
        }
    }
    out
}

pub fn toggle_packagelist_line(text: &str, line_idx: usize) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    if let Some(line) = lines.get_mut(line_idx) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('#') {
            *line = rest.trim().to_string();
        } else if !trimmed.is_empty() {
            *line = format!("# {}", trimmed);
        }
    }
    let mut out = lines.join("\n");
    if (text.ends_with('\n') || !out.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn remove_packagelist_line(text: &str, line_idx: usize) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    if line_idx < lines.len() {
        lines.remove(line_idx);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn set_package_in_packagelist(text: &str, pkg: &str, enable: bool) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut found = false;

    // Pass 1: exact entry match (e.g. "openclash" or "netpath/openwrt")
    for line in &mut lines {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('#') {
            if rest.trim() == pkg {
                if enable {
                    *line = pkg.to_string();
                }
                found = true;
                break;
            }
        } else if trimmed == pkg {
            if !enable {
                *line = format!("# {}", pkg);
            }
            found = true;
            break;
        }
    }

    // Pass 2: sub-path / prefix match (e.g. toggling feed "netpath" toggles "# netpath/openwrt" <-> "netpath/openwrt")
    if !found {
        for line in &mut lines {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix('#') {
                let cand = rest.trim();
                if pkg_entry_matches(cand, pkg) {
                    if enable {
                        *line = cand.to_string();
                    }
                    found = true;
                    break;
                }
            } else if pkg_entry_matches(trimmed, pkg) {
                if !enable {
                    *line = format!("# {}", trimmed);
                }
                found = true;
                break;
            }
        }
    }

    if !found && enable {
        lines.push(pkg.to_string());
    }
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn scan_package_feeds(
    root: &Path,
    owbm_target: &str,
    packagelist_text: &str,
) -> Vec<FeedStatusInfo> {
    let entries = parse_feed_entries_at(root).unwrap_or_default();
    let packages_dir = root.join(PACKAGES_DIR);
    let custom_dir = root
        .join(crate::constants::SRCS_DIR)
        .join(owbm_target)
        .join("package")
        .join("custom");

    let mut seen_names = std::collections::HashSet::new();
    let mut out = Vec::new();

    for e in entries {
        seen_names.insert(e.feed_name.clone());
        let dir = packages_dir.join(&e.feed_name);
        out.push(inspect_feed_dir(
            &dir,
            e.feed_name,
            true,
            e.feed_type,
            e.base_url,
            e.revision,
            &custom_dir,
            packagelist_text,
        ));
    }

    // Also list any extra directories under packages/ not in feeds.config
    if let Ok(rd) = fs::read_dir(&packages_dir) {
        let mut extras: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .filter(|n| !n.starts_with('.') && !seen_names.contains(n))
            .collect();
        extras.sort();
        for name in extras {
            let dir = packages_dir.join(&name);
            out.push(inspect_feed_dir(
                &dir,
                name,
                false,
                "local".to_string(),
                String::new(),
                None,
                &custom_dir,
                packagelist_text,
            ));
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn inspect_feed_dir(
    dir: &Path,
    name: String,
    in_feeds_config: bool,
    feed_type: String,
    url: String,
    config_revision: Option<String>,
    custom_dir: &Path,
    packagelist_text: &str,
) -> FeedStatusInfo {
    let dir_exists = dir.is_dir();
    let is_git = dir.join(".git").exists();
    let mut local_branch = String::new();
    let mut local_commit = String::new();
    let mut local_short = String::new();
    let mut local_date = String::new();
    let mut local_subject = String::new();
    let mut remote_url = String::new();
    let mut dirty_count = 0usize;

    if is_git {
        local_branch = git_cmd_output(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        local_commit = git_cmd_output(dir, &["rev-parse", "HEAD"]).unwrap_or_default();
        local_short = local_commit.chars().take(7).collect();
        local_date = git_cmd_output(dir, &["log", "-1", "--format=%cd", "--date=format:%Y-%m-%d %H:%M"])
            .unwrap_or_default();
        local_subject = git_cmd_output(dir, &["log", "-1", "--format=%s"]).unwrap_or_default();
        remote_url = git_cmd_output(dir, &["remote", "get-url", "origin"]).unwrap_or_default();
        dirty_count = git_cmd_output(dir, &["status", "--porcelain"])
            .map(|s| s.lines().filter(|l| !l.is_empty()).count())
            .unwrap_or(0);
    }

    let remote_mismatch =
        !url.is_empty() && !remote_url.is_empty() && remote_url != url;

    let installed_path = custom_dir.join(&name);
    let installed_in_custom = installed_path.is_dir();
    let custom_outdated = if dir_exists && installed_in_custom {
        dirs_content_differs_skip_git(dir, &installed_path)
    } else {
        false
    };

    let list_state = packagelist_state_of(packagelist_text, &name);

    FeedStatusInfo {
        name,
        in_feeds_config,
        feed_type,
        url,
        config_revision,
        dir_exists,
        is_git,
        local_branch,
        local_commit,
        local_short,
        local_date,
        local_subject,
        remote_url,
        remote_mismatch,
        dirty_count,
        installed_in_custom,
        custom_outdated,
        list_state,
    }
}

pub fn check_feed_update(info: &FeedStatusInfo) -> FeedUpdateCheck {
    check_feed_update_with_env(info, None)
}

pub fn check_feed_update_at(root: &Path, info: &FeedStatusInfo) -> FeedUpdateCheck {
    let build_env = crate::shell_env::resolve_build_env_for_workspace(root, false);
    check_feed_update_with_env(info, Some(&build_env))
}

fn check_feed_update_with_env(
    info: &FeedStatusInfo,
    build_env: Option<&crate::shell_env::ResolvedBuildEnv>,
) -> FeedUpdateCheck {
    if !info.dir_exists {
        return FeedUpdateCheck::NotDownloaded;
    }
    if !info.is_git {
        return FeedUpdateCheck::Error("非 Git 目录，无法检查远端更新".into());
    }
    let url = if !info.url.is_empty() {
        info.url.as_str()
    } else if !info.remote_url.is_empty() {
        info.remote_url.as_str()
    } else {
        return FeedUpdateCheck::Error("未配置远程仓库地址".into());
    };

    if let Some(rev) = info.config_revision.as_deref() {
        if rev.len() == 40 && rev.chars().all(|c| c.is_ascii_hexdigit()) {
            return if info.local_commit.eq_ignore_ascii_case(rev) {
                FeedUpdateCheck::UpToDate {
                    commit_short: info.local_short.clone(),
                }
            } else {
                FeedUpdateCheck::UpdateAvailable {
                    local_short: info.local_short.clone(),
                    remote_short: rev.chars().take(7).collect(),
                    remote_commit: rev.to_string(),
                    target_ref: rev.to_string(),
                }
            };
        }
    }

    let query_ref = if let Some(rev) = info.config_revision.as_deref() {
        rev.to_string()
    } else if !info.local_branch.is_empty() && info.local_branch != "HEAD" {
        format!("refs/heads/{}", info.local_branch)
    } else {
        "HEAD".to_string()
    };

    let run_ls_remote = |target_ref: &str| {
        let mut cmd = process::Command::new("git");
        if let Some(env) = build_env {
            crate::shell_env::apply_build_env_to_command(&mut cmd, env);
        }
        cmd.args([
            "-c",
            "http.lowSpeedLimit=100",
            "-c",
            "http.lowSpeedTime=12",
            "ls-remote",
            url,
            target_ref,
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=10")
        .output()
    };

    let output = match run_ls_remote(&query_ref) {
        Ok(o) => o,
        Err(e) => return FeedUpdateCheck::Error(format!("执行 git ls-remote 失败: {e}")),
    };
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return FeedUpdateCheck::Error(if err.is_empty() {
            "连接远端仓库失败".into()
        } else {
            err.lines().next().unwrap_or(&err).to_string()
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut remote_commit = String::new();
    let mut matched_ref = query_ref.clone();
    for line in stdout.lines() {
        let mut cols = line.split_whitespace();
        if let (Some(sha), Some(rname)) = (cols.next(), cols.next()) {
            if rname == query_ref
                || rname == format!("refs/heads/{query_ref}")
                || rname == format!("refs/tags/{query_ref}")
                || remote_commit.is_empty()
            {
                remote_commit = sha.to_string();
                matched_ref = rname.to_string();
                if rname == format!("refs/heads/{query_ref}") || rname == query_ref {
                    break;
                }
            }
        }
    }

    if remote_commit.is_empty() {
        // Fallback to remote HEAD if branch wasn't found by exact ref
        let fallback = run_ls_remote("HEAD");
        if let Ok(o) = fallback {
            if o.status.success() {
                if let Some(sha) = String::from_utf8_lossy(&o.stdout)
                    .split_whitespace()
                    .next()
                {
                    remote_commit = sha.to_string();
                    matched_ref = "HEAD".to_string();
                }
            }
        }
    }

    if remote_commit.is_empty() {
        return FeedUpdateCheck::Error(format!("远端未找到分支/引用 '{}'", query_ref));
    }

    let remote_short: String = remote_commit.chars().take(7).collect();
    if info.local_commit == remote_commit {
        FeedUpdateCheck::UpToDate {
            commit_short: info.local_short.clone(),
        }
    } else {
        FeedUpdateCheck::UpdateAvailable {
            local_short: info.local_short.clone(),
            remote_short,
            remote_commit,
            target_ref: matched_ref
                .strip_prefix("refs/heads/")
                .unwrap_or(&matched_ref)
                .to_string(),
        }
    }
}

pub fn sync_single_feed_at(
    root: &Path,
    entry: &FeedEntry,
    mut on_line: impl FnMut(&str),
) -> Result<String> {
    let packages_dir = root.join(PACKAGES_DIR);
    fs::create_dir_all(&packages_dir).context("创建 packages 目录失败")?;
    let feed_dir = packages_dir.join(&entry.feed_name);

    if entry.feed_type != "src-git" {
        anyhow::bail!("GUI 暂仅支持 src-git 包源（当前类型：{}）", entry.feed_type);
    }

    let build_env = crate::shell_env::resolve_build_env_for_workspace(root, true);
    let run_git = |args: &[&str], dir: Option<&Path>| -> Result<(bool, String)> {
        let mut cmd = process::Command::new("git");
        crate::shell_env::apply_build_env_to_command(&mut cmd, &build_env);
        if let Some(d) = dir {
            cmd.arg("-C").arg(d);
        }
        cmd.args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=15");
        let out = cmd.output().with_context(|| format!("执行 git {:?} 失败", args))?;
        let mut text = String::from_utf8_lossy(&out.stdout).to_string();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), text))
    };

    if !feed_dir.exists() {
        on_line(&format!(">>> 正在克隆包源 {} ({}) ...", entry.feed_name, entry.base_url));
        let mut args: Vec<&str> = vec!["clone", "--depth", "1"];
        if let Some(ref rev) = entry.revision {
            args.push("--branch");
            args.push(rev.as_str());
        }
        let dir_s = feed_dir.to_string_lossy().to_string();
        args.push(entry.base_url.as_str());
        args.push(dir_s.as_str());
        let (ok, text) = run_git(&args, None)?;
        if !text.trim().is_empty() {
            on_line(text.trim_end());
        }
        if !ok {
            anyhow::bail!("克隆包源 {} 失败", entry.feed_name);
        }
        let short = git_cmd_output(&feed_dir, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
        on_line(&format!("成功：包源 {} 下载完成 ({})", entry.feed_name, short));
        return Ok(format!("{} 已下载 ({})", entry.feed_name, short));
    }

    on_line(&format!(">>> 正在更新包源 {} ...", entry.feed_name));
    if !entry.base_url.is_empty() {
        let cur_url = git_cmd_output(&feed_dir, &["remote", "get-url", "origin"]).unwrap_or_default();
        if cur_url != entry.base_url {
            on_line(&format!("警告：远程地址变更，更新 origin -> {}", entry.base_url));
            let (ok, text) = if cur_url.is_empty() {
                run_git(&["remote", "add", "origin", &entry.base_url], Some(&feed_dir))?
            } else {
                run_git(&["remote", "set-url", "origin", &entry.base_url], Some(&feed_dir))?
            };
            if !text.trim().is_empty() {
                on_line(text.trim_end());
            }
            if !ok {
                anyhow::bail!("更新 {} 远程地址失败", entry.feed_name);
            }
        }
    }

    let branch = detect_remote_branch(&feed_dir, entry.revision.as_deref())?;
    let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
    let (fetch_ok, fetch_out) = run_git(&["fetch", "--depth", "1", "origin", &refspec], Some(&feed_dir))?;
    if !fetch_out.trim().is_empty() {
        on_line(fetch_out.trim_end());
    }
    let fetched_branch_ref = if fetch_ok {
        true
    } else {
        // Might be a tag or raw commit SHA; try direct fetch
        let (fetch2_ok, fetch2_out) = run_git(&["fetch", "--depth", "1", "origin", &branch], Some(&feed_dir))?;
        if !fetch2_out.trim().is_empty() {
            on_line(fetch2_out.trim_end());
        }
        if !fetch2_ok {
            let (fetch3_ok, fetch3_out) = run_git(&["fetch", "origin", "--prune"], Some(&feed_dir))?;
            if !fetch3_out.trim().is_empty() {
                on_line(fetch3_out.trim_end());
            }
            if !fetch3_ok {
                anyhow::bail!("git fetch 失败: {}", entry.feed_name);
            }
        }
        false
    };

    if fetched_branch_ref {
        let reset_target = format!("origin/{branch}");
        let (co_ok, co_out) = run_git(&["checkout", "-B", &branch, &reset_target], Some(&feed_dir))?;
        if !co_out.trim().is_empty() {
            on_line(co_out.trim_end());
        }
        if !co_ok {
            anyhow::bail!("切换分支 {} 失败: {}", branch, entry.feed_name);
        }
    } else {
        let (fh_ok, fh_out) = run_git(&["checkout", "--force", "--detach", "FETCH_HEAD"], Some(&feed_dir))?;
        if !fh_out.trim().is_empty() {
            on_line(fh_out.trim_end());
        }
        if !fh_ok {
            let (rs_ok, rs_out) = run_git(&["reset", "--hard", "FETCH_HEAD"], Some(&feed_dir))?;
            if !rs_out.trim().is_empty() {
                on_line(rs_out.trim_end());
            }
            if !rs_ok {
                anyhow::bail!("git reset 失败: {}", entry.feed_name);
            }
        }
    }
    let short = git_cmd_output(&feed_dir, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    on_line(&format!("成功：包源 {} 已更新到 {}", entry.feed_name, short));
    Ok(format!("{} 已更新 ({})", entry.feed_name, short))
}

pub fn find_package_dir_at(root: &Path, package_name: &str) -> Result<Option<PathBuf>> {
    let packages_dir = root.join(PACKAGES_DIR);
    if !packages_dir.exists() {
        return Ok(None);
    }
    if package_name.starts_with("package/") {
        let rel = package_name.trim_start_matches("package/");
        let candidate = packages_dir.join(rel);
        if candidate.is_dir() {
            return Ok(Some(candidate));
        }
        return Ok(None);
    }
    if package_name.contains('/') {
        let candidate = packages_dir.join(package_name);
        if candidate.is_dir() {
            return Ok(Some(candidate));
        }
        return Ok(None);
    }
    let direct = packages_dir.join(package_name);
    if direct.is_dir() {
        return Ok(Some(direct));
    }
    let mut matches: Vec<(usize, usize, PathBuf)> = Vec::new();
    for entry in WalkDir::new(&packages_dir)
        .min_depth(1)
        .max_depth(8)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_dir())
    {
        if entry.file_name() == package_name {
            let path = entry.path().to_path_buf();
            if let Ok(rel) = path.strip_prefix(&packages_dir) {
                matches.push((rel.components().count(), entry.depth(), path));
            }
        }
    }
    if matches.is_empty() {
        return Ok(None);
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    Ok(Some(matches[0].2.clone()))
}

fn copy_dir_skip_git(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).context("创建目标目录失败")?;
    for entry in fs::read_dir(src).context("读取源目录失败")? {
        let entry = entry.context("遍历源目录失败")?;
        if entry.file_name() == ".git" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ft = entry.file_type().context("读取文件类型失败")?;
        if ft.is_dir() {
            copy_dir_skip_git(&src_path, &dst_path)?;
        } else if ft.is_symlink() {
            let target = fs::read_link(&src_path).context("读取软链接失败")?;
            let _ = fs::remove_file(&dst_path);
            std::os::unix::fs::symlink(&target, &dst_path).context("创建软链接失败")?;
        } else {
            fs::copy(&src_path, &dst_path).context("复制文件失败")?;
        }
    }
    Ok(())
}

pub fn install_package_to_custom(root: &Path, owbm_target: &str, pkg: &str) -> Result<String> {
    let src_dir = root.join(crate::constants::SRCS_DIR).join(owbm_target);
    if !src_dir.is_dir() {
        anyhow::bail!("目标源码目录 '{}' 不存在", src_dir.display());
    }
    let Some(src_path) = find_package_dir_at(root, pkg)? else {
        anyhow::bail!("在 packages/ 中未找到软件包 '{}'", pkg);
    };
    let dest_name = Path::new(pkg)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(pkg);
    if dest_name.is_empty() || dest_name == "." || dest_name == ".." {
        anyhow::bail!("无效的软件包名：{}", pkg);
    }
    let custom_dir = src_dir.join("package").join("custom");
    fs::create_dir_all(&custom_dir).context("创建 package/custom 目录失败")?;
    let dest_path = custom_dir.join(dest_name);
    if dest_path.exists() {
        fs::remove_dir_all(&dest_path)
            .with_context(|| format!("清理旧包 {} 失败", dest_path.display()))?;
    }
    copy_dir_skip_git(&src_path, &dest_path)?;
    Ok(format!("已安装 {} -> {}", dest_name, dest_path.display()))
}

pub fn remove_custom_package(root: &Path, owbm_target: &str, name: &str) -> Result<()> {
    if name.is_empty() || name.contains('/') || name.contains("..") {
        anyhow::bail!("无效包名：{}", name);
    }
    let target = root
        .join(crate::constants::SRCS_DIR)
        .join(owbm_target)
        .join("package")
        .join("custom")
        .join(name);
    if !target.exists() {
        anyhow::bail!("{} 不存在", target.display());
    }
    fs::remove_dir_all(&target).with_context(|| format!("删除 {} 失败", target.display()))?;
    Ok(())
}

pub fn list_installed_custom_packages(
    root: &Path,
    owbm_target: &str,
    packagelist_text: &str,
) -> Vec<InstalledCustomPkg> {
    let custom_dir = root
        .join(crate::constants::SRCS_DIR)
        .join(owbm_target)
        .join("package")
        .join("custom");
    let Ok(rd) = fs::read_dir(&custom_dir) else {
        return Vec::new();
    };
    let packages_root = root.join(PACKAGES_DIR);
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let (mtime_secs, file_count) = dir_latest_mtime_and_count(&path);
        let source_path = find_package_dir_at(root, &name).ok().flatten();
        let outdated = source_path
            .as_ref()
            .map(|sp| dirs_content_differs_skip_git(sp, &path))
            .unwrap_or(false);
        let source_in_packages = source_path.map(|sp| {
            sp.strip_prefix(&packages_root)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| sp.display().to_string())
        });
        let list_state = packagelist_state_of(packagelist_text, &name);
        out.push(InstalledCustomPkg {
            name,
            path,
            file_count,
            mtime_secs,
            source_in_packages,
            outdated,
            list_state,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;

    #[test]
    fn test_read_packagelist_skips_comments_and_blanks() {
        let dir = temp_dir_for_test("pl-read");
        let p = dir.join("packagelist.txt");
        std::fs::write(&p, "# note\nmwan3\n\nluci-app-mwan3\n").unwrap();
        assert_eq!(read_packagelist(&p).unwrap(), vec!["mwan3".to_string(), "luci-app-mwan3".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
    
    #[test]
    fn test_append_packagelist_dedupes() {
        let dir = temp_dir_for_test("pl-append");
        let p = dir.join("packagelist.txt");
        std::fs::write(&p, "mwan3\n").unwrap();
        let added = append_packagelist(&p, &["mwan3".to_string(), "openclash".to_string()]).unwrap();
        assert_eq!(added, 1);
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.matches("mwan3").count(), 1);
        assert!(text.contains("openclash"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_sync_check_reports_missing() {
        let dir = temp_dir_for_test("sync-missing");
        let pl = dir.join("packagelist.txt");
        std::fs::write(&pl, "definitely-not-a-real-package-xyz\n").unwrap();
        let missing = sync_check(&dir, &pl).unwrap();
        assert_eq!(missing, vec!["definitely-not-a-real-package-xyz".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_packagelist_parse_and_toggle() {
        let text = "# 说明注释\n# qmodem\nopenclash\n# netpath/openwrt\n";
        let entries = parse_packagelist_entries(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, "qmodem");
        assert!(!entries[0].enabled);
        assert_eq!(entries[1].name, "openclash");
        assert!(entries[1].enabled);
        assert_eq!(entries[2].name, "netpath/openwrt");
        assert!(!entries[2].enabled);

        let toggled = toggle_packagelist_line(text, entries[0].line_idx);
        assert_eq!(packagelist_state_of(&toggled, "qmodem"), PackageListState::Enabled);
        let toggled2 = set_package_in_packagelist(&toggled, "openclash", false);
        assert_eq!(packagelist_state_of(&toggled2, "openclash"), PackageListState::Commented);
        let added = set_package_in_packagelist(&toggled2, "honk", true);
        assert_eq!(packagelist_state_of(&added, "honk"), PackageListState::Enabled);
    }

    #[test]
    fn test_git_feed_check_update_sync_and_install() {
        let dir = temp_dir_for_test("feed-git-e2e");
        let remote = dir.join("remote-repo");
        let work = dir.join("work-repo");
        let ws = dir.join("ws");
        fs::create_dir_all(ws.join("srcs/demo/package")).unwrap();

        let git = |cwd: &Path, args: &[&str]| {
            let st = process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(args)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(st.success(), "git {:?} failed", args);
        };

        fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "--bare"]);
        fs::create_dir_all(&work).unwrap();
        git(&work, &["init"]);
        git(&work, &["checkout", "-b", "main"]);
        fs::write(work.join("Makefile"), "PKG_NAME:=demo-pkg\nPKG_VERSION:=1.0\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "v1"]);
        git(&work, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&work, &["push", "-u", "origin", "main"]);

        append_feed_entry_at(&ws, "src-git", "demo-pkg", remote.to_str().unwrap(), Some("main")).unwrap();
        let feeds = scan_package_feeds(&ws, "demo", "demo-pkg\n");
        assert_eq!(feeds.len(), 1);
        assert!(!feeds[0].dir_exists);
        assert_eq!(check_feed_update(&feeds[0]), FeedUpdateCheck::NotDownloaded);

        // Clone via sync_single_feed_at
        let entries = parse_feed_entries_at(&ws).unwrap();
        sync_single_feed_at(&ws, &entries[0], |_| {}).unwrap();
        let feeds = scan_package_feeds(&ws, "demo", "demo-pkg\n");
        assert!(feeds[0].dir_exists);
        assert!(matches!(check_feed_update(&feeds[0]), FeedUpdateCheck::UpToDate { .. }));

        // Push a new commit upstream -> check_feed_update detects UpdateAvailable!
        fs::write(work.join("Makefile"), "PKG_NAME:=demo-pkg\nPKG_VERSION:=2.0\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "v2"]);
        git(&work, &["push", "origin", "main"]);
        assert!(matches!(check_feed_update(&feeds[0]), FeedUpdateCheck::UpdateAvailable { .. }));

        // Update and verify UpToDate
        sync_single_feed_at(&ws, &entries[0], |_| {}).unwrap();
        let feeds = scan_package_feeds(&ws, "demo", "demo-pkg\n");
        assert!(matches!(check_feed_update(&feeds[0]), FeedUpdateCheck::UpToDate { .. }));

        // Install to custom/ and verify .git is not copied
        install_package_to_custom(&ws, "demo", "demo-pkg").unwrap();
        assert!(ws.join("srcs/demo/package/custom/demo-pkg/Makefile").is_file());
        assert!(!ws.join("srcs/demo/package/custom/demo-pkg/.git").exists());
        let installed = list_installed_custom_packages(&ws, "demo", "demo-pkg\n");
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].name, "demo-pkg");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_subpath_toggle_nested_sync_check_and_content_diff() {
        // 1. Sub-path toggle preserves netpath/openwrt instead of appending duplicate "netpath"
        let text = "# netpath/openwrt\nopenclash\n";
        let enabled = set_package_in_packagelist(text, "netpath", true);
        assert!(enabled.lines().any(|l| l.trim() == "netpath/openwrt"));
        assert!(!enabled.lines().any(|l| l.trim() == "netpath"));
        let disabled = set_package_in_packagelist(&enabled, "netpath", false);
        assert!(disabled.lines().any(|l| l.trim() == "# netpath/openwrt"));

        // 2. Nested package inside multi-package repo is found by sync_check_for_target
        let ws = temp_dir_for_test("nested-sync-check");
        fs::create_dir_all(ws.join("packages/small/v2ray-geodata")).unwrap();
        fs::write(ws.join("packages/small/v2ray-geodata/Makefile"), "PKG:=v2ray\n").unwrap();
        let pl = ws.join("packagelist.txt");
        fs::write(&pl, "v2ray-geodata\nnonexistent-pkg\n").unwrap();
        let missing = sync_check_for_target(&ws, Some("immortal"), &pl).unwrap();
        assert_eq!(missing, vec!["nonexistent-pkg".to_string()]);

        // 3. Content diff ignores .git and detects actual file changes (not false mtime noise)
        let src = ws.join("packages/demo");
        let dst = ws.join("srcs/immortal/package/custom/demo");
        fs::create_dir_all(src.join(".git")).unwrap();
        fs::write(src.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(src.join("Makefile"), "PKG_VERSION:=1\n").unwrap();
        copy_dir_skip_git(&src, &dst).unwrap();
        assert!(!dirs_content_differs_skip_git(&src, &dst));

        fs::write(src.join("Makefile"), "PKG_VERSION:=2\n").unwrap();
        assert!(dirs_content_differs_skip_git(&src, &dst));

        // 4. remove_feed_entry_at removes only matching src-git entry cleanly
        append_feed_entry_at(&ws, "src-git", "demo", "https://example.com/demo.git", Some("main")).unwrap();
        append_feed_entry_at(&ws, "src-git", "keep", "https://example.com/keep.git", None).unwrap();
        assert!(remove_feed_entry_at(&ws, "demo").unwrap());
        let left = parse_feed_entries_at(&ws).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].feed_name, "keep");

        let _ = fs::remove_dir_all(&ws);
    }

    // OWBM_TEST_APPEND_POINT
}

