use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::rest::{ExternalLockInfo, HostMetricsDto, LogEntryDto, TaskSummary};

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Snapshot {
        active_task: Option<TaskSummary>,
        external_lock: Option<ExternalLockInfo>,
        unacked_runs: Vec<TaskSummary>,
        host_metrics: HostMetricsDto,
    },
    TaskStarted {
        task: TaskSummary,
    },
    TaskStepChanged {
        run_id: String,
        step_index: usize,
        step_name: String,
        status: String,
        duration_ms: u64,
    },
    TaskLogBatch {
        run_id: String,
        entries: Vec<LogEntryDto>,
    },
    TaskFinished {
        task: TaskSummary,
    },
    ExternalBuildStatus {
        active: Option<ExternalLockInfo>,
    },
    ExternalBuildLogBatch {
        task_id: String,
        lines: Vec<String>,
    },
    HostMetrics {
        metrics: HostMetricsDto,
    },
    WorkspaceChanged {
        reason: String,
    },
    DaemonShuttingDown {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PtyControlMessage {
    Resize { cols: u16, rows: u16 },
    Exit { code: Option<i32> },
}
