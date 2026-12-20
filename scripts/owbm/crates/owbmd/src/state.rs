use anyhow::Result;
use owbm_core::build::{apply_archive_after_clone, build_source_init_command, run_streaming_command};
use owbm_core::build_log::collect_build_meta;
use owbm_core::config::{get_current_owrt_target_at, get_current_target_at};
use owbm_core::constants::SRCS_DIR;
use owbm_core::lock::{
    acquire_write_lock, inspect_active_lock, now_epoch_secs, LockOwner, WorkspaceLockMeta,
};
use owbm_core::metrics::HostMetrics;
use owbm_core::packages::{parse_feed_entries_at, sync_single_feed_at};
use owbm_core::pipeline::{
    execute_steps, load_pipelines, PipelineEnv, PipelineEvent, PipelineStep, PipelineTrigger,
    StepRunStatus,
};
use owbm_core::shell_env::{apply_build_env_to_command, resolve_build_env_for_workspace};
use owbm_core::spool::{
    LogLevel, LogStream, SpoolLogEntry, SpoolManager, SpoolQuota, SpoolRunMeta, SpoolWriter,
};
use owbm_protocol::events::ServerEvent;
use owbm_protocol::rest::{
    BuildStageKind, DaemonConfigDto, ExternalLockInfo, HostMetricsDto, LogEntryDto, LogLevelDto,
    LogStreamDto, RunStageRequest, TaskSummary,
};
use portable_pty::MasterPty;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Notify};

use crate::auth::workspace_hash;
use crate::kconfig_session::KconfigSession;

pub struct ActiveTaskHandle {
    pub summary: TaskSummary,
    pub cancel: Arc<AtomicBool>,
    pub active_pid: Arc<Mutex<Option<u32>>>,
}

pub struct PtySessionEntry {
    pub master: Box<dyn MasterPty + Send>,
    pub writer: Box<dyn Write + Send>,
    pub child: Box<dyn portable_pty::Child + Send + Sync>,
    pub cwd: String,
    pub attached: bool,
}

#[derive(Debug, Clone)]
pub struct DaemonRuntimeConfig {
    pub idle_timeout_secs: u64,
    pub spool_quota: SpoolQuota,
}

pub struct AppState {
    pub workspace_root: PathBuf,
    pub workspace_hash: String,
    pub managed_by_client: bool,
    pub started_at: Instant,
    pub token: String,
    pub token_path: PathBuf,
    pub allowed_hosts: Vec<String>,
    pub runtime_cfg: RwLock<DaemonRuntimeConfig>,
    pub spool: Mutex<SpoolManager>,
    pub active_task: Mutex<Option<ActiveTaskHandle>>,
    pub external_lock: RwLock<Option<ExternalLockInfo>>,
    pub last_metrics: RwLock<HostMetricsDto>,
    pub events_tx: broadcast::Sender<ServerEvent>,
    pub ws_client_count: AtomicUsize,
    pub pty_sessions: Mutex<HashMap<String, PtySessionEntry>>,
    pub kconfig_session: Mutex<Option<KconfigSession>>,
    pub shutdown_after_task: AtomicBool,
    pub shutdown_notify: Arc<Notify>,
}

impl AppState {
    pub fn new(
        workspace_root: PathBuf,
        managed_by_client: bool,
        idle_timeout_secs: u64,
        token: String,
        token_path: PathBuf,
        allowed_hosts: Vec<String>,
    ) -> Arc<Self> {
        let hash = workspace_hash(&workspace_root);
        let spool_quota = SpoolQuota::default();
        let spool = SpoolManager::new(&workspace_root, spool_quota);
        let (events_tx, _) = broadcast::channel(512);
        Arc::new(Self {
            workspace_root,
            workspace_hash: hash,
            managed_by_client,
            started_at: Instant::now(),
            token,
            token_path,
            allowed_hosts,
            runtime_cfg: RwLock::new(DaemonRuntimeConfig {
                idle_timeout_secs,
                spool_quota,
            }),
            spool: Mutex::new(spool),
            active_task: Mutex::new(None),
            external_lock: RwLock::new(None),
            last_metrics: RwLock::new(HostMetricsDto::default()),
            events_tx,
            ws_client_count: AtomicUsize::new(0),
            pty_sessions: Mutex::new(HashMap::new()),
            kconfig_session: Mutex::new(None),
            shutdown_after_task: AtomicBool::new(false),
            shutdown_notify: Arc::new(Notify::new()),
        })
    }

