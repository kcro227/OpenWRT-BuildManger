use anyhow::{Context, Result};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::constants::OWBM_STATE_DIR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockOwner {
    Cli,
    Daemon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLockMeta {
    pub pid: i32,
    pub owner: LockOwner,
    pub kind: String,
    pub task_id: Option<String>,
    pub started_epoch: u64,
    pub log_path: Option<String>,
    pub cmdline: String,
}

pub struct WorkspaceLockGuard {
    _flock: Flock<File>,
    pub meta: WorkspaceLockMeta,
}

pub fn lock_file_path(root: &Path) -> PathBuf {
    root.join(OWBM_STATE_DIR).join("workspace.lock")
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn acquire_write_lock(root: &Path, meta: WorkspaceLockMeta) -> Result<WorkspaceLockGuard> {
    let path = lock_file_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建锁目录 {} 失败", parent.display()))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("打开锁文件 {} 失败", path.display()))?;

    let mut flock = match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(guard) => guard,
        Err((mut file, Errno::EWOULDBLOCK)) => {
            let mut raw = String::new();
            let _ = file.seek(SeekFrom::Start(0));
            let _ = file.read_to_string(&mut raw);
            if let Ok(existing) = serde_json::from_str::<WorkspaceLockMeta>(&raw) {
                anyhow::bail!(
                    "工作区写锁被占用（{:?} pid {}，任务 {}）：{}",
                    existing.owner,
                    existing.pid,
                    existing.kind,
                    existing.cmdline
                );
            }
            anyhow::bail!("工作区写锁正被其他任务占用，请稍后重试");
        }
        Err((_, err)) => anyhow::bail!("获取工作区锁 {} 失败：{}", path.display(), err),
    };

    let json = serde_json::to_string_pretty(&meta)?;
    flock.set_len(0)?;
    flock.seek(SeekFrom::Start(0))?;
    flock.write_all(json.as_bytes())?;
    flock.flush()?;

    Ok(WorkspaceLockGuard {
        _flock: flock,
        meta,
    })
}

/// Inspect whether another process currently holds the workspace write lock.
/// Falls back to legacy `/proc` scan of `owbm build` when no `flock` is held.
pub fn inspect_active_lock(root: &Path, exclude_pid: i32) -> Option<WorkspaceLockMeta> {
    let path = lock_file_path(root);
    if path.is_file() {
        if let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) {
            match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
                Ok(_unheld) => {
                    // Lock is not held by any live process; drop immediately.
                }
                Err((mut file, Errno::EWOULDBLOCK)) => {
                    let mut raw = String::new();
                    let _ = file.seek(SeekFrom::Start(0));
                    if file.read_to_string(&mut raw).is_ok() {
                        if let Ok(meta) = serde_json::from_str::<WorkspaceLockMeta>(&raw) {
                            if meta.pid != exclude_pid {
                                return Some(meta);
                            }
                            return None;
                        }
                    }
                    return Some(WorkspaceLockMeta {
                        pid: 0,
                        owner: LockOwner::Cli,
                        kind: "unknown".into(),
                        task_id: None,
                        started_epoch: 0,
                        log_path: None,
                        cmdline: "active lock".into(),
                    });
                }
                Err(_) => {}
            }
        }
    }

    if let Some(active) = crate::build_log::find_active_build(root, exclude_pid) {
        return Some(WorkspaceLockMeta {
            pid: active.pid,
            owner: LockOwner::Cli,
            kind: "build".into(),
            task_id: None,
            started_epoch: 0,
            log_path: None,
            cmdline: active.cmdline,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;

    #[test]
    fn test_flock_exclusive_and_inspect() {
        let dir = temp_dir_for_test("flock-lock");
        let meta = WorkspaceLockMeta {
            pid: 12345,
            owner: LockOwner::Cli,
            kind: "build".into(),
            task_id: Some("run-1".into()),
            started_epoch: 1000,
            log_path: Some("/tmp/build.log".into()),
            cmdline: "owbm build -j8".into(),
        };
        let guard = acquire_write_lock(&dir, meta.clone()).unwrap();
        assert!(acquire_write_lock(&dir, meta.clone()).is_err());

        let seen = inspect_active_lock(&dir, 99999).expect("should detect active lock");
        assert_eq!(seen.pid, 12345);
        assert_eq!(seen.owner, LockOwner::Cli);
        assert_eq!(seen.log_path.as_deref(), Some("/tmp/build.log"));
        assert!(inspect_active_lock(&dir, 12345).is_none());

        drop(guard);
        assert!(inspect_active_lock(&dir, 99999).is_none());
        let _ = acquire_write_lock(&dir, meta).expect("lock should be re-acquirable after drop");
        let _ = fs::remove_dir_all(&dir);
    }
}
