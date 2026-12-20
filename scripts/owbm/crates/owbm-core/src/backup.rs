use anyhow::{Context, Result};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::{get_current_owrt_target_at, get_current_target_at, set_owrt_target_in};
use crate::constants::{CONFIG_FILE, PACKAGES_DIR, SRCS_DIR, TARGETS_DIR};
use crate::owrt::{
    archive_config, detect_from_config, detect_from_config_anywhere, scan_owrt_targets, OwrtTarget,
};
use crate::packages::ensure_feed_config_file_at;
use crate::pipeline::{
    ensure_script_executable, heal_stale_wsl_drvfs_mounts, normalize_script_newlines,
    PIPELINES_FILE,
};
use crate::targets::{
    copy_dir_all, select_source_target_at, validate_target_name, ExportManifest,
};

const TMP_IMPORT_DIR: &str = ".owbm/tmp-import";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupArchiveFormat {
    Directory,
    Zip,
    TarGz,
}

impl BackupArchiveFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            BackupArchiveFormat::Directory => "directory",
            BackupArchiveFormat::Zip => "zip",
            BackupArchiveFormat::TarGz => "tar.gz",
        }
    }

    pub fn from_name(name: &str) -> Self {
        let lower = name.trim().to_ascii_lowercase();
        if lower.ends_with(".zip") || lower == "zip" {
            BackupArchiveFormat::Zip
        } else if lower.ends_with(".tar.gz")
            || lower.ends_with(".tgz")
            || lower == "tar.gz"
            || lower == "tgz"
        {
            BackupArchiveFormat::TarGz
        } else {
            BackupArchiveFormat::Directory
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedsConflictMode {
    Merge,
    Overwrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetConflictMode {
    Overwrite,
    Merge,
    Skip,
}

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub targets: Option<Vec<String>>,
    pub import_feeds: bool,
    pub feeds_mode: FeedsConflictMode,
    pub target_conflict: TargetConflictMode,
    pub select_target: Option<String>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            targets: None,
            import_feeds: true,
            feeds_mode: FeedsConflictMode::Overwrite,
            target_conflict: TargetConflictMode::Overwrite,
            select_target: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportTargetPreview {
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

#[derive(Clone, Debug)]
pub struct ImportPreview {
    pub version: u32,
    pub source_kind: String,
    pub resolved_path: String,
    pub upload_id: Option<String>,
    pub has_feeds_config: bool,
    pub feeds_count: usize,
    pub new_feeds_count: usize,
    pub feeds_differs: bool,
    pub targets: Vec<ExportTargetPreview>,
}

#[derive(Clone, Debug)]
pub struct ImportSummary {
    pub version: u32,
    pub package_config: String,
    pub imported_targets: Vec<String>,
    pub skipped_targets: Vec<String>,
    pub feeds_imported: bool,
    pub feeds_added_count: usize,
    pub normalized_scripts: usize,
    pub selected_target: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct DotConfigPreview {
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

#[derive(Clone, Debug)]
pub struct ImportDotConfigOutcome {
    pub owbm_target: String,
    pub platform: String,
    pub applied_to_src: bool,
    pub saved_archive: bool,
    pub message: String,
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("owbm-{prefix}-{pid}-{nanos}"));
        fs::create_dir_all(&dir)
            .with_context(|| format!("创建临时目录 '{}' 失败", dir.display()))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Convert Windows paths (`B:\backup\owbm`, `C:/foo/bar.zip`) or WSL UNC paths
/// (`\\wsl.localhost\openwrt\home\ikun\...`, `\\wsl$\openwrt\...`) into Linux paths.
pub fn normalize_host_path(raw: &str) -> PathBuf {
    let mut s = raw.trim();
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        if s.len() >= 2 {
            s = &s[1..s.len() - 1];
        }
    }
    let s = s.trim();

    // \\wsl.localhost\<distro>\... or \\wsl$\<distro>\...
    for prefix in [r"\\wsl.localhost\", r"\\wsl$\", "//wsl.localhost/", "//wsl$/"] {
        if s.len() > prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
            let rest = s[prefix.len()..].replace('\\', "/");
            if let Some((_, linux_tail)) = rest.split_once('/') {
                return PathBuf::from(format!("/{}", linux_tail.trim_start_matches('/')));
            }
            return PathBuf::from("/");
        }
    }

    // Drive letter path: C:\... or C:/... or C:
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let tail = if bytes.len() > 2 {
            s[2..].replace('\\', "/")
        } else {
            String::new()
        };
        let tail = tail.trim_start_matches('/');
        if tail.is_empty() {
            return PathBuf::from(format!("/mnt/{drive}"));
        }
        return PathBuf::from(format!("/mnt/{drive}/{tail}"));
    }

    PathBuf::from(s)
}

pub fn resolve_host_path(root: &Path, raw: &str) -> PathBuf {
    let normalized = normalize_host_path(raw);
    if normalized.starts_with("/mnt") {
        let _ = heal_stale_wsl_drvfs_mounts();
    }
    if normalized.is_absolute() {
        normalized
    } else {
        root.join(normalized)
    }
}

fn ensure_safe_rel_path(rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel);
    if p.is_absolute() {
        anyhow::bail!("清单中的路径不能为绝对路径: '{}'", rel);
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            anyhow::bail!("清单中包含不安全的路径跳转: '{}'", rel);
        }
    }
    Ok(p.to_path_buf())
}

fn validate_archive_entry_name(entry: &str) -> Result<()> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        anyhow::bail!("压缩包包含绝对路径条目，已拒绝解压: '{}'", trimmed);
    }
    let normalized = trimmed.replace('\\', "/");
    for seg in normalized.split('/') {
        if seg == ".." {
            anyhow::bail!("压缩包包含路径穿越条目 (..)，已拒绝解压: '{}'", trimmed);
        }
    }
    Ok(())
}