    pub fn invalidate_kconfig_session(&self) {
        *self.kconfig_session.lock().unwrap() = None;
    }

    pub fn daemon_config_dto(&self) -> DaemonConfigDto {
        let cfg = self.runtime_cfg.read().unwrap();
        DaemonConfigDto {
            idle_timeout_secs: cfg.idle_timeout_secs,
            max_unacked_runs: cfg.spool_quota.max_unacked_runs,
            max_total_spool_bytes: cfg.spool_quota.max_total_bytes,
            max_single_run_bytes: cfg.spool_quota.max_single_run_bytes,
        }
    }

    pub fn active_task_summary(&self) -> Option<TaskSummary> {
        self.active_task
            .lock()
            .unwrap()
            .as_ref()
            .map(|h| h.summary.clone())
    }

    pub fn unacked_runs(&self) -> Vec<TaskSummary> {
        let active_id = self.active_task_summary().map(|t| t.run_id);
        let spool = self.spool.lock().unwrap();
        spool
            .list_runs()
            .into_iter()
            .filter(|r| Some(&r.run_id) != active_id.as_ref())
            .map(spool_meta_to_summary)
            .collect()
    }

    pub fn emit(&self, ev: ServerEvent) {
        let _ = self.events_tx.send(ev);
    }

    pub fn is_write_locked_by_external(&self) -> Option<ExternalLockInfo> {
        if let Some(lock) = inspect_active_lock(&self.workspace_root, std::process::id() as i32) {
            return Some(lock_meta_to_dto(lock));
        }
        None
    }

    pub fn pty_count(&self) -> usize {
        self.pty_sessions.lock().unwrap().len()
    }
}

pub fn spool_meta_to_summary(m: SpoolRunMeta) -> TaskSummary {
    TaskSummary {
        run_id: m.run_id,
        task_kind: m.task_kind,
        title: m.title,
        status: m.status,
        started_epoch: m.started_epoch,
        ended_epoch: m.ended_epoch,
        duration_ms: m.duration_ms,
        exit_code: m.exit_code,
        success: m.success,
        interrupted: m.interrupted,
        final_seq: m.final_seq,
        total_bytes: m.total_bytes,
        truncated: m.truncated,
        owbm_target: m.owbm_target,
        owrt_target: m.owrt_target,
    }
}

pub fn log_entry_to_dto(e: SpoolLogEntry) -> LogEntryDto {
    LogEntryDto {
        seq: e.seq,
        ts_ms: e.ts_ms,
        stream: match e.stream {
            LogStream::Stdout => LogStreamDto::Stdout,
            LogStream::Stderr => LogStreamDto::Stderr,
            LogStream::System => LogStreamDto::System,
        },
        level: match e.level {
            LogLevel::Info => LogLevelDto::Info,
            LogLevel::Warn => LogLevelDto::Warn,
            LogLevel::Error => LogLevelDto::Error,
        },
        text: e.text,
    }
}

pub fn metrics_to_dto(m: HostMetrics) -> HostMetricsDto {
    HostMetricsDto {
        cpu_percent: m.cpu_percent,
        cpu_cores: m.cpu_cores,
        mem_used_mb: m.mem_used_mb,
        mem_total_mb: m.mem_total_mb,
        swap_used_mb: m.swap_used_mb,
        swap_total_mb: m.swap_total_mb,
        zram_used_mb: m.zram_used_mb,
        zram_total_mb: m.zram_total_mb,
        disk_free_gb: m.disk_free_gb,
        disk_total_gb: m.disk_total_gb,
        load_avg_1m: m.load_avg_1m,
    }
}

