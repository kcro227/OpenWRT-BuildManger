use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const ENV_BEGIN_MARKER: &[u8] = b"__OWBM_ENV_BEGIN__\0";
const ENV_END_MARKER: &[u8] = b"__OWBM_ENV_END__\0";
const SHELL_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

const IGNORED_SHELL_VARS: &[&str] = &[
    "_",
    "SHLVL",
    "PWD",
    "OLDPWD",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "PROMPT_COMMAND",
    "BASH_EXECUTION_STRING",
    "HISTFILE",
    "HISTSIZE",
    "HISTFILESIZE",
    "HISTCONTROL",
    "PIPESTATUS",
    "FUNCNAME",
    "LINENO",
    "RANDOM",
    "SECONDS",
    "COLUMNS",
    "LINES",
    "TERM",
];

const STANDARD_POSIX_PATHS: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

#[derive(Debug, Clone)]
pub struct ResolvedBuildEnv {
    pub vars: BTreeMap<String, String>,
    pub shell_loaded: bool,
    pub shell_path: String,
    pub dropped_path_entries: Vec<String>,
}

impl ResolvedBuildEnv {
    /// Human-readable one-line summary for task logs.
    pub fn diagnostic_summary(&self) -> String {
        let path_count = self
            .vars
            .get("PATH")
            .map(|p| p.split(':').filter(|s| !s.is_empty()).count())
            .unwrap_or(0);
        let src = if self.shell_loaded {
            format!("已同步登录/交互 Shell 环境 ({})", self.shell_path)
        } else {
            "沿用当前进程环境".to_string()
        };
        if self.dropped_path_entries.is_empty() {
            format!("[env] {src}，PATH 共 {path_count} 项（已兼容 OpenWrt）")
        } else {
            let preview: Vec<&str> = self
                .dropped_path_entries
                .iter()
                .take(3)
                .map(|s| s.as_str())
                .collect();
            let more = if self.dropped_path_entries.len() > 3 {
                format!(" 等共 {} 项", self.dropped_path_entries.len())
            } else {
                String::new()
            };
            format!(
                "[env] {src}；已自动过滤含空格/相对 PATH 项以防 OpenWrt 构建报错：{}{}（保留 {path_count} 项）",
                preview.join(", "),
                more
            )
        }
    }
}

#[derive(Debug, Clone)]
struct CachedShellEnv {
    fingerprint: Vec<(PathBuf, Option<SystemTime>)>,
    shell_path: String,
    vars: BTreeMap<String, String>,
}

static SHELL_ENV_CACHE: OnceLock<Mutex<Option<CachedShellEnv>>> = OnceLock::new();

pub fn shell_env_disabled_by_env() -> bool {
    matches!(
        std::env::var("OWBM_NO_SHELL_ENV").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes")
    )
}

fn detect_user_shell() -> String {
    if let Ok(sh) = std::env::var("SHELL") {
        let p = Path::new(&sh);
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if matches!(name, "bash" | "zsh") {
                    return sh;
                }
            }
        }
    }
    if Path::new("/bin/bash").is_file() {
        "/bin/bash".to_string()
    } else if Path::new("/usr/bin/bash").is_file() {
        "/usr/bin/bash".to_string()
    } else {
        "/bin/sh".to_string()
    }
}

fn rc_fingerprint(workspace_root: Option<&Path>) -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut files = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        for name in [".bashrc", ".profile", ".bash_profile", ".zshrc", ".zprofile"] {
            files.push(h.join(name));
        }
    }
    if let Some(root) = workspace_root {
        files.push(root.join("scripts/env.sh"));
    }
    files
        .into_iter()
        .map(|p| {
            let mt = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
            (p, mt)
        })
        .collect()
}

/// Extract NUL-separated `KEY=VALUE` pairs between `ENV_BEGIN_MARKER` and `ENV_END_MARKER`.
pub fn parse_marked_env_bytes(raw: &[u8]) -> Result<BTreeMap<String, String>> {
    let start_pos = find_subslice(raw, ENV_BEGIN_MARKER)
        .context("未能从登录 Shell 输出中定位环境变量起始标记")?
        + ENV_BEGIN_MARKER.len();
    let tail = &raw[start_pos..];
    let end_pos = find_subslice(tail, ENV_END_MARKER)
        .context("未能从登录 Shell 输出中定位环境变量结束标记")?;
    let body = &tail[..end_pos];

    let mut vars = BTreeMap::new();
    for entry in body.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(eq_idx) = entry.iter().position(|&b| b == b'=') else {
            continue;
        };
        let key = String::from_utf8_lossy(&entry[..eq_idx]).into_owned();
        if key.is_empty() || IGNORED_SHELL_VARS.contains(&key.as_str()) {
            continue;
        }
        let val = String::from_utf8_lossy(&entry[eq_idx + 1..]).into_owned();
        vars.insert(key, val);
    }
    Ok(vars)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Spawn user's shell in login+interactive mode (`-lic`) with stdin=/dev/null and 5s timeout