fn extract_archive_safely(archive_path: &Path, format: BackupArchiveFormat, dest: &Path) -> Result<()> {
    match format {
        BackupArchiveFormat::Zip => {
            let list = Command::new("unzip")
                .args(["-Z1"])
                .arg(archive_path)
                .stdin(Stdio::null())
                .output()
                .context("调用 unzip 检查压缩包内容失败（请确认已安装 unzip）")?;
            if !list.status.success() {
                let err = String::from_utf8_lossy(&list.stderr);
                anyhow::bail!("无法读取 ZIP 压缩包 '{}': {}", archive_path.display(), err.trim());
            }
            for line in String::from_utf8_lossy(&list.stdout).lines() {
                validate_archive_entry_name(line)?;
            }
            let out = Command::new("unzip")
                .args(["-q", "-o"])
                .arg(archive_path)
                .arg("-d")
                .arg(dest)
                .stdin(Stdio::null())
                .output()
                .context("解压 ZIP 压缩包失败")?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!("解压 ZIP 失败: {}", err.trim());
            }
            Ok(())
        }
        BackupArchiveFormat::TarGz => {
            let list = Command::new("tar")
                .args(["-tzf"])
                .arg(archive_path)
                .stdin(Stdio::null())
                .output()
                .context("调用 tar 检查压缩包内容失败")?;
            if !list.status.success() {
                let err = String::from_utf8_lossy(&list.stderr);
                anyhow::bail!(
                    "无法读取 tar.gz 压缩包 '{}': {}",
                    archive_path.display(),
                    err.trim()
                );
            }
            for line in String::from_utf8_lossy(&list.stdout).lines() {
                validate_archive_entry_name(line)?;
            }
            let out = Command::new("tar")
                .args(["-xzf"])
                .arg(archive_path)
                .arg("-C")
                .arg(dest)
                .stdin(Stdio::null())
                .output()
                .context("解压 tar.gz 压缩包失败")?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!("解压 tar.gz 失败: {}", err.trim());
            }
            Ok(())
        }
        BackupArchiveFormat::Directory => Ok(()),
    }
}

fn find_manifest_root(extracted_dir: &Path) -> Result<PathBuf> {
    if extracted_dir.join("manifest.json").is_file() {
        return Ok(extracted_dir.to_path_buf());
    }
    // Common case: user zipped the folder itself -> <root>/<folder>/manifest.json
    let mut subdirs = Vec::new();
    for entry in fs::read_dir(extracted_dir).context("扫描解压目录失败")? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || name_str == "__MACOSX" {
            continue;
        }
        if entry.path().is_dir() {
            subdirs.push(entry.path());
        }
    }
    if subdirs.len() == 1 && subdirs[0].join("manifest.json").is_file() {
        return Ok(subdirs.remove(0));
    }
    anyhow::bail!(
        "在 '{}' 中未找到 manifest.json（请确认这是由 owbm export 导出的配置目录或压缩包）",
        extracted_dir.display()
    );
}

struct ResolvedImportSource {
    manifest_root: PathBuf,
    source_kind: BackupArchiveFormat,
    _temp_guard: Option<TempDirGuard>,
}

fn open_import_source(path: &Path) -> Result<ResolvedImportSource> {
    if !path.exists() {
        anyhow::bail!("导入路径 '{}' 不存在", path.display());
    }
    if path.is_file() {
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("manifest.json"))
        {
            let parent = path
                .parent()
                .ok_or_else(|| anyhow::anyhow!("无法确定 manifest.json 所在目录"))?;
            return Ok(ResolvedImportSource {
                manifest_root: parent.to_path_buf(),
                source_kind: BackupArchiveFormat::Directory,
                _temp_guard: None,
            });
        }
        let fmt = BackupArchiveFormat::from_name(&path.to_string_lossy());
        if fmt == BackupArchiveFormat::Directory {
            anyhow::bail!(
                "不支持的导入文件格式 '{}'（支持目录、manifest.json、.zip、.tar.gz、.tgz）",
                path.display()
            );
        }
        let guard = TempDirGuard::create("import-extract")?;
        extract_archive_safely(path, fmt, guard.path())?;
        let manifest_root = find_manifest_root(guard.path())?;
        return Ok(ResolvedImportSource {
            manifest_root,
            source_kind: fmt,
            _temp_guard: Some(guard),
        });
    }

    let manifest_root = find_manifest_root(path)?;
    Ok(ResolvedImportSource {
        manifest_root,
        source_kind: BackupArchiveFormat::Directory,
        _temp_guard: None,
    })
}

fn export_into_directory(root: &Path, export_root: &Path) -> Result<ExportManifest> {
    fs::create_dir_all(export_root)
        .with_context(|| format!("创建导出目录 '{}' 失败", export_root.display()))?;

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

    // Only clean previously exported subtrees instead of wiping unrelated files in export_root
    let export_targets_dir = export_root.join("targets");
    if export_targets_dir.exists() {
        fs::remove_dir_all(&export_targets_dir).context("清理旧 targets 导出目录失败")?;
    }
    let packages_dir = export_root.join("packages");
    fs::create_dir_all(&packages_dir).context("创建 packages 导出目录失败")?;
    fs::copy(&package_src, packages_dir.join("feeds.config")).with_context(|| {
        format!(
            "复制 '{}' 到 '{}' 失败",
            package_src.display(),
            packages_dir.join("feeds.config").display()
        )
    })?;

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

fn pack_directory_to_archive(src_dir: &Path, dest_file: &Path, format: BackupArchiveFormat) -> Result<()> {
    if let Some(parent) = dest_file.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建输出目录 '{}' 失败", parent.display()))?;
        }
    }
    let tmp_out = TempDirGuard::create("export-pack")?;
    let staged_file = match format {
        BackupArchiveFormat::Zip => tmp_out.path().join("export.zip"),
        BackupArchiveFormat::TarGz => tmp_out.path().join("export.tar.gz"),
        BackupArchiveFormat::Directory => anyhow::bail!("目录格式无需打包"),
    };

    match format {
        BackupArchiveFormat::Zip => {
            let out = Command::new("zip")
                .args(["-q", "-r"])
                .arg(&staged_file)
                .arg(".")
                .current_dir(src_dir)
                .stdin(Stdio::null())
                .output()
                .context("调用 zip 打包失败（请确认已安装 zip）")?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!("创建 ZIP 压缩包失败: {}", err.trim());
            }
        }
        BackupArchiveFormat::TarGz => {
            let out = Command::new("tar")
                .args(["-czf"])
                .arg(&staged_file)
                .arg("-C")
                .arg(src_dir)
                .arg(".")
                .stdin(Stdio::null())
                .output()
                .context("调用 tar 打包失败")?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                anyhow::bail!("创建 tar.gz 压缩包失败: {}", err.trim());
            }
        }
        BackupArchiveFormat::Directory => unreachable!(),
    }

    fs::copy(&staged_file, dest_file).with_context(|| {
        format!(
            "写入导出压缩包 '{}' 失败",
            dest_file.display()
        )
    })?;
    Ok(())
}