pub fn lock_meta_to_dto(m: WorkspaceLockMeta) -> ExternalLockInfo {
    ExternalLockInfo {
        pid: m.pid,
        owner: match m.owner {
            LockOwner::Cli => "cli".into(),
            LockOwner::Daemon => "daemon".into(),
        },
        kind: m.kind,
        task_id: m.task_id,
        started_epoch: m.started_epoch,
        log_path: m.log_path,
        cmdline: m.cmdline,
    }
}

pub struct TaskOutcome {
    pub success: bool,
    pub interrupted: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

#[derive(Clone)]
pub struct TaskLogger {
    state: Arc<AppState>,
    writer: Arc<Mutex<SpoolWriter>>,
    pending: Arc<Mutex<Vec<LogEntryDto>>>,
}

impl TaskLogger {
    pub fn log(&self, stream: LogStream, line: impl Into<String>) {
        let entry = {
            let mut w = self.writer.lock().unwrap();
            let e = w.append(stream, line.into());
            if let Some(ref mut act) = *self.state.active_task.lock().unwrap() {
                act.summary.final_seq = w.meta.final_seq;
                act.summary.total_bytes = w.meta.total_bytes;
            }
            e
        };
        self.pending.lock().unwrap().push(log_entry_to_dto(entry));
    }

