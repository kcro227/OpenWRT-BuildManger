use owbm_core::lock::inspect_active_lock;
use owbm_core::metrics::HostMonitor;
use owbm_protocol::events::ServerEvent;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::state::{lock_meta_to_dto, metrics_to_dto, AppState};

pub fn spawn_background_workers(state: Arc<AppState>) {
    spawn_metrics_worker(state.clone());
    spawn_external_lock_watcher(state.clone());
    if state.managed_by_client {
        spawn_idle_watchdog(state);
    }
}

fn spawn_metrics_worker(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut monitor = HostMonitor::new();
        loop {
            let active = state.active_task.lock().unwrap().is_some()
                || state.external_lock.read().unwrap().is_some();
            let interval = if active {
                Duration::from_secs(2)
            } else {
                Duration::from_secs(5)
            };
            tokio::time::sleep(interval).await;

            let m = metrics_to_dto(monitor.sample(&state.workspace_root));
            *state.last_metrics.write().unwrap() = m.clone();
            if state.ws_client_count.load(Ordering::SeqCst) > 0 {
                state.emit(ServerEvent::HostMetrics { metrics: m });
            }
        }
    });
}

fn spawn_external_lock_watcher(state: Arc<AppState>) {
    tokio::spawn(async move {
        let self_pid = std::process::id() as i32;
        let mut last_pid: Option<i32> = None;
        let mut tailed_path: Option<String> = None;
        let mut tailed_offset: u64 = 0;

        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let cur = inspect_active_lock(&state.workspace_root, self_pid).map(lock_meta_to_dto);
            let cur_pid = cur.as_ref().map(|c| c.pid);

            if cur_pid != last_pid {
                last_pid = cur_pid;
                *state.external_lock.write().unwrap() = cur.clone();
                state.emit(ServerEvent::ExternalBuildStatus {
                    active: cur.clone(),
                });
                if let Some(ref info) = cur {
                    tailed_path = info.log_path.clone();
                    tailed_offset = 0;
                } else {
                    tailed_path = None;
                    tailed_offset = 0;
                    state.emit(ServerEvent::WorkspaceChanged {
                        reason: "external_build_finished".into(),
                    });
                }
            }

            if let (Some(ref info), Some(ref path)) = (&cur, &tailed_path) {
                if state.ws_client_count.load(Ordering::SeqCst) > 0 {
                    if let Ok(mut f) = File::open(path) {
                        if let Ok(md) = f.metadata() {
                            if md.len() > tailed_offset {
                                if f.seek(SeekFrom::Start(tailed_offset)).is_ok() {
                                    let mut reader = BufReader::new(f);
                                    let mut lines = Vec::new();
                                    let mut buf = String::new();
                                    while lines.len() < 200 {
                                        buf.clear();
                                        match reader.read_line(&mut buf) {
                                            Ok(0) | Err(_) => break,
                                            Ok(n) => {
                                                tailed_offset += n as u64;
                                                lines.push(
                                                    buf.trim_end_matches(['\r', '\n']).to_string(),
                                                );
                                            }
                                        }
                                    }
                                    if !lines.is_empty() {
                                        state.emit(ServerEvent::ExternalBuildLogBatch {
                                            task_id: info
                                                .task_id
                                                .clone()
                                                .unwrap_or_else(|| format!("pid-{}", info.pid)),
                                            lines,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    });
}

fn spawn_idle_watchdog(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut idle_since: Option<Instant> = None;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let clients = state.ws_client_count.load(Ordering::SeqCst);
            let ptys = state.pty_count();
            let has_task = state.active_task.lock().unwrap().is_some();

            if clients == 0 && ptys == 0 && !has_task {
                let start = *idle_since.get_or_insert_with(Instant::now);
                let timeout_secs = state.runtime_cfg.read().unwrap().idle_timeout_secs;
                if timeout_secs > 0 && start.elapsed() >= Duration::from_secs(timeout_secs) {
                    tracing::info!("客户端断开且空闲满 {} 秒，自动优雅退出 owbmd", timeout_secs);
                    state.emit(ServerEvent::DaemonShuttingDown {
                        reason: "idle_timeout".into(),
                    });
                    state.shutdown_notify.notify_one();
                    break;
                }
            } else {
                idle_since = None;
            }
        }
    });
}