/// Export workspace config to either a directory, `.zip`, or `.tar.gz`/`.tgz`
/// (supports Windows paths like `B:\backup\owbm.zip` and WSL UNC paths).
pub fn export_backup_at(root: &Path, raw_output: &str) -> Result<(PathBuf, ExportManifest)> {
    let dest = resolve_host_path(root, raw_output);
    let fmt = BackupArchiveFormat::from_name(&dest.to_string_lossy());
    match fmt {
        BackupArchiveFormat::Directory => {
            if dest.exists() && dest.is_file() {
                anyhow::bail!("导出路径 '{}' 是已存在的文件（如需导出压缩包请以 .zip 或 .tar.gz 结尾）", dest.display());
            }
            let manifest = export_into_directory(root, &dest)?;
            Ok((dest, manifest))
        }
        BackupArchiveFormat::Zip | BackupArchiveFormat::TarGz => {
            let staging = TempDirGuard::create("export-stage")?;
            let manifest = export_into_directory(root, staging.path())?;
            pack_directory_to_archive(staging.path(), &dest, fmt)?;
            Ok((dest, manifest))
        }
    }
}

pub fn export_backup_to_archive_bytes(
    root: &Path,
    format: BackupArchiveFormat,
) -> Result<(Vec<u8>, ExportManifest)> {
    let fmt = match format {
        BackupArchiveFormat::Directory => BackupArchiveFormat::Zip,
        other => other,
    };
    let staging = TempDirGuard::create("export-bytes")?;
    let content_dir = staging.path().join("content");
    let manifest = export_into_directory(root, &content_dir)?;
    let archive_file = staging.path().join(match fmt {
        BackupArchiveFormat::Zip => "owbm-backup.zip",
        BackupArchiveFormat::TarGz => "owbm-backup.tar.gz",
        BackupArchiveFormat::Directory => unreachable!(),
    });
    pack_directory_to_archive(&content_dir, &archive_file, fmt)?;
    let bytes = fs::read(&archive_file).context("读取打包后的压缩包失败")?;
    Ok((bytes, manifest))
}

fn parse_feed_names(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in content.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(kind) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let Some(_url) = parts.next() else { continue };
        if matches!(kind, "src-git" | "src-git-full" | "src-link" | "src-cpy") {
            out.push((name.to_string(), raw.trim_end_matches('\r').to_string()));
        }
    }
    out
}

fn merge_feeds_config_text(existing: &str, incoming: &str) -> (String, usize) {
    let existing_norm = normalize_script_newlines(existing);
    let existing_names: HashSet<String> = parse_feed_names(&existing_norm)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    let incoming_entries = parse_feed_names(incoming);
    let mut additions = Vec::new();
    let mut seen_add = HashSet::new();
    for (name, line) in incoming_entries {
        if !existing_names.contains(&name) && seen_add.insert(name) {
            additions.push(line);
        }
    }
    if additions.is_empty() {
        return (existing_norm, 0);
    }
    let mut merged = existing_norm;
    if !merged.is_empty() && !merged.ends_with('\n') {
        merged.push('\n');
    }
    merged.push_str("\n# 以下包源由 owbm import 合并导入\n");
    for line in &additions {
        merged.push_str(line);
        merged.push('\n');
    }
    (merged, additions.len())
}

fn inspect_target_dir(target_dir: &Path, name: &str, exists_locally: bool) -> ExportTargetPreview {
    let source_cfg = target_dir
        .join("source.json")
        .is_file()
        .then(|| {
            fs::read_to_string(target_dir.join("source.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<crate::constants::SourceConfig>(&s).ok())
        })
        .flatten();

    let mut archived_platforms = Vec::new();
    if let Ok(rd) = fs::read_dir(target_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().to_string();
            if matches!(dir_name.as_str(), "custom" | "patches" | "resource" | "resources") {
                continue;
            }
            if p.join(CONFIG_FILE).is_file() {
                // Convert `mediatek_filogic` -> `mediatek/filogic` when single underscore, else keep as-is
                let label = if let Some((b, s)) = dir_name.split_once('_') {
                    if b == "x86" && s == "64" {
                        "x86/64".to_string()
                    } else {
                        format!("{b}/{s}")
                    }
                } else {
                    dir_name
                };
                archived_platforms.push(label);
            }
        }
    }
    archived_platforms.sort();

    let mut custom_scripts = Vec::new();
    let custom_dir = target_dir.join("custom");
    if let Ok(rd) = fs::read_dir(&custom_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                    if !fname.starts_with('.') {
                        custom_scripts.push(fname.to_string());
                    }
                }
            }
        }
    }
    custom_scripts.sort();

    let patch_count = walkdir::WalkDir::new(target_dir.join("patches"))
        .max_depth(3)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_type().is_file()
                && e.path()
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("patch") || x.eq_ignore_ascii_case("diff"))
        })
        .count();

    let has_pipelines = target_dir.join(PIPELINES_FILE).is_file();

    ExportTargetPreview {
        name: name.to_string(),
        exists_locally,
        has_source_json: source_cfg.is_some(),
        source_url: source_cfg.as_ref().map(|c| c.url.clone()).unwrap_or_default(),
        source_revision: source_cfg
            .as_ref()
            .map(|c| c.revision.clone())
            .unwrap_or_default(),
        archived_platforms,
        custom_scripts,
        has_pipelines,
        patch_count,
    }
}

