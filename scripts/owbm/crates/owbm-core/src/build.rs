use anyhow::{Context, Result};
use nix::sys::signal::{killpg, Signal};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::constants::{CONFIG_FILE, SRCS_DIR, SourceConfig, TARGETS_DIR};
use crate::spool::LogStream;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildStagesStatus {
    pub owbm_target: String,
    pub owrt_target: String,
    pub src_dir: String,
    pub source_exists: bool,
    pub source_config: Option<SourceConfig>,
    pub feeds_ready: bool,
    pub config_exists: bool,
    pub config_dirty: bool,
    pub dl_file_count: usize,
    pub dl_tiny_count: usize,
    pub dl_tiny_files: Vec<String>,
    pub latest_firmware: Option<String>,
}

pub fn check_build_stages_at(root: &Path) -> Result<BuildStagesStatus> {
    let snap = crate::status::status_snapshot_at(root, false)?;
    let src = Path::new(&snap.src_dir);
    let source_config = if !snap.owbm_target.is_empty() {
        crate::targets::read_source_config_at(root, &snap.owbm_target).ok().flatten()
    } else {
        None
    };
    let feeds_ready = snap.src_exists
        && src.join("feeds").is_dir()
        && src.join("tmp/.config-package.in").is_file();

    let mut dl_file_count = 0usize;
    let mut dl_tiny_files = Vec::new();
    let dl_dir = src.join("dl");
    if dl_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&dl_dir) {
            for e in rd.flatten() {
                if let Ok(md) = e.metadata() {
                    if md.is_file() {
                        dl_file_count += 1;
                        if md.len() < 1024 {
                            if let Some(n) = e.file_name().to_str() {
                                dl_tiny_files.push(n.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    dl_tiny_files.sort();
    let dl_tiny_count = dl_tiny_files.len();

    Ok(BuildStagesStatus {
        owbm_target: snap.owbm_target,
        owrt_target: snap.owrt_target,
        src_dir: snap.src_dir,
        source_exists: snap.src_exists,
        source_config,
        feeds_ready,
        config_exists: snap.src_config_exists,
        config_dirty: snap.dirty,
        dl_file_count,
        dl_tiny_count,
        dl_tiny_files,
        latest_firmware: (!snap.firmware_path.is_empty()).then_some(snap.firmware_path),
    })
}

#[derive(Debug, Clone)]
pub struct StreamOutcome {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub interrupted: bool,
    pub duration_ms: u64,
}

/// Run a command in its own process group (`setpgid(0, 0)`) and stream stdout/stderr lines
/// via `on_line`. When `cancel` flips to `true`, sends SIGINT -> SIGTERM -> SIGKILL to the
/// entire process group so `make` child trees never leak.
pub fn run_streaming_command<F>(
    mut cmd: Command,
    cancel: Arc<AtomicBool>,
    on_line: F,
) -> Result<StreamOutcome>
where
    F: Fn(LogStream, String) + Send + Sync + 'static,
{
    let started = Instant::now();
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(|| {
            if nix::unistd::setpgid(Pid::from_raw(0), Pid::from_raw(0)).is_err() {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn().context("启动子进程失败")?;
    let pgid = Pid::from_raw(child.id() as i32);
    let stdout = child.stdout.take().context("无法获取 stdout")?;
    let stderr = child.stderr.take().context("无法获取 stderr")?;
    let cb = Arc::new(on_line);

    let cb1 = cb.clone();
    let t1 = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let s = String::from_utf8_lossy(&buf)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    cb1(LogStream::Stdout, s);
                }
                Err(_) => break,
            }
        }
    });

    let cb2 = cb.clone();
    let t2 = thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let s = String::from_utf8_lossy(&buf)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    cb2(LogStream::Stderr, s);
                }
                Err(_) => break,
            }
        }
    });

    let mut interrupted = false;
    let mut cancel_started: Option<Instant> = None;
    let mut sent_term = false;
    let mut sent_kill = false;

    let status = loop {
        match child.try_wait().context("等待子进程失败")? {
            Some(st) => break st,
            None => {
                if cancel.load(Ordering::SeqCst) {
                    if !interrupted {
                        interrupted = true;
                        cancel_started = Some(Instant::now());
                        cb(LogStream::System, ">>> 收到停止请求，向任务进程组发送 SIGINT…".into());
                        let _ = killpg(pgid, Signal::SIGINT);
                    } else if let Some(t0) = cancel_started {
                        if !sent_term && t0.elapsed() >= Duration::from_secs(5) {
                            sent_term = true;
                            cb(LogStream::System, ">>> 任务未响应 SIGINT，升级发送 SIGTERM…".into());
                            let _ = killpg(pgid, Signal::SIGTERM);
                        } else if !sent_kill && t0.elapsed() >= Duration::from_secs(10) {
                            sent_kill = true;
                            cb(LogStream::System, ">>> 任务未响应 SIGTERM，强制发送 SIGKILL…".into());
                            let _ = killpg(pgid, Signal::SIGKILL);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(80));
            }
        }
    };

    let _ = t1.join();
    let _ = t2.join();

    Ok(StreamOutcome {
        exit_code: status.code(),
        success: status.success() && !interrupted,
        interrupted,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn build_source_init_command(
    root: &Path,
    owbm: &str,
    force_reclone: bool,
) -> Result<(String, Command)> {
    let cfg = crate::targets::read_source_config_at(root, owbm)?
        .ok_or_else(|| anyhow::anyhow!("targets/{}/source.json 不存在", owbm))?;
    let src_dir = root.join(SRCS_DIR).join(owbm);
    let _ = crate::config::update_config_at(
        root,
        crate::constants::CONFIG_SRC_KEY,
        &format!("{};{}", cfg.url, cfg.revision),
    );

    if src_dir.is_dir() && !force_reclone {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&src_dir).args(["pull", "--ff-only"]);
        Ok((format!("git -C {} pull --ff-only", src_dir.display()), cmd))
    } else {
        if force_reclone && src_dir.exists() {
            fs::remove_dir_all(&src_dir)
                .with_context(|| format!("删除 {} 失败", src_dir.display()))?;
        }
        if let Some(p) = src_dir.parent() {
            fs::create_dir_all(p)?;
        }
        let mut cmd = Command::new("git");
        cmd.args([
            "clone",
            "--depth",
            "1",
            "--branch",
            &cfg.revision,
            &cfg.url,
        ])
        .arg(&src_dir);
        Ok((
            format!("git clone --depth 1 --branch {} {}", cfg.revision, cfg.url),
            cmd,
        ))
    }
}

pub fn apply_archive_after_clone(root: &Path, owbm: &str) -> Result<Option<String>> {
    let Some(t) = crate::config::get_current_owrt_target_at(root)? else {
        return Ok(None);
    };
    let targets_dir = root.join(TARGETS_DIR);
    let arc = crate::owrt::archive_config(&targets_dir, owbm, &t);
    let dst = root.join(SRCS_DIR).join(owbm).join(CONFIG_FILE);
    if arc.is_file() {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(&arc, &dst)?;
        return Ok(Some(format!("已自动载入 {} 的存档配置", t.id())));
    }
    Ok(None)
}
