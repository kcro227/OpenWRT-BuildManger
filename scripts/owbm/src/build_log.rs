use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::app::INTERRUPTED;

pub const BUILD_LOG_DIR: &str = "logs/build";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildMeta {
    pub schema: u32,
    pub id: String,
    pub started_at: String,
    pub started_epoch: u64,
    pub ended_at: String,
    pub ended_epoch: u64,
    pub duration_ms: u64,
    pub argv: Vec<String>,
    pub owbm_target: String,
    pub owrt_target: String,
    pub src_dir: String,
    pub src_config: String,
    pub archive_config: String,
    pub dirty_before: bool,
    pub src_config_sha256: String,
    pub archive_config_sha256: String,
    pub source_git_branch: String,
    pub source_git_head: String,
    pub source_git_dirty: usize,
    pub owbm_git_head: String,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub interrupted: bool,
    pub log_file: String,
    pub hostname: String,
    pub kernel: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct BuildRun {
    pub id: String,
    pub dir: PathBuf,
    pub log_path: PathBuf,
    pub meta_path: PathBuf,
    pub meta: BuildMeta,
}

#[derive(Debug, Clone)]
pub struct LoggedOutcome {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub interrupted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveBuild {
    pub pid: i32,
    pub cmdline: String,
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn stamp_to_iso(stamp: &str) -> String {
    let b = stamp.as_bytes();
    if b.len() == 15 && b[8] == b'-' {
        format!(
            "{}-{}-{} {}:{}:{} UTC",
            &stamp[0..4],
            &stamp[4..6],
            &stamp[6..8],
            &stamp[9..11],
            &stamp[11..13],
            &stamp[13..15]
        )
    } else {
        stamp.to_string()
    }
}

pub fn build_log_root(root: &Path) -> PathBuf {
    root.join(BUILD_LOG_DIR)
}

fn unique_run_dir(log_root: &Path, base: &str) -> PathBuf {
    let mut p = log_root.join(base);
    if !p.exists() {
        return p;
    }
    for n in 2..10_000u32 {
        p = log_root.join(format!("{}-{}", base, n));
        if !p.exists() {
            return p;
        }
    }
    p
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn git_dirty_count(dir: &Path) -> usize {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.is_empty())
                .count()
        })
        .unwrap_or(0)
}

pub fn start_build_run(root: &Path, owbm: &str, owrt: &str, argv: Vec<String>) -> Result<BuildRun> {
    let fields: HashMap<String, String> = crate::status::status_fields_at(root)?
        .into_iter()
        .collect();
    let src_dir = fields.get("SRC_DIR").cloned().unwrap_or_default();
    let src_config = fields.get("SRC_CONFIG").cloned().unwrap_or_default();
    let archive_config = fields.get("ARCHIVE_CONFIG").cloned().unwrap_or_default();
    let dirty = fields.get("DIRTY").map(|v| v == "true").unwrap_or(true);

    let src_sha = crate::owrt::sha256_file(Path::new(&src_config))?.unwrap_or_default();
    let arc_sha = crate::owrt::sha256_file(Path::new(&archive_config))?.unwrap_or_default();

    let now = now_epoch();
    let stamp = crate::owrt::fmt_utc(now);
    let slug = if owrt.is_empty() {
        "none".to_string()
    } else {
        owrt.replace('/', "_")
    };
    let base = format!("{}-{}-{}", stamp, owbm, slug);
    let log_root = build_log_root(root);
    fs::create_dir_all(&log_root)
        .with_context(|| format!("创建 {} 失败", log_root.display()))?;
    let dir = unique_run_dir(&log_root, &base);
    fs::create_dir_all(&dir).with_context(|| format!("创建 {} 失败", dir.display()))?;

    let id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&base)
        .to_string();
    let log_path = dir.join("build.log");
    let meta_path = dir.join("meta.json");

    let hostname = fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap_or_default()
        .trim()
        .to_string();
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")
        .unwrap_or_default()
        .trim()
        .to_string();

    let src_path = Path::new(&src_dir);
    let source_git_branch = git_out(src_path, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let source_git_head = git_out(src_path, &["rev-parse", "HEAD"]);
    let source_git_dirty = git_dirty_count(src_path);
    let meta = BuildMeta {
        schema: 1,
        id: id.clone(),
        started_at: stamp_to_iso(&stamp),
        started_epoch: now,
        ended_at: String::new(),
        ended_epoch: 0,
        duration_ms: 0,
        argv,
        owbm_target: owbm.to_string(),
        owrt_target: owrt.to_string(),
        src_dir,
        src_config,
        archive_config,
        dirty_before: dirty,
        src_config_sha256: src_sha,
        archive_config_sha256: arc_sha,
        source_git_branch,
        source_git_head,
        source_git_dirty,
        owbm_git_head: git_out(root, &["rev-parse", "HEAD"]),
        exit_code: None,
        success: false,
        interrupted: false,
        log_file: log_path.display().to_string(),
        hostname,
        kernel,
    };

    let header = format!(
        "# owbm build log\n# id: {}\n# started: {}\n# argv: {}\n# owbm_target: {}\n# owrt_target: {}\n# src_dir: {}\n# dirty_before: {}\n# src_config_sha256: {}\n# archive_config_sha256: {}\n# source_git: {}@{}\n\n",
        meta.id,
        meta.started_at,
        meta.argv.join(" "),
        meta.owbm_target,
        meta.owrt_target,
        meta.src_dir,
        meta.dirty_before,
        meta.src_config_sha256,
        meta.archive_config_sha256,
        meta.source_git_branch,
        meta.source_git_head
    );
    fs::write(&log_path, header).with_context(|| format!("写入 {} 失败", log_path.display()))?;
    write_meta(&meta_path, &meta)?;

    Ok(BuildRun {
        id,
        dir,
        log_path,
        meta_path,
        meta,
    })
}

pub fn write_meta(path: &Path, meta: &BuildMeta) -> Result<()> {
    let s = serde_json::to_string_pretty(meta)?;
    fs::write(path, s).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(())
}

pub fn read_meta(dir: &Path) -> Option<BuildMeta> {
    let s = fs::read_to_string(dir.join("meta.json")).ok()?;
    serde_json::from_str(&s).ok()
}

pub fn list_runs(root: &Path, limit: usize) -> Vec<BuildMeta> {
    let mut out = Vec::new();
    let rootdir = build_log_root(root);
    let Ok(rd) = fs::read_dir(&rootdir) else {
        return out;
    };
    for e in rd.flatten() {
        if !e.path().is_dir() {
            continue;
        }
        if let Some(m) = read_meta(&e.path()) {
            out.push(m);
        }
    }
    out.sort_by(|a, b| {
        b.started_epoch
            .cmp(&a.started_epoch)
            .then_with(|| b.id.cmp(&a.id))
    });
    out.truncate(limit);
    out
}

pub fn append_log_line(log_path: &Path, line: &str) {
    if let Ok(mut f) = OpenOptions::new()
        .append(true)
        .create(true)
        .open(log_path)
    {
        let _ = writeln!(f, "{}", line);
    }
}

fn spawn_pump<R: Read + Send + 'static>(
    mut reader: R,
    log: Arc<Mutex<File>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = std::io::stdout().write_all(&buf[..n]);
                    let _ = std::io::stdout().flush();
                    if let Ok(mut f) = log.lock() {
                        let _ = f.write_all(&buf[..n]);
                    }
                }
                Err(_) => break,
            }
        }
    })
}