pub fn preview_import_from_path(root: &Path, raw_input: &str) -> Result<ImportPreview> {
    let resolved = resolve_host_path(root, raw_input);
    let src = open_import_source(&resolved)?;
    build_import_preview(root, &src, resolved.display().to_string(), None)
}

fn build_import_preview(
    root: &Path,
    src: &ResolvedImportSource,
    resolved_path: String,
    upload_id: Option<String>,
) -> Result<ImportPreview> {
    let manifest_path = src.manifest_root.join("manifest.json");
    let manifest: ExportManifest = serde_json::from_str(
        &fs::read_to_string(&manifest_path).context("读取 manifest.json 失败")?,
    )
    .context("解析 manifest.json 失败")?;

    let pkg_rel = ensure_safe_rel_path(&manifest.package_config)?;
    let pkg_src = src.manifest_root.join(&pkg_rel);
    let has_feeds_config = pkg_src.is_file();
    let incoming_feeds = if has_feeds_config {
        normalize_script_newlines(&fs::read_to_string(&pkg_src).unwrap_or_default())
    } else {
        String::new()
    };
    let incoming_entries = parse_feed_names(&incoming_feeds);
    let local_feeds_path = root.join(PACKAGES_DIR).join("feeds.config");
    let local_feeds = if local_feeds_path.is_file() {
        normalize_script_newlines(&fs::read_to_string(&local_feeds_path).unwrap_or_default())
    } else {
        String::new()
    };
    let local_names: HashSet<String> = parse_feed_names(&local_feeds)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    let new_feeds_count = incoming_entries
        .iter()
        .filter(|(n, _)| !local_names.contains(n))
        .count();
    let feeds_differs = has_feeds_config && incoming_feeds.trim() != local_feeds.trim();

    let import_targets_dir = src.manifest_root.join("targets");
    let local_targets_dir = root.join(TARGETS_DIR);
    let mut target_previews = Vec::new();
    for tname in &manifest.targets {
        let valid_name = validate_target_name(tname)?;
        let tdir = import_targets_dir.join(valid_name);
        if !tdir.is_dir() {
            continue;
        }
        let exists_locally = local_targets_dir.join(valid_name).exists();
        target_previews.push(inspect_target_dir(&tdir, valid_name, exists_locally));
    }

    Ok(ImportPreview {
        version: manifest.version,
        source_kind: src.source_kind.as_str().to_string(),
        resolved_path,
        upload_id,
        has_feeds_config,
        feeds_count: incoming_entries.len(),
        new_feeds_count,
        feeds_differs,
        targets: target_previews,
    })
}

fn sanitize_imported_target_dir(target_dir: &Path) -> usize {
    let mut script_count = 0usize;
    let custom_dir = target_dir.join("custom");
    if let Ok(rd) = fs::read_dir(&custom_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Ok(text) = fs::read_to_string(&p) {
                    if text.contains('\r') {
                        let _ = fs::write(&p, normalize_script_newlines(&text));
                    }
                }
                ensure_script_executable(&p);
                script_count += 1;
            }
        }
    }

    // Normalize line endings on text metadata / .config / packagelist files
    for entry in walkdir::WalkDir::new(target_dir)
        .max_depth(3)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if matches!(
            name.as_ref(),
            ".config" | "packagelist.txt" | "source.json" | "pipelines.json"
        ) || name.ends_with(".patch")
            || name.ends_with(".diff")
        {
            if let Ok(text) = fs::read_to_string(entry.path()) {
                if text.contains('\r') {
                    let _ = fs::write(entry.path(), normalize_script_newlines(&text));
                }
            }
        }
    }
    script_count
}

fn merge_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).with_context(|| format!("创建目录 '{}' 失败", dst.display()))?;
    for entry in fs::read_dir(src).with_context(|| format!("读取 '{}' 失败", src.display()))? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            merge_dir_all(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path).with_context(|| {
                format!("复制 '{}' 到 '{}' 失败", src_path.display(), dst_path.display())
            })?;
        }
    }
    Ok(())
}

pub fn import_backup_with_options(
    root: &Path,
    raw_input: &str,
    opts: &ImportOptions,
) -> Result<ImportSummary> {
    let resolved = resolve_host_path(root, raw_input);
    let src = open_import_source(&resolved)?;
    import_from_resolved_source(root, &src, opts)
}