/// so `~/.profile` and `~/.bashrc` (even with `case $- in *i*)`) execute cleanly.
pub fn load_login_interactive_shell_env() -> Result<(String, BTreeMap<String, String>)> {
    let shell = detect_user_shell();
    let script = "printf '__OWBM_ENV_BEGIN__\\0'; env -0; printf '__OWBM_ENV_END__\\0'";

    let mut cmd = Command::new(&shell);
    if shell.ends_with("bash") || shell.ends_with("zsh") {
        cmd.args(["-lic", script]);
    } else {
        cmd.args(["-lc", script]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("启动登录 Shell '{shell}' 读取环境变量失败"))?;

    let mut stdout = child.stdout.take().context("无法读取登录 Shell stdout")?;
    let reader = thread::spawn(move || {
        let mut buf = Vec::with_capacity(8192);
        let _ = stdout.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + SHELL_PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    anyhow::bail!(
                        "加载登录 Shell ({shell} -lic) 超时（>{}s），请检查 ~/.bashrc 是否有阻塞等待输入的命令",
                        SHELL_PROBE_TIMEOUT.as_secs()
                    );
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => anyhow::bail!("等待登录 Shell 结束失败: {e}"),
        }
    };

    let bytes = reader.join().unwrap_or_default();
    if !status.success() && bytes.is_empty() {
        anyhow::bail!("登录 Shell ({shell}) 退出异常: {status}");
    }
    let vars = parse_marked_env_bytes(&bytes)?;
    Ok((shell, vars))
}

/// Sanitize `PATH` for OpenWrt builds:
/// OpenWrt's `rules.mk` splits `$(PATH)` on whitespace, which breaks `find -execdir`
/// whenever any entry contains spaces (e.g. `/mnt/c/Program Files/...` or `Microsoft VS Code/bin`)
/// or is a relative path (`.`, `./`, etc.).
pub fn sanitize_openwrt_path(raw_path: &str, workspace_root: Option<&Path>) -> (String, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let mut seen_kept = HashSet::new();
    let mut seen_dropped = HashSet::new();

    for seg in raw_path.split(':') {
        if seg.is_empty() {
            continue;
        }
        let has_ws = seg.chars().any(|c| c.is_ascii_whitespace());
        let is_abs = seg.starts_with('/');
        if !is_abs || has_ws {
            if seen_dropped.insert(seg.to_string()) {
                dropped.push(seg.to_string());
            }
            continue;
        }
        let normalized = seg.trim_end_matches('/');
        let key = if normalized.is_empty() { "/" } else { normalized };
        if seen_kept.insert(key.to_string()) {
            kept.push(seg.to_string());
        }
    }

    // Ensure workspace_root is in PATH (when space-free) so scripts/pipelines can invoke `owbm` directly
    if let Some(root) = workspace_root {
        if let Some(root_str) = root.to_str() {
            if root_str.starts_with('/')
                && !root_str.chars().any(|c| c.is_ascii_whitespace())
                && root.is_dir()
            {
                let key = root_str.trim_end_matches('/').to_string();
                if seen_kept.insert(key) {
                    kept.insert(0, root_str.to_string());
                }
            }
        }
    }

    // Ensure standard POSIX paths remain available
    for std_dir in STANDARD_POSIX_PATHS {
        if seen_kept.insert((*std_dir).to_string()) {
            kept.push((*std_dir).to_string());
        }
    }

    (kept.join(":"), dropped)
}

/// Hydrate current process environment from `~/.profile` + `~/.bashrc` once on startup.
/// MUST be called while the process is still single-threaded (before spawning Tokio worker threads).
pub fn hydrate_process_env_from_login_shell(
    workspace_root: Option<&Path>,
) -> Result<(String, usize)> {
    let (shell, vars) = load_login_interactive_shell_env()?;
    let count = vars.len();

    for (k, v) in &vars {
        std::env::set_var(k, v);
    }

    let cache = SHELL_ENV_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(CachedShellEnv {
            fingerprint: rc_fingerprint(workspace_root),
            shell_path: shell.clone(),
            vars,
        });
    }

    Ok((shell, count))
}

