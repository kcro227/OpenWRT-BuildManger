use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::build_log::BuildMeta;
use crate::constants::OWBM_STATE_DIR;

pub const DEFAULT_MAX_UNACKED_RUNS: usize = 3;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 50 * 1024 * 1024; // 50 MiB
pub const DEFAULT_MAX_SINGLE_RUN_BYTES: u64 = 100 * 1024 * 1024; // 100 MiB

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolLogEntry {
    pub seq: u64,
    pub ts_ms: u64,
    pub stream: LogStream,
    pub level: LogLevel,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpoolRunMeta {
    pub run_id: String,
    pub task_kind: String,
    pub title: String,
    pub status: String, // running | succeeded | failed | cancelled
    pub started_epoch: u64,
    pub ended_epoch: u64,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub success: bool,
    pub interrupted: bool,
    pub final_seq: u64,
    pub total_bytes: u64,
    pub truncated: bool,
    pub owbm_target: String,
    pub owrt_target: String,
    pub build_meta: Option<BuildMeta>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SpoolQuota {
    pub max_unacked_runs: usize,
    pub max_total_bytes: u64,
    pub max_single_run_bytes: u64,
}

impl Default for SpoolQuota {
    fn default() -> Self {
        Self {
            max_unacked_runs: DEFAULT_MAX_UNACKED_RUNS,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_single_run_bytes: DEFAULT_MAX_SINGLE_RUN_BYTES,
        }
    }
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn strip_ansi_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn classify_log_level(line: &str) -> LogLevel {
    let plain = if line.contains('\x1b') {
        std::borrow::Cow::Owned(strip_ansi_simple(line))
    } else {
        std::borrow::Cow::Borrowed(line)
    };
    let lower = plain.to_ascii_lowercase();
    if lower.contains("error:")
        || lower.contains("fatal:")
        || lower.contains("make[") && lower.contains("***")
        || lower.starts_with("make: ***")
        || lower.contains("failed to build")
        || lower.contains("segmentation fault")
        || lower.contains("no space left on device")
    {
        LogLevel::Error
    } else if lower.contains("warning:")
        || lower.contains("[warn]")
        || lower.starts_with("warn:")
        || lower.starts_with("警告")
    {
        LogLevel::Warn
    } else {
        LogLevel::Info
    }
}

pub fn spool_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join(OWBM_STATE_DIR).join("spool")
}

#[derive(Debug, Clone)]
pub struct SpoolManager {
    root: PathBuf,
    quota: SpoolQuota,
}

pub struct SpoolWriter {
    run_dir: PathBuf,
    chunks_file: File,
    max_bytes: u64,
    pub meta: SpoolRunMeta,
}

impl SpoolWriter {
    pub fn append(&mut self, stream: LogStream, text: String) -> SpoolLogEntry {
        self.meta.final_seq += 1;
        let entry = SpoolLogEntry {
            seq: self.meta.final_seq,
            ts_ms: now_epoch_ms(),
            stream,
            level: classify_log_level(&text),
            text,
        };
        if let Ok(line) = serde_json::to_string(&entry) {
            let bytes_len = (line.len() + 1) as u64;
            if self.meta.total_bytes.saturating_add(bytes_len) <= self.max_bytes {
                if writeln!(self.chunks_file, "{line}").is_ok() {
                    self.meta.total_bytes = self.meta.total_bytes.saturating_add(bytes_len);
                }
            } else {
                self.meta.truncated = true;
            }
        }
        entry
    }

    pub fn flush(&mut self) {
        let _ = self.chunks_file.flush();
    }

    pub fn save_meta(&self) -> Result<()> {
        let s = serde_json::to_string_pretty(&self.meta)?;
        fs::write(self.run_dir.join("meta.json"), s)?;
        Ok(())
    }

    pub fn finish(
        &mut self,
        status: &str,
        exit_code: Option<i32>,
        success: bool,
        interrupted: bool,
        duration_ms: u64,
    ) -> Result<SpoolRunMeta> {
        self.flush();
        self.meta.status = status.to_string();
        self.meta.ended_epoch = crate::lock::now_epoch_secs();
        self.meta.duration_ms = duration_ms;
        self.meta.exit_code = exit_code;
        self.meta.success = success;
        self.meta.interrupted = interrupted;
        self.save_meta()?;
        Ok(self.meta.clone())
    }
}

impl SpoolManager {
    pub fn new(workspace_root: &Path, quota: SpoolQuota) -> Self {
        Self {
            root: spool_root(workspace_root),
            quota,
        }
    }

    pub fn quota(&self) -> SpoolQuota {
        self.quota
    }

    pub fn set_quota(&mut self, quota: SpoolQuota) {
        self.quota = quota;
    }

    pub fn create_run(&self, meta: SpoolRunMeta) -> Result<SpoolWriter> {
        fs::create_dir_all(&self.root)
            .with_context(|| format!("创建临时日志缓冲目录 {} 失败", self.root.display()))?;
        let run_dir = self.root.join(&meta.run_id);
        fs::create_dir_all(&run_dir)?;
        let chunks_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(run_dir.join("chunks.jsonl"))?;
        let writer = SpoolWriter {
            run_dir,
            chunks_file,
            max_bytes: self.quota.max_single_run_bytes,
            meta,
        };
        writer.save_meta()?;
        Ok(writer)
    }

    pub fn get_meta(&self, run_id: &str) -> Option<SpoolRunMeta> {
        if !is_safe_run_id(run_id) {
            return None;
        }
        let s = fs::read_to_string(self.root.join(run_id).join("meta.json")).ok()?;
        serde_json::from_str(&s).ok()
    }

    pub fn list_runs(&self) -> Vec<SpoolRunMeta> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(&self.root) else {
            return out;
        };
        for e in rd.flatten() {
            if !e.path().is_dir() {
                continue;
            }
            if let Ok(s) = fs::read_to_string(e.path().join("meta.json")) {
                if let Ok(m) = serde_json::from_str::<SpoolRunMeta>(&s) {
                    out.push(m);
                }
            }
        }
        out.sort_by(|a, b| {
            b.started_epoch
                .cmp(&a.started_epoch)
                .then_with(|| b.run_id.cmp(&a.run_id))
        });
        out
    }

    pub fn read_after_seq(
        &self,
        run_id: &str,
        after_seq: u64,
        limit: usize,
    ) -> Result<(Vec<SpoolLogEntry>, bool)> {
        if !is_safe_run_id(run_id) {
            anyhow::bail!("非法 run_id: {}", run_id);
        }
        let chunks_path = self.root.join(run_id).join("chunks.jsonl");
        if !chunks_path.is_file() {
            return Ok((Vec::new(), false));
        }
        let f = File::open(&chunks_path)?;
        let reader = BufReader::new(f);
        let cap = limit.clamp(1, 5000);
        let mut items = Vec::new();
        let mut has_more = false;
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(entry) = serde_json::from_str::<SpoolLogEntry>(&line) {
                if entry.seq > after_seq {
                    if items.len() < cap {
                        items.push(entry);
                    } else {
                        has_more = true;
                        break;
                    }
                }
            }
        }
        Ok((items, has_more))
    }

    /// Client acknowledges that it has archived `run_id` locally; immediately delete server copy.
    pub fn ack_and_delete(&self, run_id: &str) -> Result<bool> {
        if !is_safe_run_id(run_id) {
            anyhow::bail!("非法 run_id: {}", run_id);
        }
        let dir = self.root.join(run_id);
        if dir.is_dir() {
            fs::remove_dir_all(&dir)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Enforce strict FIFO quota on completed unarchived spool directories so WSL disk never bloats.
    pub fn enforce_quota(&self, active_run_id: Option<&str>) -> usize {
        let mut runs = self.list_runs();
        // Keep newest first; we evict from the tail (oldest completed runs).
        runs.retain(|r| Some(r.run_id.as_str()) != active_run_id && r.status != "running");
        let mut removed = 0usize;

        while runs.len() > self.quota.max_unacked_runs {
            if let Some(oldest) = runs.pop() {
                if self.ack_and_delete(&oldest.run_id).unwrap_or(false) {
                    removed += 1;
                }
            }
        }

        let mut total_bytes: u64 = runs.iter().map(|r| dir_size(&self.root.join(&r.run_id))).sum();
        while total_bytes > self.quota.max_total_bytes && !runs.is_empty() {
            if let Some(oldest) = runs.pop() {
                let sz = dir_size(&self.root.join(&oldest.run_id));
                if self.ack_and_delete(&oldest.run_id).unwrap_or(false) {
                    total_bytes = total_bytes.saturating_sub(sz);
                    removed += 1;
                }
            }
        }
        removed
    }
}

fn is_safe_run_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
}

fn dir_size(dir: &Path) -> u64 {
    let mut sum = 0u64;
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if let Ok(md) = e.metadata() {
                if md.is_file() {
                    sum = sum.saturating_add(md.len());
                }
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;

    fn sample_meta(id: &str, started: u64) -> SpoolRunMeta {
        SpoolRunMeta {
            run_id: id.into(),
            task_kind: "compile".into(),
            title: "Build".into(),
            status: "running".into(),
            started_epoch: started,
            ended_epoch: 0,
            duration_ms: 0,
            exit_code: None,
            success: false,
            interrupted: false,
            final_seq: 0,
            total_bytes: 0,
            truncated: false,
            owbm_target: "immortal".into(),
            owrt_target: "mediatek/filogic".into(),
            build_meta: None,
        }
    }

    #[test]
    fn test_spool_replay_ack_and_quota() {
        let dir = temp_dir_for_test("spool");
        let mgr = SpoolManager::new(
            &dir,
            SpoolQuota {
                max_unacked_runs: 2,
                max_total_bytes: 1024 * 1024,
                max_single_run_bytes: 1024 * 1024,
            },
        );

        for (i, id) in ["r1", "r2", "r3"].iter().enumerate() {
            let mut w = mgr.create_run(sample_meta(id, 100 + i as u64)).unwrap();
            w.append(LogStream::Stdout, format!("line 1 of {id}"));
            w.append(LogStream::Stderr, format!("error: boom in {id}"));
            w.finish("succeeded", Some(0), true, false, 120).unwrap();
        }

        let (entries, more) = mgr.read_after_seq("r3", 0, 10).unwrap();
        assert!(!more);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].seq, 1);
        assert_eq!(entries[1].level, LogLevel::Error);

        let (tail, _) = mgr.read_after_seq("r3", 1, 10).unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].seq, 2);

        let evicted = mgr.enforce_quota(None);
        assert_eq!(evicted, 1);
        assert!(mgr.get_meta("r1").is_none());
        assert!(mgr.get_meta("r2").is_some());

        assert!(mgr.ack_and_delete("r3").unwrap());
        assert!(mgr.get_meta("r3").is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