fn import_from_resolved_source(
    root: &Path,
    src: &ResolvedImportSource,
    opts: &ImportOptions,
) -> Result<ImportSummary> {
    let manifest_path = src.manifest_root.join("manifest.json");
    let manifest: ExportManifest = serde_json::from_str(
        &fs::read_to_string(&manifest_path).context("读取导出清单失败")?,
    )
    .context("解析导出清单失败")?;

    let mut feeds_imported = false;
    let mut feeds_added_count = 0usize;

    if opts.import_feeds {
        let pkg_rel = ensure_safe_rel_path(&manifest.package_config)?;
        let package_src = src.manifest_root.join(&pkg_rel);
        if !package_src.is_file() {
            anyhow::bail!("导入目录中缺少包源配置文件 '{}'", package_src.display());
        }
        let incoming_raw =
            fs::read_to_string(&package_src).context("读取导入包源配置 feeds.config 失败")?;
        let incoming_clean = normalize_script_newlines(&incoming_raw);

        let package_dst = root.join(PACKAGES_DIR).join("feeds.config");
        if let Some(parent) = package_dst.parent() {
            fs::create_dir_all(parent).context("创建 packages 目录失败")?;
        }

        match opts.feeds_mode {
            FeedsConflictMode::Overwrite => {
                feeds_added_count = parse_feed_names(&incoming_clean).len();
                fs::write(&package_dst, incoming_clean)
                    .with_context(|| format!("写入 '{}' 失败", package_dst.display()))?;
                feeds_imported = true;
            }
            FeedsConflictMode::Merge => {
                if package_dst.is_file() {
                    let existing = fs::read_to_string(&package_dst).unwrap_or_default();
                    let (merged, added) = merge_feeds_config_text(&existing, &incoming_clean);
                    feeds_added_count = added;
                    if added > 0 {
                        fs::write(&package_dst, merged)
                            .with_context(|| format!("合并写入 '{}' 失败", package_dst.display()))?;
                    }
                    feeds_imported = true;
                } else {
                    feeds_added_count = parse_feed_names(&incoming_clean).len();
                    fs::write(&package_dst, incoming_clean)
                        .with_context(|| format!("写入 '{}' 失败", package_dst.display()))?;
                    feeds_imported = true;
                }
            }
        }
    }

    let selected_set: Option<HashSet<String>> = opts
        .targets
        .as_ref()
        .map(|list| list.iter().map(|s| s.trim().to_string()).collect());

    let target_root = root.join(TARGETS_DIR);
    let import_targets_dir = src.manifest_root.join("targets");
    let mut imported_targets = Vec::new();
    let mut skipped_targets = Vec::new();
    let mut normalized_scripts = 0usize;

    if import_targets_dir.is_dir() {
        for raw_name in &manifest.targets {
            let target_name = validate_target_name(raw_name)?.to_string();
            if target_name == "default" {
                continue;
            }
            if let Some(ref allow) = selected_set {
                if !allow.contains(&target_name) {
                    skipped_targets.push(target_name);
                    continue;
                }
            }
            let src_dir = import_targets_dir.join(&target_name);
            if !src_dir.is_dir() {
                skipped_targets.push(target_name);
                continue;
            }
            let dst_dir = target_root.join(&target_name);
            if dst_dir.exists() {
                match opts.target_conflict {
                    TargetConflictMode::Skip => {
                        skipped_targets.push(target_name);
                        continue;
                    }
                    TargetConflictMode::Overwrite => {
                        fs::remove_dir_all(&dst_dir).with_context(|| {
                            format!("删除旧目标 '{}' 失败", dst_dir.display())
                        })?;
                        copy_dir_all(&src_dir, &dst_dir)
                            .with_context(|| format!("导入目标 '{}' 失败", target_name))?;
                    }
                    TargetConflictMode::Merge => {
                        merge_dir_all(&src_dir, &dst_dir)
                            .with_context(|| format!("合并导入目标 '{}' 失败", target_name))?;
                    }
                }
            } else {
                copy_dir_all(&src_dir, &dst_dir)
                    .with_context(|| format!("导入目标 '{}' 失败", target_name))?;
            }
            normalized_scripts += sanitize_imported_target_dir(&dst_dir);
            imported_targets.push(target_name);
        }
    }

    // Switch active source target if explicitly requested, or if workspace had none yet
    let mut selected_target = None;
    if let Some(ref want) = opts.select_target {
        let want_trimmed = want.trim();
        if !want_trimmed.is_empty() && root.join(TARGETS_DIR).join(want_trimmed).is_dir() {
            if select_source_target_at(root, want_trimmed).is_ok() {
                selected_target = Some(want_trimmed.to_string());
            }
        }
    } else if get_current_target_at(root).is_err() {
        if let Some(first) = imported_targets.first() {
            if select_source_target_at(root, first).is_ok() {
                selected_target = Some(first.clone());
            }
        }
    }

    let mut summary_parts = Vec::new();
    summary_parts.push(format!("已导入 {} 个源码目标", imported_targets.len()));
    if !skipped_targets.is_empty() {
        summary_parts.push(format!("跳过 {} 个", skipped_targets.len()));
    }
    if feeds_imported {
        match opts.feeds_mode {
            FeedsConflictMode::Overwrite => {
                summary_parts.push(format!("已覆盖 feeds.config（{} 个包源）", feeds_added_count));
            }
            FeedsConflictMode::Merge => {
                summary_parts.push(format!("已合并 feeds.config（新增 {} 个包源）", feeds_added_count));
            }
        }
    }
    if normalized_scripts > 0 {
        summary_parts.push(format!("已自动校验 {} 个脚本权限与 LF 换行", normalized_scripts));
    }

    Ok(ImportSummary {
        version: manifest.version,
        package_config: manifest.package_config,
        imported_targets,
        skipped_targets,
        feeds_imported,
        feeds_added_count,
        normalized_scripts,
        selected_target,
        message: summary_parts.join("，"),
    })
}

fn validate_upload_id(id: &str) -> Result<&str> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        anyhow::bail!("无效的上传暂存 ID");
    }
    Ok(trimmed)
}