/// Resolve the full environment for running OpenWrt build / pipeline / script tasks.
/// Automatically re-reads `~/.bashrc` / `~/.profile` / `scripts/env.sh` if any of their mtimes changed,
/// then sanitizes `PATH` to remove whitespace & relative entries that break OpenWrt Makefiles.
pub fn resolve_build_env_for_workspace(
    workspace_root: &Path,
    use_shell_env: bool,
) -> ResolvedBuildEnv {
    let mut shell_loaded = false;
    let mut shell_path = detect_user_shell();
    let mut vars: BTreeMap<String, String> = BTreeMap::new();

    if use_shell_env && !shell_env_disabled_by_env() {
        let fp = rc_fingerprint(Some(workspace_root));
        let cache = SHELL_ENV_CACHE.get_or_init(|| Mutex::new(None));

        let cached_hit = cache
            .lock()
            .ok()
            .and_then(|g| g.as_ref().filter(|c| c.fingerprint == fp).cloned());

        if let Some(hit) = cached_hit {
            shell_loaded = true;
            shell_path = hit.shell_path;
            vars = hit.vars;
        } else if let Ok((sh, fresh)) = load_login_interactive_shell_env() {
            shell_loaded = true;
            shell_path = sh.clone();
            vars = fresh.clone();
            if let Ok(mut guard) = cache.lock() {
                *guard = Some(CachedShellEnv {
                    fingerprint: fp,
                    shell_path: sh,
                    vars: fresh,
                });
            }
        }
    }

    if !shell_loaded {
        for (k, v) in std::env::vars() {
            vars.insert(k, v);
        }
    } else if !vars.contains_key("TERM") {
        if let Ok(term) = std::env::var("TERM") {
            vars.insert("TERM".to_string(), term);
        }
    }

    let raw_path = vars.get("PATH").cloned().unwrap_or_default();
    let (clean_path, dropped) = sanitize_openwrt_path(&raw_path, Some(workspace_root));
    vars.insert("PATH".to_string(), clean_path);

    // Enable rich terminal diagnostic colors safely (without polluting stdout-parsed Makefiles)
    vars.entry("TERM".to_string())
        .or_insert_with(|| "xterm-256color".to_string());
    vars.entry("GCC_COLORS".to_string())
        .or_insert_with(|| "error=01;31:warning=01;35:note=01;36:caret=01;32:locus=01:quote=01".to_string());
    vars.entry("CARGO_TERM_COLOR".to_string())
        .or_insert_with(|| "always".to_string());

    ResolvedBuildEnv {
        vars,
        shell_loaded,
        shell_path,
        dropped_path_entries: dropped,
    }
}

/// Apply a resolved build environment cleanly to a `Command`, respecting any `unset` in `~/.bashrc`.
pub fn apply_build_env_to_command(cmd: &mut Command, resolved: &ResolvedBuildEnv) {
    cmd.env_clear();
    cmd.envs(&resolved.vars);
}

/// Convenience helper for CLI commands (which already run in the user's interactive terminal):
/// keep current terminal environment, only sanitize `PATH` if it contains spaces or relative entries.
pub fn apply_sanitized_current_path(cmd: &mut Command, workspace_root: Option<&Path>) -> Vec<String> {
    let raw = std::env::var("PATH").unwrap_or_default();
    let (clean, dropped) = sanitize_openwrt_path(&raw, workspace_root);
    if !dropped.is_empty() || clean != raw {
        cmd.env("PATH", clean);
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nul_env_ignoring_bashrc_echo_banners() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"owbm \xe5\xb7\xb2\xe5\x8a\xa0\xe5\x85\xa5 PATH\n");
        raw.extend_from_slice(ENV_BEGIN_MARKER);
        raw.extend_from_slice(b"HOME=/home/ikun\0");
        raw.extend_from_slice(b"PATH=/home/ikun/openwrt:/usr/bin\0");
        raw.extend_from_slice(b"HTTP_PROXY=http://127.0.0.1:7890\0");
        raw.extend_from_slice(b"MULTILINE=line1\nline2\0");
        raw.extend_from_slice(b"SHLVL=3\0");
        raw.extend_from_slice(b"_=/usr/bin/env\0");
        raw.extend_from_slice(ENV_END_MARKER);
        raw.extend_from_slice(b"trailing noise\n");

        let parsed = parse_marked_env_bytes(&raw).expect("parse env");
        assert_eq!(parsed.get("HOME").map(String::as_str), Some("/home/ikun"));
        assert_eq!(
            parsed.get("HTTP_PROXY").map(String::as_str),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parsed.get("MULTILINE").map(String::as_str),
            Some("line1\nline2")
        );
        assert!(!parsed.contains_key("SHLVL"));
        assert!(!parsed.contains_key("_"));
    }

    #[test]
    fn sanitizes_windows_space_paths_and_relative_paths_for_openwrt() {
        let raw = "/home/ikun/openwrt:/usr/local/bin:/mnt/c/Program Files/python/python314/Scripts/:/mnt/c/UsrAPP/Microsoft VS Code/bin:.:./bin:/usr/bin:/usr/local/bin";
        let (clean, dropped) = sanitize_openwrt_path(raw, None);
        assert!(!clean.contains(' '), "clean PATH must contain no spaces: {clean}");
        assert!(clean.starts_with("/home/ikun/openwrt:/usr/local/bin:/usr/bin"));
        assert!(dropped.contains(&"/mnt/c/Program Files/python/python314/Scripts/".to_string()));
        assert!(dropped.contains(&"/mnt/c/UsrAPP/Microsoft VS Code/bin".to_string()));
        assert!(dropped.contains(&".".to_string()));
        assert!(dropped.contains(&"./bin".to_string()));
        assert_eq!(
            clean.split(':').filter(|s| *s == "/usr/local/bin").count(),
            1
        );
    }

    #[test]
    fn loads_real_login_interactive_shell_env() {
        let (sh, vars) = load_login_interactive_shell_env().expect("load shell env");
        assert!(!sh.is_empty());
        assert!(vars.contains_key("PATH"));
        assert!(vars.contains_key("HOME"));
    }
}