    pub fn emit_step_changed(
        &self,
        run_id: &str,
        step_index: usize,
        step_name: String,
        status: &str,
        duration_ms: u64,
    ) {
        self.state.emit(ServerEvent::TaskStepChanged {
            run_id: run_id.to_string(),
            step_index,
            step_name,
            status: status.to_string(),
            duration_ms,
        });
    }
}

fn resolve_owbm_bin(root: &Path) -> PathBuf {
    let candidate = root.join("owbm");
    if candidate.is_file() {
        return candidate;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("owbm");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("owbm")
}

fn spawn_managed_task<F>(
    state: Arc<AppState>,
    task_kind: String,
    title: String,
    cmd_desc: String,
    runner: F,
) -> Result<TaskSummary>
where
    F: FnOnce(
            String,
            PathBuf,
            String,
            String,
            Arc<AtomicBool>,
            Arc<Mutex<Option<u32>>>,
            TaskLogger,
        ) -> Result<TaskOutcome>
        + Send
        + 'static,
{
    if state.active_task.lock().unwrap().is_some() {
        anyhow::bail!("已有任务正在执行，请等待完成或先停止当前任务");
    }
    if let Some(ext) = state.is_write_locked_by_external() {
        anyhow::bail!("外部终端任务正在执行（pid {}）：{}", ext.pid, ext.cmdline);
    }

    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root).unwrap_or_default();
    let owrt = get_current_owrt_target_at(&root).ok().flatten();
    let owrt_id = owrt.as_ref().map(|t| t.id()).unwrap_or_default();

    let now = now_epoch_secs();
    let stamp = owbm_core::owrt::fmt_utc(now);
    let slug = if owrt_id.is_empty() {
        "none".to_string()
    } else {
        owrt_id.replace('/', "_")
    };
    let run_id = format!("{}-{}-{}-{}", stamp, if owbm.is_empty() { "ws" } else { &owbm }, slug, task_kind);

    let build_meta = collect_build_meta(
        &root,
        &owbm,
        &owrt_id,
        std::iter::once(cmd_desc.clone()).collect(),
        run_id.clone(),
        String::new(),
    )
    .ok();

    let lock_guard = acquire_write_lock(
        &root,
        WorkspaceLockMeta {
            pid: std::process::id() as i32,
            owner: LockOwner::Daemon,
            kind: task_kind.clone(),
            task_id: Some(run_id.clone()),
            started_epoch: now,
            log_path: None,
            cmdline: cmd_desc.clone(),
        },
    )?;

    let spool_meta = SpoolRunMeta {
        run_id: run_id.clone(),
        task_kind: task_kind.clone(),
        title: title.clone(),
        status: "running".into(),
        started_epoch: now,
        ended_epoch: 0,
        duration_ms: 0,
        exit_code: None,
        success: false,
        interrupted: false,
        final_seq: 0,
        total_bytes: 0,
        truncated: false,
        owbm_target: owbm.clone(),
        owrt_target: owrt_id.clone(),
        build_meta,
    };

    let mut writer = {
        let spool = state.spool.lock().unwrap();
        spool.enforce_quota(Some(&run_id));
        spool.create_run(spool_meta)?
    };

    let header_entry = writer.append(
        LogStream::System,
        format!(">>> [{}] 执行：{}", title, cmd_desc),
    );
    writer.flush();

    let summary = spool_meta_to_summary(writer.meta.clone());
    let cancel = Arc::new(AtomicBool::new(false));
    let active_pid: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
    {
        let mut active = state.active_task.lock().unwrap();
        *active = Some(ActiveTaskHandle {
            summary: summary.clone(),
            cancel: cancel.clone(),
            active_pid: active_pid.clone(),
        });
    }

    state.emit(ServerEvent::TaskStarted {
        task: summary.clone(),
    });
    state.emit(ServerEvent::TaskLogBatch {
        run_id: run_id.clone(),
        entries: vec![log_entry_to_dto(header_entry)],
    });

    let state_bg = state.clone();
    std::thread::spawn(move || {
        let _lock = lock_guard;
        let writer_arc = Arc::new(Mutex::new(writer));
        let pending_batch: Arc<Mutex<Vec<LogEntryDto>>> = Arc::new(Mutex::new(Vec::new()));
        let flush_done = Arc::new(AtomicBool::new(false));

        let state_flush = state_bg.clone();
        let pending_flush = pending_batch.clone();
        let done_flush = flush_done.clone();
        let run_id_flush = run_id.clone();
        let flusher = std::thread::spawn(move || {
            while !done_flush.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
                let batch = {
                    let mut guard = pending_flush.lock().unwrap();
                    if guard.is_empty() {
                        continue;
                    }
                    std::mem::take(&mut *guard)
                };
                state_flush.emit(ServerEvent::TaskLogBatch {
                    run_id: run_id_flush.clone(),
                    entries: batch,
                });
            }
            let tail = {
                let mut guard = pending_flush.lock().unwrap();
                std::mem::take(&mut *guard)
            };
            if !tail.is_empty() {
                state_flush.emit(ServerEvent::TaskLogBatch {
                    run_id: run_id_flush,
                    entries: tail,
                });
            }
        });

        let logger = TaskLogger {
            state: state_bg.clone(),
            writer: writer_arc.clone(),
            pending: pending_batch.clone(),
        };

        let outcome = runner(
            run_id.clone(),
            root,
            owbm,
            owrt_id,
            cancel,
            active_pid,
            logger,
        );

        let final_meta = {
            let mut w = writer_arc.lock().unwrap();
            match outcome {
                Ok(o) => {
                    let status_str = if o.success {
                        "succeeded"
                    } else if o.interrupted {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    let end_entry = w.append(
                        LogStream::System,
                        format!(
                            ">>> 任务结束：{}（耗时 {:.1}s，退出码 {:?}）",
                            status_str,
                            o.duration_ms as f64 / 1000.0,
                            o.exit_code
                        ),
                    );
                    pending_batch
                        .lock()
                        .unwrap()
                        .push(log_entry_to_dto(end_entry));
                    w.finish(status_str, o.exit_code, o.success, o.interrupted, o.duration_ms)
                        .unwrap_or_else(|_| w.meta.clone())
                }
                Err(e) => {
                    let err_entry =
                        w.append(LogStream::Stderr, format!("启动或执行任务失败：{:#}", e));
                    pending_batch
                        .lock()
                        .unwrap()
                        .push(log_entry_to_dto(err_entry));
                    w.finish("failed", None, false, false, 0)
                        .unwrap_or_else(|_| w.meta.clone())
                }
            }
        };

        flush_done.store(true, Ordering::SeqCst);
        let _ = flusher.join();

        let final_summary = spool_meta_to_summary(final_meta);
        {
            *state_bg.active_task.lock().unwrap() = None;
        }
        {
            let spool = state_bg.spool.lock().unwrap();
            spool.enforce_quota(None);
        }

        state_bg.emit(ServerEvent::TaskFinished {
            task: final_summary,
        });
        state_bg.emit(ServerEvent::WorkspaceChanged {
            reason: format!("task_finished:{task_kind}"),
        });

        if state_bg.managed_by_client && state_bg.shutdown_after_task.load(Ordering::SeqCst) {
            if state_bg.ws_client_count.load(Ordering::SeqCst) == 0 {
                state_bg.emit(ServerEvent::DaemonShuttingDown {
                    reason: "after_active_task".into(),
                });
                state_bg.shutdown_notify.notify_one();
            }
        }
    });

    Ok(summary)
}

pub fn spawn_stage_task(state: Arc<AppState>, req: RunStageRequest) -> Result<TaskSummary> {
    let root = state.workspace_root.clone();
    let owbm = get_current_target_at(&root)?;
    let src_dir = root.join(SRCS_DIR).join(&owbm);
    let (task_kind, title, cmd_desc, mut cmd) = build_command_for_stage(&root, &owbm, &src_dir, &req)?;
    let build_env = resolve_build_env_for_workspace(&root, true);
    apply_build_env_to_command(&mut cmd, &build_env);
    let env_diag = build_env.diagnostic_summary();
    let stage_kind = req.stage;
    let run_hooks = req.run_hooks;

    spawn_managed_task(
        state,
        task_kind,
        title,
        cmd_desc,
        move |run_id, root, owbm, owrt_id, cancel, active_pid, logger| {
            let t_all = Instant::now();
            let owbm_bin = resolve_owbm_bin(&root);
            let src_dir = root.join(SRCS_DIR).join(&owbm);
            logger.log(LogStream::System, env_diag);

            // Optional PreBuild pipeline hooks
            if stage_kind == BuildStageKind::Compile && run_hooks {
                let store = load_pipelines(&root, &owbm);
                for pl in store
                    .pipelines
                    .into_iter()
                    .filter(|p| p.enabled && p.trigger == PipelineTrigger::PreBuild && p.matches_target(&owrt_id))
                {
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    logger.log(
                        LogStream::System,
                        format!(">>> [钩子 PreBuild] 执行流水线：{}", pl.name),
                    );
                    let env_ctx = PipelineEnv {
                        root: root.clone(),
                        owbm_target: owbm.clone(),
                        owrt_target: owrt_id.clone(),
                        src_dir: src_dir.clone(),
                        firmware: String::new(),
                        build_exit_code: None,
                        build_log: String::new(),
                    };
                    let hook_res = run_pipeline_steps_into_logger(
                        &run_id,
                        &root,
                        &owbm_bin,
                        &pl.name,
                        &env_ctx,
                        &pl.steps,
                        &active_pid,
                        &cancel,
                        &logger,
                    );
                    if !hook_res.success {
                        return Ok(TaskOutcome {
                            success: false,
                            interrupted: cancel.load(Ordering::SeqCst),
                            exit_code: Some(hook_res.exit_code),
                            duration_ms: t_all.elapsed().as_millis() as u64,
                        });
                    }
                }
            }

            let log_cb = logger.clone();
            let outcome = run_streaming_command(cmd, cancel.clone(), move |stream, line| {
                log_cb.log(stream, line);
            })?;

            // Post-stage hook: after source clone, auto-load archived config if available
            if matches!(
                stage_kind,
                BuildStageKind::SourceInit | BuildStageKind::SourceReclone
            ) && outcome.success
            {
                if let Ok(Some(msg)) = apply_archive_after_clone(&root, &owbm) {
                    logger.log(LogStream::System, format!(">>> {msg}"));
                }
            }

            // Optional PostBuildSuccess / PostBuildAlways hooks
            if stage_kind == BuildStageKind::Compile && run_hooks && !cancel.load(Ordering::SeqCst) {
                let store = load_pipelines(&root, &owbm);
                let latest_fw = owbm_core::workspace::list_artifacts_at(&root, false)
                    .ok()
                    .and_then(|v| v.into_iter().next())
                    .map(|a| a.full_path)
                    .unwrap_or_default();

                for pl in store.pipelines.into_iter().filter(|p| {
                    p.enabled
                        && p.matches_target(&owrt_id)
                        && (p.trigger == PipelineTrigger::PostBuildAlways
                            || (outcome.success && p.trigger == PipelineTrigger::PostBuildSuccess))
                }) {
                    logger.log(
                        LogStream::System,
                        format!(">>> [钩子 {:?}] 执行流水线：{}", pl.trigger, pl.name),
                    );
                    let env_ctx = PipelineEnv {
                        root: root.clone(),
                        owbm_target: owbm.clone(),
                        owrt_target: owrt_id.clone(),
                        src_dir: src_dir.clone(),
                        firmware: latest_fw.clone(),
                        build_exit_code: outcome.exit_code,
                        build_log: String::new(),
                    };
                    let _ = run_pipeline_steps_into_logger(
                        &run_id,
                        &root,
                        &owbm_bin,
                        &pl.name,
                        &env_ctx,
                        &pl.steps,
                        &active_pid,
                        &cancel,
                        &logger,
                    );
                }
            }

            Ok(TaskOutcome {
                success: outcome.success,
                interrupted: outcome.interrupted,
                exit_code: outcome.exit_code,
                duration_ms: t_all.elapsed().as_millis() as u64,
            })
        },
    )
}

pub fn spawn_pipeline_task(
    state: Arc<AppState>,
    task_kind: String,
    title: String,
    steps: Vec<PipelineStep>,
) -> Result<TaskSummary> {
    let cmd_desc = format!("{}（共 {} 步）", title, steps.len());
    let pipeline_name = title.clone();
    spawn_managed_task(
        state,
        task_kind,
        title,
        cmd_desc,
        move |run_id, root, owbm, owrt_id, cancel, active_pid, logger| {
            let t0 = Instant::now();
            let owbm_bin = resolve_owbm_bin(&root);
            let src_dir = root.join(SRCS_DIR).join(&owbm);
            let latest_fw = owbm_core::workspace::list_artifacts_at(&root, false)
                .ok()
                .and_then(|v| v.into_iter().next())
                .map(|a| a.full_path)
                .unwrap_or_default();

            let env_ctx = PipelineEnv {
                root: root.clone(),
                owbm_target: owbm,
                owrt_target: owrt_id,
                src_dir,
                firmware: latest_fw,
                build_exit_code: None,
                build_log: String::new(),
            };

            let res = run_pipeline_steps_into_logger(
                &run_id,
                &root,
                &owbm_bin,
                &pipeline_name,
                &env_ctx,
                &steps,
                &active_pid,
                &cancel,
                &logger,
            );

            Ok(TaskOutcome {
                success: res.success,
                interrupted: cancel.load(Ordering::SeqCst),
                exit_code: Some(res.exit_code),
                duration_ms: t0.elapsed().as_millis() as u64,
            })
        },
    )
}

fn run_pipeline_steps_into_logger(
    run_id: &str,
    root: &Path,
    owbm_bin: &Path,
    pipeline_name: &str,
    env_ctx: &PipelineEnv,
    steps: &[PipelineStep],
    active_pid: &Arc<Mutex<Option<u32>>>,
    cancel: &Arc<AtomicBool>,
    logger: &TaskLogger,
) -> owbm_core::pipeline::PipelineRunResult {
    let step_names: Vec<String> = steps.iter().map(|s| s.name.clone()).collect();
    let run_id_cb = run_id.to_string();
    let logger_cb = logger.clone();
    let res = execute_steps(
        root,
        owbm_bin,
        pipeline_name,
        env_ctx,
        steps,
        active_pid,
        cancel,
        move |ev| match ev {
            PipelineEvent::StepStarted { index } => {
                let name = step_names.get(index).cloned().unwrap_or_default();
                logger_cb.emit_step_changed(&run_id_cb, index, name, "running", 0);
            }
            PipelineEvent::StepFinished { index, status } => {
                let name = step_names.get(index).cloned().unwrap_or_default();
                let (st, ms) = match status {
                    StepRunStatus::Pending => ("pending", 0),
                    StepRunStatus::Running => ("running", 0),
                    StepRunStatus::Success(d) => ("succeeded", d),
                    StepRunStatus::Failed(_, d) => ("failed", d),
                    StepRunStatus::Skipped => ("skipped", 0),
                };
                logger_cb.emit_step_changed(&run_id_cb, index, name, st, ms);
            }
            PipelineEvent::Output(chunk) => {
                for line in chunk.lines() {
                    logger_cb.log(LogStream::Stdout, line.to_string());
                }
            }
        },
    );

    // Zero server residue: remove core's local pipeline log file because owbmd spool already holds it
    if let Some(ref p) = res.log_path {
        let _ = std::fs::remove_file(p);
    }
    res
}

pub fn spawn_feed_sync_task(state: Arc<AppState>, names: Vec<String>) -> Result<TaskSummary> {
    let root = state.workspace_root.clone();
    let all_entries = parse_feed_entries_at(&root)?;
    let selected: Vec<_> = if names.is_empty() {
        all_entries
            .into_iter()
            .filter(|e| e.feed_type == "src-git")
            .collect()
    } else {
        all_entries
            .into_iter()
            .filter(|e| names.iter().any(|n| n == &e.feed_name))
            .collect()
    };
    if selected.is_empty() {
        anyhow::bail!("没有找到匹配的可同步 src-git 包源");
    }

    let desc = selected
        .iter()
        .map(|e| e.feed_name.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    spawn_managed_task(
        state,
        "pkg_sync".to_string(),
        format!("同步自定义包源 ({} 个)", selected.len()),
        format!("sync feeds: {desc}"),
        move |run_id, root, _owbm, _owrt_id, cancel, _active_pid, logger| {
            let t0 = Instant::now();
            let mut all_ok = true;
            for (idx, entry) in selected.iter().enumerate() {
                if cancel.load(Ordering::SeqCst) {
                    logger.emit_step_changed(&run_id, idx, entry.feed_name.clone(), "skipped", 0);
                    all_ok = false;
                    break;
                }
                let s0 = Instant::now();
                logger.emit_step_changed(&run_id, idx, entry.feed_name.clone(), "running", 0);
                logger.log(
                    LogStream::System,
                    format!("=== [{}/{}] 同步包源：{} ===", idx + 1, selected.len(), entry.feed_name),
                );
                let log_ref = logger.clone();
                match sync_single_feed_at(&root, entry, move |line: &str| {
                    log_ref.log(LogStream::Stdout, line.to_string());
                }) {
                    Ok(msg) => {
                        logger.log(LogStream::System, format!("✓ {}", msg));
                        logger.emit_step_changed(
                            &run_id,
                            idx,
                            entry.feed_name.clone(),
                            "succeeded",
                            s0.elapsed().as_millis() as u64,
                        );
                    }
                    Err(e) => {
                        all_ok = false;
                        logger.log(
                            LogStream::Stderr,
                            format!("✗ {} 同步失败：{:#}", entry.feed_name, e),
                        );
                        logger.emit_step_changed(
                            &run_id,
                            idx,
                            entry.feed_name.clone(),
                            "failed",
                            s0.elapsed().as_millis() as u64,
                        );
                    }
                }
            }
            Ok(TaskOutcome {
                success: all_ok && !cancel.load(Ordering::SeqCst),
                interrupted: cancel.load(Ordering::SeqCst),
                exit_code: Some(if all_ok { 0 } else { 1 }),
                duration_ms: t0.elapsed().as_millis() as u64,
            })
        },
    )
}

fn build_command_for_stage(
    root: &Path,
    owbm: &str,
    src_dir: &Path,
    req: &RunStageRequest,
) -> Result<(String, String, String, Command)> {
    match req.stage {
        BuildStageKind::SourceInit => {
            let (desc, cmd) = build_source_init_command(root, owbm, false)?;
            Ok(("source_init".into(), "下载/更新源码".into(), desc, cmd))
        }
        BuildStageKind::SourceUpdate => {
            if !src_dir.is_dir() {
                anyhow::bail!("源码目录 '{}' 不存在，请先下载源码", src_dir.display());
            }
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(src_dir).args(["pull", "--ff-only"]);
            Ok((
                "source_update".into(),
                "更新源码".into(),
                format!("git -C {} pull --ff-only", src_dir.display()),
                cmd,
            ))
        }
        BuildStageKind::SourceReclone => {
            let (desc, cmd) = build_source_init_command(root, owbm, true)?;
            Ok(("source_reclone".into(), "重新克隆源码".into(), desc, cmd))
        }
        BuildStageKind::Feeds => {
            if !src_dir.join("scripts/feeds").is_file() {
                anyhow::bail!("源码或 scripts/feeds 不存在，请先初始化源码");
            }
            let mut cmd = Command::new("sh");
            cmd.arg("-c")
                .arg("./scripts/feeds update -a && ./scripts/feeds install -a")
                .current_dir(src_dir);
            Ok((
                "feeds".into(),
                "拉取并安装 Feeds".into(),
                "./scripts/feeds update -a && ./scripts/feeds install -a".into(),
                cmd,
            ))
        }
        BuildStageKind::Defconfig => {
            if !src_dir.is_dir() {
                anyhow::bail!("源码目录 '{}' 不存在", src_dir.display());
            }
            let mut cmd = Command::new("make");
            cmd.arg("-C").arg(src_dir).arg("defconfig").args(&req.extra_args);
            Ok((
                "defconfig".into(),
                "补全默认配置 (make defconfig)".into(),
                format!("make -C {} defconfig {}", src_dir.display(), req.extra_args.join(" "))
                    .trim()
                    .to_string(),
                cmd,
            ))
        }
        BuildStageKind::Download => {
            if !src_dir.is_dir() {
                anyhow::bail!("源码目录 '{}' 不存在", src_dir.display());
            }
            let args = if req.extra_args.is_empty() {
                vec!["-j8".into(), "V=s".into()]
            } else {
                req.extra_args.clone()
            };
            let mut cmd = Command::new("make");
            cmd.arg("-C").arg(src_dir).arg("download").args(&args);
            Ok((
                "download".into(),
                "下载构建依赖 (make download)".into(),
                format!("make -C {} download {}", src_dir.display(), args.join(" ")),
                cmd,
            ))
        }
        BuildStageKind::Compile => {
            if !src_dir.is_dir() {
                anyhow::bail!("源码目录 '{}' 不存在", src_dir.display());
            }
            let args = if req.extra_args.is_empty() {
                let cores = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4);
                vec![format!("-j{cores}")]
            } else {
                req.extra_args.clone()
            };
            let mut cmd = Command::new("make");
            cmd.arg("-C").arg(src_dir).args(&args);
            Ok((
                "compile".into(),
                "编译 OpenWrt 固件".into(),
                format!("make -C {} {}", src_dir.display(), args.join(" ")),
                cmd,
            ))
        }
    }
}

pub fn ensure_writable(state: &AppState) -> Result<()> {
    if state.active_task.lock().unwrap().is_some() {
        anyhow::bail!("当前有正在运行的构建/写任务，请等待完成或先停止任务");
    }
    if let Some(ext) = state.is_write_locked_by_external() {
        anyhow::bail!("外部终端任务正在执行（pid {}），当前为只读保护状态", ext.pid);
    }
    Ok(())
}