pub fn run_logged_command(command: &mut Command, log_path: &Path) -> Result<LoggedOutcome> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("打开日志 {} 失败", log_path.display()))?;
    let log = Arc::new(Mutex::new(file));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().context("启动子进程失败")?;
    let out = child.stdout.take().context("无法获取子进程 stdout")?;
    let err = child.stderr.take().context("无法获取子进程 stderr")?;
    let t1 = spawn_pump(out, log.clone());
    let t2 = spawn_pump(err, log.clone());

    let mut interrupted = false;
    let status = loop {
        match child.try_wait().context("等待子进程失败")? {
            Some(s) => break s,
            None => {
                if !interrupted && INTERRUPTED.load(Ordering::SeqCst) {
                    interrupted = true;
                    println!("收到中断信号，正在终止 make...");
                    let _ = nix::sys::signal::kill(
                        nix::unistd::Pid::from_raw(child.id() as i32),
                        nix::sys::signal::Signal::SIGINT,
                    );
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    };
    let _ = t1.join();
    let _ = t2.join();
    if let Ok(mut f) = log.lock() {
        let _ = f.write_all(b"\n");
    }

    Ok(LoggedOutcome {
        exit_code: status.code(),
        success: status.success() && !interrupted,
        interrupted,
    })
}

pub fn finish_build_run(run: &mut BuildRun, outcome: Option<&LoggedOutcome>) -> BuildMeta {
    let now = now_epoch();
    run.meta.ended_epoch = now;
    run.meta.ended_at = stamp_to_iso(&crate::owrt::fmt_utc(now));
    run.meta.duration_ms = now.saturating_sub(run.meta.started_epoch) * 1000;
    let (code, success, interrupted) = match outcome {
        Some(o) => (o.exit_code, o.success, o.interrupted),
        None => (None, false, false),
    };
    run.meta.exit_code = code;
    run.meta.success = success;
    run.meta.interrupted = interrupted;
    let footer = format!(
        "# finished: {}\n# duration_ms: {}\n# exit_code: {:?}\n# success: {}\n# interrupted: {}\n",
        run.meta.ended_at, run.meta.duration_ms, code, success, interrupted
    );
    let _ = OpenOptions::new()
        .append(true)
        .open(&run.log_path)
        .and_then(|mut f| f.write_all(footer.as_bytes()));
    let _ = write_meta(&run.meta_path, &run.meta);
    run.meta.clone()
}

pub fn find_active_builds(root: &Path, exclude_pid: i32) -> Vec<ActiveBuild> {
    let mut out = Vec::new();
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let Ok(rd) = fs::read_dir("/proc") else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(pid_s) = name.to_str() else { continue };
        let Ok(pid) = pid_s.parse::<i32>() else { continue };
        if pid == exclude_pid {
            continue;
        }
        let Ok(raw) = fs::read(format!("/proc/{}/cmdline", pid)) else { continue };
        let parts: Vec<String> = raw
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .collect();
        if parts.len() < 2 {
            continue;
        }
        let exe = Path::new(&parts[0])
            .file_name()
            .and_then(|x| x.to_str())
            .unwrap_or("");
        if exe != "owbm" || parts[1] != "build" {
            continue;
        }
        let cwd_ok = fs::read_link(format!("/proc/{}/cwd", pid))
            .map(|c| c == root)
            .unwrap_or(false);
        if cwd_ok {
            out.push(ActiveBuild {
                pid,
                cmdline: parts.join(" "),
            });
        }
    }
    out.sort_by_key(|a| a.pid);
    out
}

pub fn find_active_build(root: &Path, exclude_pid: i32) -> Option<ActiveBuild> {
    find_active_builds(root, exclude_pid).into_iter().next()
}

pub fn print_logs(limit: usize, json: bool) -> Result<()> {
    let root = std::env::current_dir().context("无法获取当前工作目录")?;
    let runs = list_runs(&root, limit);
    if json {
        println!("{}", serde_json::to_string_pretty(&runs)?);
        return Ok(());
    }
    if runs.is_empty() {
        println!("还没有构建日志（logs/build/）");
        return Ok(());
    }
    for m in runs {
        let state = if m.success {
            "成功"
        } else if m.interrupted {
            "中断"
        } else {
            "失败"
        };
        let extra: Vec<&str> = m.argv.iter().skip(2).map(|s| s.as_str()).collect();
        let code = match m.exit_code {
            Some(c) => c.to_string(),
            None => "-".to_string(),
        };
        println!(
            "{}  {}  {}ms  exit={}  {}",
            m.id,
            state,
            m.duration_ms,
            code,
            extra.join(" ")
        );
        println!("    {}", m.log_file);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "owbm-buildlog-test-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn fake_meta(id: &str, epoch: u64) -> BuildMeta {
        BuildMeta {
            schema: 1,
            id: id.to_string(),
            started_at: String::new(),
            started_epoch: epoch,
            ended_at: String::new(),
            ended_epoch: 0,
            duration_ms: 0,
            argv: vec!["owbm".into(), "build".into()],
            owbm_target: "immortal".into(),
            owrt_target: "mediatek/filogic".into(),
            src_dir: String::new(),
            src_config: String::new(),
            archive_config: String::new(),
            dirty_before: false,
            src_config_sha256: String::new(),
            archive_config_sha256: String::new(),
            source_git_branch: String::new(),
            source_git_head: String::new(),
            source_git_dirty: 0,
            owbm_git_head: String::new(),
            exit_code: None,
            success: false,
            interrupted: false,
            log_file: String::new(),
            hostname: String::new(),
            kernel: String::new(),
        }
    }

    #[test]
    fn test_unique_run_dir() {
        let d = temp_dir("unique");
        let a = unique_run_dir(&d, "20260101-000000-x-y");
        fs::create_dir_all(&a).unwrap();
        let b = unique_run_dir(&d, "20260101-000000-x-y");
        assert_ne!(a, b);
        assert_eq!(b.file_name().unwrap().to_str().unwrap(), "20260101-000000-x-y-2");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn test_stamp_to_iso() {
        assert_eq!(stamp_to_iso("20261217-205514"), "2026-12-17 20:55:14 UTC");
    }

    #[test]
    fn test_meta_roundtrip() {
        let d = temp_dir("meta");
        let meta = fake_meta("id1", 100);
        write_meta(&d.join("meta.json"), &meta).unwrap();
        let back = read_meta(&d).unwrap();
        assert_eq!(back.id, "id1");
        assert_eq!(back.started_epoch, 100);
        assert_eq!(back.argv, vec!["owbm".to_string(), "build".to_string()]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn test_list_runs_sorted() {
        let d = temp_dir("list");
        for (id, ep) in [("a", 100u64), ("b", 300u64), ("c", 200u64)] {
            let sub = d.join("logs/build").join(id);
            fs::create_dir_all(&sub).unwrap();
            write_meta(&sub.join("meta.json"), &fake_meta(id, ep)).unwrap();
        }
        let runs = list_runs(&d, 10);
        let ids: Vec<_> = runs.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["b", "c", "a"]);
        assert_eq!(list_runs(&d, 2).len(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn test_run_logged_command_captures_output() {
        let d = temp_dir("logcmd");
        let log = d.join("build.log");
        let mut c = Command::new("sh");
        c.arg("-c").arg("echo out-line; echo err-line >&2; exit 3");
        let out = run_logged_command(&mut c, &log).unwrap();
        assert_eq!(out.exit_code, Some(3));
        assert!(!out.success);
        assert!(!out.interrupted);
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("out-line"));
        assert!(text.contains("err-line"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn test_run_logged_command_large_output() {
        let d = temp_dir("logbig");
        let log = d.join("build.log");
        let mut c = Command::new("sh");
        c.arg("-c").arg("i=0; while [ $i -lt 6000 ]; do echo line-$i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done");
        let out = run_logged_command(&mut c, &log).unwrap();
        assert!(out.success);
        assert!(fs::metadata(&log).unwrap().len() > 200_000);
        let _ = fs::remove_dir_all(&d);
    }
}