fn cleanup_expired_staged_uploads(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(md) = entry.metadata() {
            if let Ok(mtime) = md.modified() {
                if now.duration_since(mtime).unwrap_or_default() > Duration::from_secs(7200) {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

pub fn stage_uploaded_archive_and_preview(
    root: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<ImportPreview> {
    if bytes.is_empty() {
        anyhow::bail!("上传的压缩包为空");
    }
    let fmt = BackupArchiveFormat::from_name(filename);
    let ext = match fmt {
        BackupArchiveFormat::Zip => "zip",
        BackupArchiveFormat::TarGz => "tar.gz",
        BackupArchiveFormat::Directory => {
            // Detect magic bytes: PK\x03\x04 -> zip, \x1f\x8b -> tar.gz
            if bytes.len() >= 4 && &bytes[0..2] == b"PK" {
                "zip"
            } else if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
                "tar.gz"
            } else {
                anyhow::bail!("无法识别上传的文件格式，请上传 .zip 或 .tar.gz 压缩包");
            }
        }
    };

    let stage_dir = root.join(TMP_IMPORT_DIR);
    fs::create_dir_all(&stage_dir).context("创建上传暂存目录失败")?;
    cleanup_expired_staged_uploads(&stage_dir);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let upload_id = format!("imp-{}-{nanos:x}", std::process::id());
    let file_path = stage_dir.join(format!("{upload_id}.{ext}"));
    fs::write(&file_path, bytes).context("写入暂存压缩包失败")?;

    match open_import_source(&file_path).and_then(|src| {
        build_import_preview(
            root,
            &src,
            format!("<upload:{}>", filename),
            Some(upload_id.clone()),
        )
    }) {
        Ok(preview) => Ok(preview),
        Err(err) => {
            let _ = fs::remove_file(&file_path);
            Err(err)
        }
    }
}

pub fn import_from_staged_upload(
    root: &Path,
    upload_id: &str,
    opts: &ImportOptions,
) -> Result<ImportSummary> {
    let safe_id = validate_upload_id(upload_id)?;
    let stage_dir = root.join(TMP_IMPORT_DIR);
    let zip_path = stage_dir.join(format!("{safe_id}.zip"));
    let tgz_path = stage_dir.join(format!("{safe_id}.tar.gz"));
    let staged_file = if zip_path.is_file() {
        zip_path
    } else if tgz_path.is_file() {
        tgz_path
    } else {
        anyhow::bail!("暂存的上传包 '{}' 已过期或不存在，请重新选择文件预览", safe_id);
    };

    let src = open_import_source(&staged_file)?;
    let summary = import_from_resolved_source(root, &src, opts)?;
    let _ = fs::remove_file(&staged_file);
    Ok(summary)
}

// ============================================================================
// Single-platform OpenWrt .config preview / import / export
// ============================================================================

pub fn preview_dotconfig_at(root: &Path, raw_content: &str) -> Result<DotConfigPreview> {
    let owbm = get_current_target_at(root)?;
    let current_platform = get_current_owrt_target_at(root)
        .ok()
        .flatten()
        .map(|t| t.id());

    let clean = normalize_script_newlines(raw_content);
    let mut line_count = 0usize;
    let mut enabled_y_count = 0usize;
    let mut module_m_count = 0usize;
    let mut has_config_line = false;

    for raw in clean.lines() {
        line_count += 1;
        let line = raw.trim();
        if line.starts_with("CONFIG_") {
            has_config_line = true;
            if line.ends_with("=y") {
                enabled_y_count += 1;
            } else if line.ends_with("=m") {
                module_m_count += 1;
            }
        }
    }

    let tmp = TempDirGuard::create("dotconfig-probe")?;
    let tmp_cfg = tmp.path().join(".config");
    fs::write(&tmp_cfg, &clean).context("写入临时 .config 失败")?;

    let src_dir = root.join(SRCS_DIR).join(&owbm);
    let detected = if src_dir.is_dir() {
        if let Ok(known) = scan_owrt_targets(&src_dir) {
            if !known.is_empty() {
                detect_from_config(&tmp_cfg, &known).ok().flatten()
            } else {
                detect_from_config_anywhere(&tmp_cfg).ok().flatten()
            }
        } else {
            detect_from_config_anywhere(&tmp_cfg).ok().flatten()
        }
    } else {
        detect_from_config_anywhere(&tmp_cfg).ok().flatten()
    };

    let mut warnings = Vec::new();
    if !has_config_line {
        warnings.push("文件中未发现 CONFIG_* 配置项，可能不是有效的 OpenWrt .config 或 diffconfig。".into());
    }
    if detected.is_none() {
        warnings.push("未能从文件中自动识别唯一目标平台（CONFIG_TARGET_*），导入时请手动确认目标平台或写入当前平台。".into());
    }
    let effective_platform = detected
        .as_ref()
        .map(|t| t.id())
        .or_else(|| current_platform.clone());

    let archive_exists = effective_platform
        .as_deref()
        .and_then(|id| OwrtTarget::parse(id).ok())
        .is_some_and(|t| archive_config(&root.join(TARGETS_DIR), &owbm, &t).is_file());

    if let (Some(ref det), Some(ref cur)) = (detected.as_ref().map(|t| t.id()), &current_platform) {
        if det != cur {
            warnings.push(format!(
                "识别出的平台为 {det}，与当前选中平台 {cur} 不同；勾选「应用到源码树」将自动切换当前平台记录。"
            ));
        }
    }

    Ok(DotConfigPreview {
        line_count,
        enabled_y_count,
        module_m_count,
        detected_platform: detected.map(|t| t.id()),
        current_owbm_target: owbm,
        current_platform,
        archive_exists,
        is_valid_config: has_config_line,
        warnings,
    })
}

pub fn import_dotconfig_at(
    root: &Path,
    raw_content: &str,
    target_platform_override: Option<&str>,
    apply_to_src: bool,
    save_archive: bool,
) -> Result<ImportDotConfigOutcome> {
    if !apply_to_src && !save_archive {
        anyhow::bail!("请至少选择「应用到当前源码树」或「保存到平台存档」其中一项");
    }
    let owbm = get_current_target_at(root)?;
    let clean = normalize_script_newlines(raw_content);
    if !clean.lines().any(|l| l.trim().starts_with("CONFIG_")) {
        anyhow::bail!("文件内容中不包含 CONFIG_* 项，无法作为 OpenWrt .config 导入");
    }

    let preview = preview_dotconfig_at(root, &clean)?;
    let resolved_id = target_platform_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or(preview.detected_platform)
        .or(preview.current_platform)
        .ok_or_else(|| {
            anyhow::anyhow!("无法确定目标硬件平台，请在导入选项中指定平台（如 mediatek/filogic）")
        })?;

    let src_dir = root.join(SRCS_DIR).join(&owbm);
    let owrt_target = if src_dir.is_dir() {
        let known = scan_owrt_targets(&src_dir).unwrap_or_default();
        if !known.is_empty() {
            OwrtTarget::resolve(&resolved_id, &known)
                .or_else(|_| OwrtTarget::parse(&resolved_id))?
        } else {
            OwrtTarget::parse(&resolved_id)?
        }
    } else {
        OwrtTarget::parse(&resolved_id)?
    };

    if save_archive {
        let arc = archive_config(&root.join(TARGETS_DIR), &owbm, &owrt_target);
        if let Some(parent) = arc.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建存档目录 '{}' 失败", parent.display()))?;
        }
        fs::write(&arc, &clean)
            .with_context(|| format!("写入存档 '{}' 失败", arc.display()))?;
    }

    if apply_to_src {
        if !src_dir.is_dir() {
            anyhow::bail!("源码目录 '{}' 不存在，无法写入源码树 .config（可仅勾选「保存到平台存档」）", src_dir.display());
        }
        let src_cfg = src_dir.join(CONFIG_FILE);
        fs::write(&src_cfg, &clean)
            .with_context(|| format!("写入 '{}' 失败", src_cfg.display()))?;
        set_owrt_target_in(&root.join(CONFIG_FILE), &owrt_target)?;
    }

    let mut actions = Vec::new();
    if save_archive {
        actions.push("已保存平台存档");
    }
    if apply_to_src {
        actions.push("已写入源码树 .config");
    }
    let message = format!(
        "平台 {} ({})：{}",
        owrt_target.id(),
        owbm,
        actions.join("、")
    );

    Ok(ImportDotConfigOutcome {
        owbm_target: owbm,
        platform: owrt_target.id(),
        applied_to_src: apply_to_src,
        saved_archive: save_archive,
        message,
    })
}

pub fn export_dotconfig_at(
    root: &Path,
    target_platform_opt: Option<&str>,
    from_source: bool,
) -> Result<(String, String)> {
    let owbm = get_current_target_at(root)?;
    let platform = match target_platform_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => Some(OwrtTarget::parse(p)?),
        None => get_current_owrt_target_at(root)?,
    };

    let (path, slug) = if from_source {
        let p = root.join(SRCS_DIR).join(&owbm).join(CONFIG_FILE);
        let slug = platform
            .as_ref()
            .map(|t| t.dir_name())
            .unwrap_or_else(|| "active".to_string());
        (p, format!("{owbm}-{slug}.config"))
    } else {
        let t = platform.ok_or_else(|| anyhow::anyhow!("尚未选择硬件平台，无法导出平台存档"))?;
        let p = archive_config(&root.join(TARGETS_DIR), &owbm, &t);
        (p, format!("{owbm}-{}-archive.config", t.dir_name()))
    };

    if !path.is_file() {
        anyhow::bail!("配置文件 '{}' 不存在", path.display());
    }
    let content = fs::read_to_string(&path)
        .with_context(|| format!("读取 '{}' 失败", path.display()))?;
    Ok((slug, content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn normalizes_windows_drive_and_wsl_unc_paths() {
        assert_eq!(
            normalize_host_path(r"B:\backup\owbm-export"),
            PathBuf::from("/mnt/b/backup/owbm-export")
        );
        assert_eq!(
            normalize_host_path("C:/Users/Test/owbm.zip"),
            PathBuf::from("/mnt/c/Users/Test/owbm.zip")
        );
        assert_eq!(
            normalize_host_path(r"\\wsl.localhost\openwrt\home\ikun\openwrt\backup"),
            PathBuf::from("/home/ikun/openwrt/backup")
        );
        assert_eq!(
            normalize_host_path(r"\\wsl$\openwrt\home\ikun\backup.tar.gz"),
            PathBuf::from("/home/ikun/backup.tar.gz")
        );
        assert_eq!(
            normalize_host_path("backup/owbm-export"),
            PathBuf::from("backup/owbm-export")
        );
    }

    #[test]
    fn export_preview_and_selective_import_work_for_dir_zip_and_targz() {
        let src_ws = temp_dir_for_test("backup-src");
        let dst_ws = temp_dir_for_test("backup-dst");

        // Build sample source workspace with 2 targets + scripts + CRLF test
        fs::create_dir_all(src_ws.join("packages")).unwrap();
        fs::write(
            src_ws.join("packages/feeds.config"),
            "src-git openclash https://example.com/openclash.git;dev\r\nsrc-git qmodem https://example.com/qmodem.git;main\r\n",
        )
        .unwrap();

        for (tname, plat, url) in [
            ("immortal", "mediatek_filogic", "https://example.com/immortal.git"),
            ("xiguapiv3", "rockchip_armv8", "https://example.com/xiguapi.git"),
        ] {
            let tdir = src_ws.join("targets").join(tname);
            fs::create_dir_all(tdir.join("custom")).unwrap();
            fs::create_dir_all(tdir.join(plat)).unwrap();
            fs::create_dir_all(tdir.join("patches")).unwrap();
            fs::write(
                tdir.join("source.json"),
                format!("{{\"url\":\"{url}\",\"revision\":\"master\"}}"),
            )
            .unwrap();
            fs::write(
                tdir.join("custom/bash_cp.sh"),
                "#!/usr/bin/env bash\r\necho copied\r\n",
            )
            .unwrap();
            fs::write(
                tdir.join(plat).join(".config"),
                format!("CONFIG_TARGET_{plat}=y\r\nCONFIG_PACKAGE_luci=y\r\n"),
            )
            .unwrap();
            fs::write(tdir.join("patches/001-demo.patch"), "diff --git a/x b/x\n").unwrap();
        }

        // 1. Export to zip and tar.gz and dir
        let zip_path = src_ws.join("out/my-backup.zip");
        let tgz_path = src_ws.join("out/my-backup.tar.gz");
        let dir_path = src_ws.join("out/my-backup-dir");
        // Put unrelated sibling file in dir_path first to prove export doesn't wipe it
        fs::create_dir_all(&dir_path).unwrap();
        fs::write(dir_path.join("keep-me.bin"), b"keep").unwrap();

        let (_, m_dir) = export_backup_at(&src_ws, dir_path.to_str().unwrap()).unwrap();
        assert_eq!(m_dir.targets, vec!["immortal", "xiguapiv3"]);
        assert!(dir_path.join("keep-me.bin").is_file(), "unrelated file must be preserved");

        let (_, m_zip) = export_backup_at(&src_ws, zip_path.to_str().unwrap()).unwrap();
        assert_eq!(m_zip.targets.len(), 2);
        assert!(zip_path.is_file());

        let (_, m_tgz) = export_backup_at(&src_ws, tgz_path.to_str().unwrap()).unwrap();
        assert_eq!(m_tgz.targets.len(), 2);
        assert!(tgz_path.is_file());

        // 2. Seed dst_ws with existing feeds.config + existing immortal target
        fs::create_dir_all(dst_ws.join("packages")).unwrap();
        fs::write(
            dst_ws.join("packages/feeds.config"),
            "src-git openclash https://example.com/openclash.git;dev\nsrc-git localonly https://example.com/local.git;main\n",
        )
        .unwrap();
        fs::create_dir_all(dst_ws.join("targets/immortal")).unwrap();
        fs::write(dst_ws.join("targets/immortal/local-extra.txt"), "stay").unwrap();

        // 3. Preview ZIP
        let preview = preview_import_from_path(&dst_ws, zip_path.to_str().unwrap()).unwrap();
        assert_eq!(preview.source_kind, "zip");
        assert_eq!(preview.feeds_count, 2);
        assert_eq!(preview.new_feeds_count, 1); // only qmodem is new
        assert_eq!(preview.targets.len(), 2);
        let imm = preview.targets.iter().find(|t| t.name == "immortal").unwrap();
        assert!(imm.exists_locally);
        assert_eq!(imm.archived_platforms, vec!["mediatek/filogic"]);
        assert_eq!(imm.custom_scripts, vec!["bash_cp.sh"]);
        assert_eq!(imm.patch_count, 1);

        // 4. Selective import from tar.gz (only immortal, merge feeds, merge target)
        let opts = ImportOptions {
            targets: Some(vec!["immortal".into()]),
            import_feeds: true,
            feeds_mode: FeedsConflictMode::Merge,
            target_conflict: TargetConflictMode::Merge,
            select_target: Some("immortal".into()),
        };
        let summary = import_backup_with_options(&dst_ws, tgz_path.to_str().unwrap(), &opts).unwrap();
        assert_eq!(summary.imported_targets, vec!["immortal"]);
        assert_eq!(summary.skipped_targets, vec!["xiguapiv3"]);
        assert_eq!(summary.feeds_added_count, 1);
        assert_eq!(summary.selected_target.as_deref(), Some("immortal"));

        // Verify merge kept local feed + local extra file, normalized CRLF and set +x
        let feeds_after = fs::read_to_string(dst_ws.join("packages/feeds.config")).unwrap();
        assert!(feeds_after.contains("localonly"));
        assert!(feeds_after.contains("qmodem"));
        assert!(dst_ws.join("targets/immortal/local-extra.txt").is_file());
        let cp_sh = dst_ws.join("targets/immortal/custom/bash_cp.sh");
        let cp_text = fs::read_to_string(&cp_sh).unwrap();
        assert!(!cp_text.contains('\r'), "imported script must have LF endings");
        let mode = fs::metadata(&cp_sh).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "imported script must be executable");

        // 5. Upload-preview + import round-trip
        let zip_bytes = fs::read(&zip_path).unwrap();
        let up_prev = stage_uploaded_archive_and_preview(&dst_ws, "my-backup.zip", &zip_bytes).unwrap();
        let uid = up_prev.upload_id.expect("upload_id");
        let res2 = import_from_staged_upload(
            &dst_ws,
            &uid,
            &ImportOptions {
                targets: Some(vec!["xiguapiv3".into()]),
                import_feeds: false,
                feeds_mode: FeedsConflictMode::Merge,
                target_conflict: TargetConflictMode::Overwrite,
                select_target: None,
            },
        )
        .unwrap();
        assert_eq!(res2.imported_targets, vec!["xiguapiv3"]);
        assert!(dst_ws.join("targets/xiguapiv3/source.json").is_file());

        // 6. Single-platform .config preview, import, and export
        fs::create_dir_all(dst_ws.join("srcs/immortal")).unwrap();
        let raw_cfg = "CONFIG_TARGET_mediatek=y\r\nCONFIG_TARGET_mediatek_filogic=y\r\nCONFIG_PACKAGE_curl=m\r\n";
        let cfg_prev = preview_dotconfig_at(&dst_ws, raw_cfg).unwrap();
        assert!(cfg_prev.is_valid_config);
        assert_eq!(cfg_prev.detected_platform.as_deref(), Some("mediatek/filogic"));
        assert_eq!(cfg_prev.enabled_y_count, 2);
        assert_eq!(cfg_prev.module_m_count, 1);

        let imp_cfg = import_dotconfig_at(&dst_ws, raw_cfg, None, true, true).unwrap();
        assert_eq!(imp_cfg.platform, "mediatek/filogic");
        let (fname, exported_cfg) = export_dotconfig_at(&dst_ws, Some("mediatek/filogic"), false).unwrap();
        assert_eq!(fname, "immortal-mediatek_filogic-archive.config");
        assert!(!exported_cfg.contains('\r'));
        assert!(exported_cfg.contains("CONFIG_PACKAGE_curl=m"));

        let _ = fs::remove_dir_all(&src_ws);
        let _ = fs::remove_dir_all(&dst_ws);
    }
}
