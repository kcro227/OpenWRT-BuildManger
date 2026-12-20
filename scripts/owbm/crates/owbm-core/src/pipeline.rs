use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::constants::{CONFIG_FILE, CONFIG_SRC_KEY, SRCS_DIR, SourceConfig, TARGETS_DIR};
use crate::owrt::OwrtTarget;

pub const PIPELINES_FILE: &str = "pipelines.json";
pub const PIPELINE_LOG_DIR: &str = "logs/pipeline";

const KNOWN_INTERPRETERS: &[&str] = &["bash", "sh", "python3", "python", "perl", "zsh", "node"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomScriptInfo {
    pub file_name: String,
    pub short_name: String,
    pub interpreter: String,
    pub description: String,
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineTrigger {
    Manual,
    PreBuild,
    PostBuildSuccess,
    PostBuildAlways,
}

impl PipelineTrigger {
    pub fn label(self) -> &'static str {
        match self {
            PipelineTrigger::Manual => "手动触发",
            PipelineTrigger::PreBuild => "构建前自动执行",
            PipelineTrigger::PostBuildSuccess => "构建成功后自动执行",
            PipelineTrigger::PostBuildAlways => "构建结束后自动执行",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            PipelineTrigger::Manual => "手动",
            PipelineTrigger::PreBuild => "构建前",
            PipelineTrigger::PostBuildSuccess => "构建成功后",
            PipelineTrigger::PostBuildAlways => "构建结束后",
        }
    }

    pub const ALL: [PipelineTrigger; 4] = [
        PipelineTrigger::Manual,
        PipelineTrigger::PreBuild,
        PipelineTrigger::PostBuildSuccess,
        PipelineTrigger::PostBuildAlways,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepWorkdir {
    ProjectRoot,
    SrcDir,
    CustomDir,
}

impl StepWorkdir {
    pub fn label(self) -> &'static str {
        match self {
            StepWorkdir::ProjectRoot => "项目根目录",
            StepWorkdir::SrcDir => "源码目录 (srcs/<target>)",
            StepWorkdir::CustomDir => "自定义脚本目录",
        }
    }

    pub const ALL: [StepWorkdir; 3] = [
        StepWorkdir::ProjectRoot,
        StepWorkdir::SrcDir,
        StepWorkdir::CustomDir,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepKind {
    SourceInit {
        #[serde(default)]
        force_reclone: bool,
    },
    SourceFeeds,
    Defconfig,
    Download {
        #[serde(default = "default_download_args")]
        args: String,
    },
    Build {
        #[serde(default)]
        args: String,
    },
    CustomScript {
        script: String,
        #[serde(default)]
        args: String,
    },
    Shell {
        command: String,
        #[serde(default = "default_workdir")]
        workdir: StepWorkdir,
    },
    PackageInstall {
        #[serde(default)]
        packages: Vec<String>,
    },
}

fn default_workdir() -> StepWorkdir {
    StepWorkdir::ProjectRoot
}

fn default_download_args() -> String {
    "-j8 V=s".to_string()
}

impl StepKind {
    pub fn kind_label(&self) -> &'static str {
        match self {
            StepKind::SourceInit { force_reclone: true } => "重新克隆源码",
            StepKind::SourceInit { force_reclone: false } => "下载/更新源码",
            StepKind::SourceFeeds => "拉取并安装 Feeds",
            StepKind::Defconfig => "生成配置 (make defconfig)",
            StepKind::Download { .. } => "下载依赖包 (make download)",
            StepKind::Build { .. } => "编译固件 (owbm build)",
            StepKind::CustomScript { .. } => "自定义脚本",
            StepKind::Shell { .. } => "Shell 命令",
            StepKind::PackageInstall { .. } => "安装自定义包到源码",
        }
    }

    #[allow(dead_code)]
    pub fn summary(&self) -> String {
        match self {
            StepKind::SourceInit { force_reclone: true } => "删除并按 source.json 重新浅克隆源码".into(),
            StepKind::SourceInit { force_reclone: false } => "不存在则克隆源码，已存在则 git pull --ff-only".into(),
            StepKind::SourceFeeds => "./scripts/feeds update -a && ./scripts/feeds install -a".into(),
            StepKind::Defconfig => "make defconfig".into(),
            StepKind::Download { args } => format!("make download {}", args.trim()),
            StepKind::Build { args } => format!("owbm build {}", args.trim()),
            StepKind::CustomScript { script, args } => {
                if args.trim().is_empty() {
                    script.clone()
                } else {
                    format!("{} {}", script, args.trim())
                }
            }
            StepKind::Shell { command, .. } => {
                let first = command.lines().next().unwrap_or("").trim();
                if first.chars().count() > 60 {
                    format!("{}…", first.chars().take(60).collect::<String>())
                } else {
                    first.to_string()
                }
            }
            StepKind::PackageInstall { packages } => {
                if packages.is_empty() {
                    "按当前平台 packagelist.txt 同步安装".to_string()
                } else {
                    format!("安装：{}", packages.join(", "))
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStep {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub kind: StepKind,
    #[serde(default)]
    pub continue_on_error: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pipeline {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default = "default_trigger")]
    pub trigger: PipelineTrigger,
    #[serde(default)]
    pub steps: Vec<PipelineStep>,
}

fn default_trigger() -> PipelineTrigger {
    PipelineTrigger::Manual
}

impl Pipeline {
    pub fn matches_target(&self, owrt_target: &str) -> bool {
        self.targets.is_empty()
            || self
                .targets
                .iter()
                .any(|t| t.trim().is_empty() || t.trim() == "*" || t.trim() == owrt_target)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PipelineStore {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default)]
    pub pipelines: Vec<Pipeline>,
}

fn default_schema() -> u32 {
    1
}

impl Default for PipelineStore {
    fn default() -> Self {
        Self {
            schema: 1,
            pipelines: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PipelineEnv {
    pub root: PathBuf,
    pub owbm_target: String,
    pub owrt_target: String,
    pub src_dir: PathBuf,
    pub firmware: String,
    pub build_exit_code: Option<i32>,
    pub build_log: String,
}

impl PipelineEnv {
    pub fn to_env_map(&self) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        m.insert("OWBM_ROOT".into(), self.root.display().to_string());
        m.insert("OWBM_TARGET".into(), self.owbm_target.clone());
        m.insert("OWBM_OWRT_TARGET".into(), self.owrt_target.clone());
        let owrt_dir = OwrtTarget::parse(&self.owrt_target)
            .map(|t| t.dir_name())
            .unwrap_or_else(|_| self.owrt_target.replace('/', "_"));
        m.insert("OWBM_OWRT_DIR".into(), owrt_dir);
        m.insert("OWBM_SRC_DIR".into(), self.src_dir.display().to_string());
        let bin_dir = if self.owrt_target.is_empty() {
            self.src_dir.join("bin")
        } else {
            self.src_dir.join("bin").join("targets").join(&self.owrt_target)
        };
        m.insert("OWBM_BIN_DIR".into(), bin_dir.display().to_string());
        m.insert("OWBM_FIRMWARE".into(), self.firmware.clone());
        if let Some(code) = self.build_exit_code {
            m.insert("OWBM_BUILD_EXIT_CODE".into(), code.to_string());
        }
        if !self.build_log.is_empty() {
            m.insert("OWBM_BUILD_LOG".into(), self.build_log.clone());
        }
        m
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepRunStatus {
    Pending,
    Running,
    Success(u64),
    Failed(i32, u64),
    Skipped,
}

#[derive(Clone, Debug)]
pub enum PipelineEvent {
    StepStarted { index: usize },
    StepFinished { index: usize, status: StepRunStatus },
    Output(String),
}

pub fn custom_scripts_dir(root: &Path, owbm_target: &str) -> PathBuf {
    root.join(TARGETS_DIR).join(owbm_target).join("custom")
}

pub fn pipelines_path(root: &Path, owbm_target: &str) -> PathBuf {
    root.join(TARGETS_DIR).join(owbm_target).join(PIPELINES_FILE)
}

pub fn load_pipelines(root: &Path, owbm_target: &str) -> PipelineStore {
    if owbm_target.is_empty() {
        return PipelineStore::default();
    }
    let path = pipelines_path(root, owbm_target);
    let Ok(text) = fs::read_to_string(&path) else {
        return PipelineStore::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_pipelines(root: &Path, owbm_target: &str, store: &PipelineStore) -> Result<()> {
    if owbm_target.is_empty() {
        anyhow::bail!("尚未选择源码目标");
    }
    let path = pipelines_path(root, owbm_target);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("创建 {} 失败", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(store).context("序列化流水线配置失败")?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).with_context(|| format!("写入 {} 失败", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("保存 {} 失败", path.display()))?;
    Ok(())
}

pub fn detect_interpreter(file_name: &str, first_line: Option<&str>) -> String {
    if let Some((prefix, _)) = file_name.split_once('_') {
        if KNOWN_INTERPRETERS.contains(&prefix) {
            return prefix.to_string();
        }
    }
    if let Some(line) = first_line {
        let trimmed = line.trim();
        if let Some(shebang) = trimmed.strip_prefix("#!") {
            let parts: Vec<&str> = shebang.split_whitespace().collect();
            if parts.len() >= 2 && parts[0].ends_with("/env") {
                return parts[1].to_string();
            }
            if let Some(first) = parts.first() {
                if let Some(bin) = Path::new(first).file_name().and_then(|s| s.to_str()) {
                    if !bin.is_empty() {
                        return bin.to_string();
                    }
                }
            }
        }
    }
    if file_name.ends_with(".py") {
        "python3".to_string()
    } else {
        "bash".to_string()
    }
}

fn short_script_name(file_name: &str) -> String {
    let base = if let Some((prefix, rest)) = file_name.split_once('_') {
        if KNOWN_INTERPRETERS.contains(&prefix) {
            rest
        } else {
            file_name
        }
    } else {
        file_name
    };
    base.split('.').next().unwrap_or(base).to_string()
}

fn extract_description(content: &str) -> String {
    let mut fallback = String::new();
    for raw in content.lines().take(15) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("#!") {
            continue;
        }
        let Some(comment) = line.strip_prefix('#') else {
            break;
        };
        let text = comment.trim();
        if text.is_empty()
            || text.chars().all(|c| matches!(c, '-' | '=' | '*' | '#' | '_'))
        {
            continue;
        }
        if let Some(rest) = text
            .strip_prefix("功能：")
            .or_else(|| text.strip_prefix("功能:"))
            .or_else(|| text.strip_prefix("说明："))
            .or_else(|| text.strip_prefix("说明:"))
        {
            return rest.trim().to_string();
        }
        if fallback.is_empty() {
            fallback = text.to_string();
        }
    }
    fallback
}

pub fn list_custom_scripts(root: &Path, owbm_target: &str) -> Vec<CustomScriptInfo> {
    if owbm_target.is_empty() {
        return Vec::new();
    }
    let dir = custom_scripts_dir(root, owbm_target);
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap_or_default();
        let first_line = content.lines().next();
        let interpreter = detect_interpreter(&file_name, first_line);
        let short_name = short_script_name(&file_name);
        let description = extract_description(&content);
        out.push(CustomScriptInfo {
            file_name,
            short_name,
            interpreter,
            description,
            path,
        });
    }
    out.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    out
}

pub fn validate_script_filename(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
    {
        anyhow::bail!("无效脚本文件名：{}", name);
    }
    Ok(name.to_string())
}

pub fn normalize_script_newlines(content: &str) -> String {
    if !content.contains('\r') {
        return content.to_string();
    }
    content.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn ensure_script_executable(path: &Path) {
    if let Ok(md) = fs::metadata(path) {
        let mode = md.permissions().mode();
        if mode & 0o111 == 0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode((mode & 0o777) | 0o755));
        }
    }
}

pub fn parse_wsl_drvfs_mounts(proc_mounts: &str) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in proc_mounts.lines() {
        let mut parts = line.split_whitespace();
        let Some(_dev) = parts.next() else { continue };
        let Some(mnt) = parts.next() else { continue };
        let Some(fstype) = parts.next() else { continue };
        let Some(opts) = parts.next() else { continue };
        if fstype != "9p" || !opts.contains("aname=drvfs") {
            continue;
        }
        let Some(rest) = mnt.strip_prefix("/mnt/") else {
            continue;
        };
        if rest.len() != 1 {
            continue;
        }
        let ch = rest.as_bytes()[0];
        if !ch.is_ascii_alphabetic() {
            continue;
        }
        let mount_path = PathBuf::from(mnt);
        if seen.insert(mount_path.clone()) {
            let drive = format!("{}:\\", (ch as char).to_ascii_uppercase());
            out.push((drive, mount_path));
        }
    }
    out
}

/// Detect stale WSL2 9p/drvfs mounts under `/mnt/<drive>` (common after USB drive
/// reconnects or Windows sleep/wake, where `stat()` returns `EINVAL`/`ESTALE` and
/// causes Ubuntu 26.04 `uutils mkdir -p` to fail with a misleading `Already exists`).
/// Attempts non-interactive remount via `sudo -n` preserving the caller's uid/gid.
pub fn heal_stale_wsl_drvfs_mounts() -> Vec<String> {
    let Ok(mounts_text) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    let mounts = parse_wsl_drvfs_mounts(&mounts_text);
    if mounts.is_empty() {
        return Vec::new();
    }
    let (uid, gid) = fs::metadata("/proc/self")
        .map(|m| (m.uid(), m.gid()))
        .unwrap_or((1000, 1000));

    let mut messages = Vec::new();
    for (drive, mount_point) in mounts {
        let Err(err) = fs::metadata(&mount_point) else {
            continue;
        };
        // 22=EINVAL, 116=ESTALE, 5=EIO, 107=ENOTCONN, 13=EACCES
        if !matches!(err.raw_os_error(), Some(22 | 116 | 5 | 107 | 13)) {
            continue;
        }
        let _ = Command::new("sudo")
            .args(["-n", "umount", "-l"])
            .arg(&mount_point)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let opts = format!("uid={uid},gid={gid},noatime");
        let remount = Command::new("sudo")
            .args(["-n", "mount", "-t", "drvfs", &drive])
            .arg(&mount_point)
            .args(["-o", &opts])
            .stdin(Stdio::null())
            .output();

        if fs::metadata(&mount_point).is_ok() {
            messages.push(format!(
                "[wsl] 检测到 Windows 盘符挂载点 {} 已失效（{}，常见于 USB 硬盘重连或休眠唤醒），已自动重新挂载 {} -> {}",
                mount_point.display(),
                err,
                drive,
                mount_point.display()
            ));
        } else {
            let detail = remount
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| err.to_string());
            messages.push(format!(
                "[wsl] 警告：Windows 盘符挂载点 {} 已失效（{}），自动重挂失败（{}）。可在 WSL 终端执行：sudo umount -l {} && sudo mount -t drvfs '{}' {} -o {}",
                mount_point.display(),
                err,
                detail,
                mount_point.display(),
                drive,
                mount_point.display(),
                opts
            ));
        }
    }
    messages
}

pub fn find_custom_script(root: &Path, owbm_target: &str, query: &str) -> Option<CustomScriptInfo> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let scripts = list_custom_scripts(root, owbm_target);
    if let Some(hit) = scripts.iter().find(|s| s.file_name == q) {
        return Some(hit.clone());
    }
    if let Some(hit) = scripts.iter().find(|s| s.short_name == q) {
        return Some(hit.clone());
    }
    if let Some(hit) = scripts.iter().find(|s| {
        s.file_name
            .rsplit_once('.')
            .map(|(stem, _)| stem == q)
            .unwrap_or(false)
    }) {
        return Some(hit.clone());
    }
    scripts.into_iter().find(|s| {
        s.file_name.split_once('_').is_some_and(|(_, rest)| {
            let base = rest.split('.').next().unwrap_or(rest);
            base == q || rest == q
        })
    })
}

pub fn save_custom_script(
    root: &Path,
    owbm_target: &str,
    file_name: &str,
    content: &str,
) -> Result<PathBuf> {
    let safe = validate_script_filename(file_name)?;
    let dir = custom_scripts_dir(root, owbm_target);
    fs::create_dir_all(&dir).with_context(|| format!("创建 {} 失败", dir.display()))?;
    let path = dir.join(&safe);
    let normalized = normalize_script_newlines(content);
    fs::write(&path, normalized).with_context(|| format!("写入 {} 失败", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("设置脚本可执行权限 (0755) 失败: {}", path.display()))?;
    Ok(path)
}

pub fn starter_templates(scripts: &[CustomScriptInfo]) -> Vec<Pipeline> {
    let mut out = Vec::new();
    let cp_script = scripts
        .iter()
        .find(|s| s.short_name == "cp" || s.file_name.contains("cp"))
        .map(|s| s.file_name.clone());
    let patch_script = scripts
        .iter()
        .find(|s| s.short_name == "patch" || s.file_name.contains("patch"))
        .map(|s| s.file_name.clone());
    let luci_script = scripts
        .iter()
        .find(|s| s.short_name == "luci" || s.file_name.contains("luci"))
        .map(|s| s.file_name.clone());

    let copy_step = if let Some(ref s) = cp_script {
        PipelineStep {
            name: format!("复制打包固件 ({})", s),
            enabled: true,
            kind: StepKind::CustomScript {
                script: s.clone(),
                args: String::new(),
            },
            continue_on_error: false,
        }
    } else {
        PipelineStep {
            name: "复制固件到导出目录".into(),
            enabled: true,
            kind: StepKind::Shell {
                command: "echo \"最新固件: $OWBM_FIRMWARE\" && ls -lh \"$OWBM_BIN_DIR\"".into(),
                workdir: StepWorkdir::ProjectRoot,
            },
            continue_on_error: false,
        }
    };

    out.push(Pipeline {
        id: "post-build-copy".into(),
        name: "编译成功后自动复制固件".into(),
        description: "固件编译成功（退出码 0）后自动执行复制打包脚本".into(),
        enabled: true,
        targets: Vec::new(),
        trigger: PipelineTrigger::PostBuildSuccess,
        steps: vec![copy_step.clone()],
    });

    if patch_script.is_some() || luci_script.is_some() {
        let mut pre_steps = Vec::new();
        if let Some(ref p) = patch_script {
            pre_steps.push(PipelineStep {
                name: format!("应用源码补丁 ({})", p),
                enabled: true,
                kind: StepKind::CustomScript {
                    script: p.clone(),
                    args: String::new(),
                },
                continue_on_error: false,
            });
        }
        if let Some(ref l) = luci_script {
            pre_steps.push(PipelineStep {
                name: format!("应用 LuCI 补丁 ({})", l),
                enabled: true,
                kind: StepKind::CustomScript {
                    script: l.clone(),
                    args: String::new(),
                },
                continue_on_error: false,
            });
        }
        out.push(Pipeline {
            id: "pre-build-patches".into(),
            name: "构建前应用自定义补丁".into(),
            description: "在开始 make 之前自动执行补丁脚本".into(),
            enabled: false,
            targets: Vec::new(),
            trigger: PipelineTrigger::PreBuild,
            steps: pre_steps,
        });
    }

    let mut official_steps = vec![
        PipelineStep {
            name: "1. 下载/更新源码".into(),
            enabled: true,
            kind: StepKind::SourceInit { force_reclone: false },
            continue_on_error: false,
        },
        PipelineStep {
            name: "2. 拉取并安装 Feeds".into(),
            enabled: true,
            kind: StepKind::SourceFeeds,
            continue_on_error: false,
        },
        PipelineStep {
            name: "3. 生成配置 (defconfig)".into(),
            enabled: true,
            kind: StepKind::Defconfig,
            continue_on_error: false,
        },
        PipelineStep {
            name: "4. 下载依赖包 (download)".into(),
            enabled: true,
            kind: StepKind::Download { args: "-j8 V=s".into() },
            continue_on_error: false,
        },
        PipelineStep {
            name: "5. 编译固件".into(),
            enabled: true,
            kind: StepKind::Build {
                args: format!(
                    "-j{} V=s",
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4)
                ),
            },
            continue_on_error: false,
        },
    ];
    official_steps.push(copy_step.clone());
    out.push(Pipeline {
        id: "official-5stage-build".into(),
        name: "ImmortalWrt 完整五阶段构建".into(),
        description: "源码 -> Feeds -> defconfig -> download -> 编译 -> 复制固件".into(),
        enabled: true,
        targets: Vec::new(),
        trigger: PipelineTrigger::Manual,
        steps: official_steps,
    });

    let mut full_steps = Vec::new();
    if let Some(ref p) = patch_script {
        full_steps.push(PipelineStep {
            name: format!("应用补丁 ({})", p),
            enabled: true,
            kind: StepKind::CustomScript {
                script: p.clone(),
                args: String::new(),
            },
            continue_on_error: false,
        });
    }
    full_steps.push(PipelineStep {
        name: "安装自定义软件包到源码".into(),
        enabled: true,
        kind: StepKind::PackageInstall {
            packages: Vec::new(),
        },
        continue_on_error: false,
    });
    full_steps.push(PipelineStep {
        name: "编译固件".into(),
        enabled: true,
        kind: StepKind::Build {
            args: format!(
                "-j{} V=s",
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
            ),
        },
        continue_on_error: false,
    });
    full_steps.push(copy_step);

    out.push(Pipeline {
        id: "full-release-pipeline".into(),
        name: "一键构建发布流水线".into(),
        description: "补丁 -> 安装自定义包 -> 编译固件 -> 复制打包输出".into(),
        enabled: true,
        targets: Vec::new(),
        trigger: PipelineTrigger::Manual,
        steps: full_steps,
    });

    out
}

pub fn split_shell_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(ch);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn pipe_reader_thread<R: Read + Send + 'static>(
    reader: R,
    emit: Arc<Mutex<Box<dyn FnMut(String) + Send>>>,
    log_file: Option<Arc<Mutex<fs::File>>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut br = BufReader::new(reader);
        let mut buf = Vec::new();
        while let Ok(n) = br.read_until(b'\n', &mut buf) {
            if n == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&buf).into_owned();
            if let Some(ref f) = log_file {
                if let Ok(mut file) = f.lock() {
                    let _ = file.write_all(line.as_bytes());
                }
            }
            if let Ok(mut cb) = emit.lock() {
                cb(line);
            }
            buf.clear();
        }
    })
}

fn open_pipeline_log(root: &Path, label: &str) -> Option<(PathBuf, Arc<Mutex<fs::File>>)> {
    let dir = root.join(PIPELINE_LOG_DIR);
    fs::create_dir_all(&dir).ok()?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let stamp = crate::owrt::fmt_utc(secs);
    let slug: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(36)
        .collect();
    let path = dir.join(format!("{}-{}.log", stamp, slug.trim_matches('_')));
    let file = fs::File::create(&path).ok()?;
    Some((path, Arc::new(Mutex::new(file))))
}

fn run_child_streaming(
    mut cmd: Command,
    active_pid: &Arc<Mutex<Option<u32>>>,
    emit: Arc<Mutex<Box<dyn FnMut(String) + Send>>>,
    log_file: Option<Arc<Mutex<fs::File>>>,
) -> Result<i32> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().context("启动子进程失败")?;
    let pid = child.id();
    if let Ok(mut guard) = active_pid.lock() {
        *guard = Some(pid);
    }
    let out = child.stdout.take();
    let err = child.stderr.take();
    let t_out = out.map(|r| pipe_reader_thread(r, emit.clone(), log_file.clone()));
    let t_err = err.map(|r| pipe_reader_thread(r, emit.clone(), log_file.clone()));
    let status = child.wait().context("等待子进程结束失败")?;
    if let Some(t) = t_out {
        let _ = t.join();
    }
    if let Some(t) = t_err {
        let _ = t.join();
    }
    if let Ok(mut guard) = active_pid.lock() {
        *guard = None;
    }
    Ok(status.code().unwrap_or(-1))
}

pub fn execute_single_step(
    root: &Path,
    owbm_bin: &Path,
    env_ctx: &PipelineEnv,
    step: &PipelineStep,
    active_pid: &Arc<Mutex<Option<u32>>>,
    emit: Arc<Mutex<Box<dyn FnMut(String) + Send>>>,
    log_file: Option<Arc<Mutex<fs::File>>>,
) -> Result<i32> {
    let build_env = crate::shell_env::resolve_build_env_for_workspace(root, true);
    let mut envs = build_env.vars;
    for (k, v) in env_ctx.to_env_map() {
        envs.insert(k, v);
    }
    let emit_line = |msg: &str| {
        let s = if msg.ends_with('\n') {
            msg.to_string()
        } else {
            format!("{msg}\n")
        };
        if let Some(ref f) = log_file {
            if let Ok(mut file) = f.lock() {
                let _ = file.write_all(s.as_bytes());
            }
        }
        if let Ok(mut cb) = emit.lock() {
            cb(s);
        }
    };

    match &step.kind {
        StepKind::SourceInit { force_reclone } => {
            let owbm = env_ctx.owbm_target.as_str();
            if owbm.is_empty() {
                anyhow::bail!("尚未选择源码目标");
            }
            let src_dir = root.join(SRCS_DIR).join(owbm);
            let source_json = root.join(TARGETS_DIR).join(owbm).join("source.json");
            let source_cfg: Option<SourceConfig> = fs::read_to_string(&source_json)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());

            if src_dir.exists() && !*force_reclone {
                emit_line(&format!(
                    ">>> 源码目录已存在 ({})，执行 git pull --ff-only 更新源码",
                    src_dir.display()
                ));
                let mut cmd = Command::new("git");
                cmd.arg("-C")
                    .arg(&src_dir)
                    .args(["pull", "--ff-only"])
                    .env_clear()
                    .envs(&envs)
                    .env("GIT_TERMINAL_PROMPT", "0");
                return run_child_streaming(cmd, active_pid, emit, log_file);
            }

            let cfg = source_cfg.ok_or_else(|| {
                anyhow::anyhow!(
                    "未找到有效的 {}，无法克隆源码",
                    source_json.display()
                )
            })?;
            if *force_reclone && src_dir.exists() {
                emit_line(&format!("警告：正在清理已有源码目录 {} …", src_dir.display()));
                fs::remove_dir_all(&src_dir)
                    .with_context(|| format!("删除 {} 失败", src_dir.display()))?;
            }
            if let Some(parent) = src_dir.parent() {
                fs::create_dir_all(parent).context("创建 srcs 目录失败")?;
            }
            emit_line(&format!(
                ">>> 正在按 source.json 浅克隆 {} (分支/标签: {}) -> {}",
                cfg.url,
                cfg.revision,
                src_dir.display()
            ));
            let mut cmd = Command::new("git");
            cmd.args(["clone", "--depth", "1", "--branch", &cfg.revision, &cfg.url])
                .arg(&src_dir)
                .env_clear()
                .envs(&envs)
                .env("GIT_TERMINAL_PROMPT", "0");
            let code = run_child_streaming(cmd, active_pid, emit.clone(), log_file.clone())?;
            if code != 0 {
                return Ok(code);
            }

            // Record CONFIG_SRC in root .config and restore archive .config if available
            let root_cfg = root.join(CONFIG_FILE);
            if root_cfg.is_file() {
                if let Ok(content) = fs::read_to_string(&root_cfg) {
                    let new_line = format!("{}={};{}", CONFIG_SRC_KEY, cfg.url, cfg.revision);
                    let mut lines: Vec<String> = content.lines().map(String::from).collect();
                    let mut replaced = false;
                    for line in &mut lines {
                        if line.split_once('=').is_some_and(|(k, _)| k == CONFIG_SRC_KEY) {
                            *line = new_line.clone();
                            replaced = true;
                            break;
                        }
                    }
                    if !replaced {
                        lines.push(new_line);
                    }
                    let _ = fs::write(&root_cfg, format!("{}\n", lines.join("\n")));
                }
            }
            if let Ok(owrt) = OwrtTarget::parse(&env_ctx.owrt_target) {
                let arc = crate::owrt::archive_config(&root.join(TARGETS_DIR), owbm, &owrt);
                let dst = src_dir.join(CONFIG_FILE);
                if arc.is_file() && !dst.exists() {
                    if fs::copy(&arc, &dst).is_ok() {
                        emit_line(&format!("成功：已自动载入 {} 的配置存档。", owrt.id()));
                    }
                }
            }
            emit_line("成功：源码克隆完成。");
            Ok(0)
        }
        StepKind::Defconfig => {
            let src = root.join(SRCS_DIR).join(&env_ctx.owbm_target);
            if !src.is_dir() {
                anyhow::bail!("源码目录不存在：{}，请先执行「下载源码」", src.display());
            }
            let mut cmd = Command::new("make");
            cmd.arg("-C").arg(&src).arg("defconfig").env_clear().envs(&envs);
            emit_line(&format!(">>> 执行配置生成: make -C {} defconfig", src.display()));
            run_child_streaming(cmd, active_pid, emit, log_file)
        }
        StepKind::Download { args } => {
            let src = root.join(SRCS_DIR).join(&env_ctx.owbm_target);
            if !src.is_dir() {
                anyhow::bail!("源码目录不存在：{}，请先执行「下载源码」", src.display());
            }
            let extra = split_shell_args(args);
            let mut cmd = Command::new("make");
            cmd.arg("-C").arg(&src).arg("download").args(&extra).env_clear().envs(&envs);
            emit_line(&format!(
                ">>> 下载编译依赖包: make -C {} download {}",
                src.display(),
                args.trim()
            ));
            let code = run_child_streaming(cmd, active_pid, emit.clone(), log_file.clone())?;
            if code == 0 {
                let dl_dir = src.join("dl");
                if dl_dir.is_dir() {
                    let mut total = 0usize;
                    let mut tiny = 0usize;
                    if let Ok(rd) = fs::read_dir(&dl_dir) {
                        for e in rd.flatten() {
                            if let Ok(md) = e.metadata() {
                                if md.is_file() {
                                    total += 1;
                                    if md.len() < 1024 {
                                        tiny += 1;
                                    }
                                }
                            }
                        }
                    }
                    if tiny > 0 {
                        emit_line(&format!(
                            "警告：dl/ 共 {total} 个文件，其中 {tiny} 个小于 1KB，可能是未下完的损坏文件，请检查。"
                        ));
                    } else {
                        emit_line(&format!("成功：依赖包下载完成，dl/ 共 {total} 个文件。"));
                    }
                }
            }
            Ok(code)
        }
        StepKind::CustomScript { script, args } => {
            for msg in heal_stale_wsl_drvfs_mounts() {
                emit_line(&msg);
            }
            let dir = custom_scripts_dir(root, &env_ctx.owbm_target);
            let script_path = dir.join(script);
            if !script_path.is_file() {
                anyhow::bail!("自定义脚本不存在：{}", script_path.display());
            }
            ensure_script_executable(&script_path);
            let mut content = fs::read_to_string(&script_path).unwrap_or_default();
            if content.contains('\r') {
                content = normalize_script_newlines(&content);
                if fs::write(&script_path, &content).is_ok() {
                    emit_line(&format!(
                        "[fix] 检测到脚本 {} 包含 Windows CRLF 换行符，已自动转换为 LF",
                        script
                    ));
                }
            }
            let interp = detect_interpreter(script, content.lines().next());
            let mut cmd = Command::new(&interp);
            cmd.arg(&script_path)
                .args(split_shell_args(args))
                .current_dir(root)
                .env_clear().envs(&envs);
            emit_line(&format!(">>> 执行自定义脚本: {} {} {}", interp, script, args.trim()));
            run_child_streaming(cmd, active_pid, emit, log_file)
        }
        StepKind::Shell { command, workdir } => {
            for msg in heal_stale_wsl_drvfs_mounts() {
                emit_line(&msg);
            }
            let cwd = match workdir {
                StepWorkdir::ProjectRoot => root.to_path_buf(),
                StepWorkdir::SrcDir => env_ctx.src_dir.clone(),
                StepWorkdir::CustomDir => custom_scripts_dir(root, &env_ctx.owbm_target),
            };
            if !cwd.is_dir() {
                anyhow::bail!("执行目录不存在：{}", cwd.display());
            }
            let clean_cmd = normalize_script_newlines(command);
            let mut cmd = Command::new("bash");
            cmd.arg("-c")
                .arg(&clean_cmd)
                .current_dir(&cwd)
                .env_clear().envs(&envs);
            emit_line(&format!(">>> 在 {} 执行 Shell: {}", cwd.display(), clean_cmd.lines().next().unwrap_or("")));
            run_child_streaming(cmd, active_pid, emit, log_file)
        }
        StepKind::Build { args } => {
            let mut cmd = Command::new(owbm_bin);
            cmd.arg("build")
                .args(split_shell_args(args))
                .current_dir(root)
                .env_clear().envs(&envs);
            emit_line(&format!(">>> 执行构建: owbm build {}", args.trim()));
            run_child_streaming(cmd, active_pid, emit, log_file)
        }
        StepKind::PackageInstall { packages } => {
            let pkgs = if packages.is_empty() {
                let owrt = OwrtTarget::parse(&env_ctx.owrt_target)
                    .context("当前尚未选择有效的 OpenWrt 平台")?;
                let pl = crate::owrt::archive_packagelist(
                    &root.join(TARGETS_DIR),
                    &env_ctx.owbm_target,
                    &owrt,
                );
                crate::packages::read_packagelist(&pl)?
            } else {
                packages.clone()
            };
            if pkgs.is_empty() {
                emit_line("警告：没有需要安装的自定义软件包，跳过。");
                return Ok(0);
            }
            let mut ok_count = 0usize;
            let mut missing = Vec::new();
            for pkg in &pkgs {
                match crate::packages::install_package_to_custom(root, &env_ctx.owbm_target, pkg) {
                    Ok(msg) => {
                        emit_line(&format!("成功：{}", msg));
                        ok_count += 1;
                    }
                    Err(e) => {
                        emit_line(&format!("错误：安装 {} 失败：{:#}", pkg, e));
                        missing.push(pkg.clone());
                    }
                }
            }
            emit_line(&format!("完成：已安装 {} 个包，失败 {} 个。", ok_count, missing.len()));
            Ok(if missing.is_empty() { 0 } else { 1 })
        }
        StepKind::SourceFeeds => {
            let src = root.join(SRCS_DIR).join(&env_ctx.owbm_target);
            if !src.is_dir() {
                anyhow::bail!("源码目录不存在：{}", src.display());
            }
            let mut cmd = Command::new("bash");
            cmd.arg("-c")
                .arg("./scripts/feeds update -a && ./scripts/feeds install -a")
                .current_dir(&src)
                .env_clear().envs(&envs);
            emit_line(&format!(">>> 更新 OpenWrt feeds ({})", src.display()));
            run_child_streaming(cmd, active_pid, emit, log_file)
        }
    }
}

pub struct PipelineRunResult {
    pub success: bool,
    pub exit_code: i32,
    #[allow(dead_code)]
    pub log_path: Option<PathBuf>,
}

pub fn execute_steps(
    root: &Path,
    owbm_bin: &Path,
    pipeline_name: &str,
    env_ctx: &PipelineEnv,
    steps: &[PipelineStep],
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancel: &Arc<AtomicBool>,
    mut on_event: impl FnMut(PipelineEvent) + Send + 'static,
) -> PipelineRunResult {
    let opened = open_pipeline_log(root, pipeline_name);
    let log_path = opened.as_ref().map(|(p, _)| p.clone());
    let log_file = opened.map(|(_, f)| f);

    let on_event_arc: Arc<Mutex<Box<dyn FnMut(PipelineEvent) + Send>>> =
        Arc::new(Mutex::new(Box::new(move |ev| on_event(ev))));

    let emit_line = |msg: String| {
        if let Some(ref f) = log_file {
            if let Ok(mut file) = f.lock() {
                let _ = file.write_all(msg.as_bytes());
            }
        }
        if let Ok(mut cb) = on_event_arc.lock() {
            cb(PipelineEvent::Output(msg));
        }
    };

    let total = steps.len();
    emit_line(format!(
        "=== [流水线] 开始执行：{}（共 {} 步） ===\n",
        pipeline_name, total
    ));
    if let Some(ref p) = log_path {
        emit_line(format!("# 流水线日志：{}\n", p.display()));
    }

    let mut all_ok = true;
    let mut final_code = 0;

    for (idx, step) in steps.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            emit_line(format!(
                "=== [步骤 {}/{}] 跳过（已取消）：{} ===\n",
                idx + 1,
                total,
                step.name
            ));
            if let Ok(mut cb) = on_event_arc.lock() {
                cb(PipelineEvent::StepFinished {
                    index: idx,
                    status: StepRunStatus::Skipped,
                });
            }
            all_ok = false;
            final_code = 130;
            continue;
        }
        if !step.enabled {
            emit_line(format!(
                "=== [步骤 {}/{}] 跳过（已禁用）：{} ===\n",
                idx + 1,
                total,
                step.name
            ));
            if let Ok(mut cb) = on_event_arc.lock() {
                cb(PipelineEvent::StepFinished {
                    index: idx,
                    status: StepRunStatus::Skipped,
                });
            }
            continue;
        }

        emit_line(format!(
            "\n=== [步骤 {}/{}] 开始：{} ===\n",
            idx + 1,
            total,
            step.name
        ));
        if let Ok(mut cb) = on_event_arc.lock() {
            cb(PipelineEvent::StepStarted { index: idx });
        }

        let t0 = Instant::now();
        let cb_clone = on_event_arc.clone();
        let line_cb: Arc<Mutex<Box<dyn FnMut(String) + Send>>> =
            Arc::new(Mutex::new(Box::new(move |line: String| {
                if let Ok(mut cb) = cb_clone.lock() {
                    cb(PipelineEvent::Output(line));
                }
            })));

        let res = execute_single_step(
            root,
            owbm_bin,
            env_ctx,
            step,
            active_pid,
            line_cb,
            log_file.clone(),
        );
        let ms = t0.elapsed().as_millis() as u64;

        match res {
            Ok(0) => {
                emit_line(format!(
                    "=== [步骤 {}/{}] 完成：{}（耗时 {:.1}s，退出码 0） ===\n",
                    idx + 1,
                    total,
                    step.name,
                    ms as f64 / 1000.0
                ));
                if let Ok(mut cb) = on_event_arc.lock() {
                    cb(PipelineEvent::StepFinished {
                        index: idx,
                        status: StepRunStatus::Success(ms),
                    });
                }
            }
            Ok(code) => {
                emit_line(format!(
                    "=== [步骤 {}/{}] 失败：{}（耗时 {:.1}s，退出码 {}） ===\n",
                    idx + 1,
                    total,
                    step.name,
                    ms as f64 / 1000.0,
                    code
                ));
                if let Ok(mut cb) = on_event_arc.lock() {
                    cb(PipelineEvent::StepFinished {
                        index: idx,
                        status: StepRunStatus::Failed(code, ms),
                    });
                }
                if !step.continue_on_error {
                    all_ok = false;
                    final_code = code;
                    break;
                }
                emit_line("警告：已配置失败后继续，进入下一步骤。\n".to_string());
            }
            Err(e) => {
                emit_line(format!(
                    "错误：步骤 {} 执行异常：{:#}\n",
                    step.name, e
                ));
                if let Ok(mut cb) = on_event_arc.lock() {
                    cb(PipelineEvent::StepFinished {
                        index: idx,
                        status: StepRunStatus::Failed(-1, ms),
                    });
                }
                if !step.continue_on_error {
                    all_ok = false;
                    final_code = -1;
                    break;
                }
            }
        }
    }

    emit_line(format!(
        "\n=== [流水线] 结束：{}（{}，退出码 {}） ===\n",
        pipeline_name,
        if all_ok { "成功" } else { "失败" },
        final_code
    ));

    PipelineRunResult {
        success: all_ok,
        exit_code: final_code,
        log_path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;

    #[test]
    fn discovers_scripts_and_interpreters_correctly() {
        let dir = temp_dir_for_test("pipe-scripts");
        let custom = dir.join("targets/demo/custom");
        fs::create_dir_all(&custom).unwrap();
        fs::write(
            custom.join("bash_cp.sh"),
            "#!/usr/bin/env bash\n# 功能：复制固件到目标目录\necho ok\n",
        )
        .unwrap();
        fs::write(
            custom.join("set_lan.sh"),
            "#!/usr/bin/env bash\n# 修改默认 LAN IP\necho lan\n",
        )
        .unwrap();
        fs::write(
            custom.join("python3_pack.py"),
            "#!/usr/bin/env python3\n# 打包固件\nprint('ok')\n",
        )
        .unwrap();

        let list = list_custom_scripts(&dir, "demo");
        assert_eq!(list.len(), 3);
        let cp = list.iter().find(|s| s.file_name == "bash_cp.sh").unwrap();
        assert_eq!(cp.short_name, "cp");
        assert_eq!(cp.interpreter, "bash");
        assert_eq!(cp.description, "复制固件到目标目录");

        let lan = list.iter().find(|s| s.file_name == "set_lan.sh").unwrap();
        assert_eq!(lan.interpreter, "bash");
        assert_eq!(lan.description, "修改默认 LAN IP");

        let py = list.iter().find(|s| s.file_name == "python3_pack.py").unwrap();
        assert_eq!(py.short_name, "pack");
        assert_eq!(py.interpreter, "python3");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pipeline_persistence_and_execution_with_env() {
        let dir = temp_dir_for_test("pipe-run");
        save_custom_script(
            &dir,
            "demo",
            "bash_copy.sh",
            "#!/usr/bin/env bash\necho \"TARGET=$OWBM_OWRT_TARGET FW=$OWBM_FIRMWARE ARG=$1\"\n",
        )
        .unwrap();

        let store = PipelineStore {
            schema: 1,
            pipelines: vec![Pipeline {
                id: "p1".into(),
                name: "复制固件".into(),
                description: "测试流水线".into(),
                enabled: true,
                targets: vec!["mediatek/filogic".into()],
                trigger: PipelineTrigger::PostBuildSuccess,
                steps: vec![
                    PipelineStep {
                        name: "执行复制脚本".into(),
                        enabled: true,
                        kind: StepKind::CustomScript {
                            script: "bash_copy.sh".into(),
                            args: "--release".into(),
                        },
                        continue_on_error: false,
                    },
                    PipelineStep {
                        name: "Shell 后置检查".into(),
                        enabled: true,
                        kind: StepKind::Shell {
                            command: "echo \"BIN=$OWBM_BIN_DIR\"".into(),
                            workdir: StepWorkdir::ProjectRoot,
                        },
                        continue_on_error: false,
                    },
                ],
            }],
        };

        save_pipelines(&dir, "demo", &store).unwrap();
        let loaded = load_pipelines(&dir, "demo");
        assert_eq!(loaded.pipelines.len(), 1);
        assert!(loaded.pipelines[0].matches_target("mediatek/filogic"));
        assert!(!loaded.pipelines[0].matches_target("x86/64"));

        let env = PipelineEnv {
            root: dir.clone(),
            owbm_target: "demo".into(),
            owrt_target: "mediatek/filogic".into(),
            src_dir: dir.join("srcs/demo"),
            firmware: "/tmp/fw.itb".into(),
            build_exit_code: Some(0),
            build_log: String::new(),
        };
        let output = Arc::new(Mutex::new(String::new()));
        let out_c = output.clone();
        let pid = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));

        let res = execute_steps(
            &dir,
            &dir.join("owbm"),
            &loaded.pipelines[0].name,
            &env,
            &loaded.pipelines[0].steps,
            &pid,
            &cancel,
            move |ev| {
                if let PipelineEvent::Output(line) = ev {
                    out_c.lock().unwrap().push_str(&line);
                }
            },
        );
        assert!(res.success);
        assert_eq!(res.exit_code, 0);
        let text = output.lock().unwrap().clone();
        assert!(text.contains("TARGET=mediatek/filogic FW=/tmp/fw.itb ARG=--release"), "out={text}");
        assert!(text.contains("BIN="), "out={text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn five_stage_source_init_defconfig_and_download_steps() {
        let dir = temp_dir_for_test("pipe-5stage");
        let remote = dir.join("remote-src");
        let work = dir.join("work-src");
        let ws = dir.join("ws");

        let git = |cwd: &Path, args: &[&str]| {
            let st = Command::new("git")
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
        git(&work, &["checkout", "-b", "master"]);
        fs::write(
            work.join("Makefile"),
            "defconfig:\n\t@echo DEFCONFIG_RAN\ndownload:\n\t@mkdir -p dl && dd if=/dev/zero of=dl/ok.tar.gz bs=2048 count=1 2>/dev/null && echo tiny > dl/bad.tar.gz && echo DOWNLOAD_RAN\n",
        )
        .unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "init"]);
        git(&work, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&work, &["push", "-u", "origin", "master"]);

        // Set up owbm workspace with source.json and an archive .config
        fs::create_dir_all(ws.join("targets/demo/test_a")).unwrap();
        fs::write(ws.join(".config"), "CONFIG_TARGET=demo\nCONFIG_OWRT_TARGET=test/a\n").unwrap();
        fs::write(
            ws.join("targets/demo/source.json"),
            serde_json::to_string(&SourceConfig {
                url: remote.to_str().unwrap().to_string(),
                revision: "master".into(),
            })
            .unwrap(),
        )
        .unwrap();
        fs::write(
            ws.join("targets/demo/test_a/.config"),
            "CONFIG_TARGET_test_a=y\n",
        )
        .unwrap();

        let env = PipelineEnv {
            root: ws.clone(),
            owbm_target: "demo".into(),
            owrt_target: "test/a".into(),
            src_dir: ws.join("srcs/demo"),
            firmware: String::new(),
            build_exit_code: None,
            build_log: String::new(),
        };

        let steps = vec![
            PipelineStep {
                name: "下载源码".into(),
                enabled: true,
                kind: StepKind::SourceInit { force_reclone: false },
                continue_on_error: false,
            },
            PipelineStep {
                name: "生成配置".into(),
                enabled: true,
                kind: StepKind::Defconfig,
                continue_on_error: false,
            },
            PipelineStep {
                name: "下载依赖".into(),
                enabled: true,
                kind: StepKind::Download { args: "-j2".into() },
                continue_on_error: false,
            },
        ];

        let out = Arc::new(Mutex::new(String::new()));
        let out_c = out.clone();
        let pid = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let res = execute_steps(
            &ws,
            &ws.join("owbm"),
            "5stage-test",
            &env,
            &steps,
            &pid,
            &cancel,
            move |ev| {
                if let PipelineEvent::Output(line) = ev {
                    out_c.lock().unwrap().push_str(&line);
                }
            },
        );
        assert!(res.success, "output={}", out.lock().unwrap());
        assert!(ws.join("srcs/demo/.config").is_file(), "archive .config should be restored on clone");
        let text = out.lock().unwrap().clone();
        assert!(text.contains("DEFCONFIG_RAN"), "out={text}");
        assert!(text.contains("DOWNLOAD_RAN"), "out={text}");
        assert!(text.contains("小于 1KB"), "should warn about tiny dl file, out={text}");

        // Second run of SourceInit without force_reclone performs git pull --ff-only
        let out2 = Arc::new(Mutex::new(String::new()));
        let out2_c = out2.clone();
        let res2 = execute_steps(
            &ws,
            &ws.join("owbm"),
            "5stage-pull",
            &env,
            &steps[..1],
            &pid,
            &cancel,
            move |ev| {
                if let PipelineEvent::Output(line) = ev {
                    out2_c.lock().unwrap().push_str(&line);
                }
            },
        );
        assert!(res2.success, "out2={}", out2.lock().unwrap());
        assert!(out2.lock().unwrap().contains("git pull --ff-only"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_crlf_sets_exec_mode_and_parses_drvfs_mounts() {
        let dir = temp_dir_for_test("pipe-perms-drvfs");
        let saved = save_custom_script(
            &dir,
            "demo",
            "set_lan.sh",
            "#!/usr/bin/env bash\r\necho ok\r\n",
        )
        .unwrap();
        let disk = fs::read_to_string(&saved).unwrap();
        assert!(!disk.contains('\r'), "CRLF must be normalized to LF");
        let mode = fs::metadata(&saved).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "script should be executable (0755)");

        // find_custom_script resolves by exact filename, stem, and legacy underscore tail
        assert_eq!(find_custom_script(&dir, "demo", "set_lan.sh").unwrap().interpreter, "bash");
        assert_eq!(find_custom_script(&dir, "demo", "set_lan").unwrap().file_name, "set_lan.sh");
        assert_eq!(find_custom_script(&dir, "demo", "lan").unwrap().file_name, "set_lan.sh");

        let sample_mounts = "\
none /mnt/wsl tmpfs rw,relatime 0 0\n\
A:\\134 /mnt/a 9p rw,noatime,aname=drvfs;path=A:\\;uid=1000;gid=1000 0 0\n\
B:\\134 /mnt/b 9p rw,noatime,aname=drvfs;path=B:\\;uid=1000;gid=1000 0 0\n\
drivers /usr/lib/wsl/drivers 9p ro,aname=drivers 0 0\n\
C:\\134 /mnt/c 9p rw,noatime,aname=drvfs;path=C:\\;uid=1000;gid=1000 0 0\n";
        let parsed = parse_wsl_drvfs_mounts(sample_mounts);
        assert_eq!(
            parsed,
            vec![
                ("A:\\".to_string(), PathBuf::from("/mnt/a")),
                ("B:\\".to_string(), PathBuf::from("/mnt/b")),
                ("C:\\".to_string(), PathBuf::from("/mnt/c")),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
