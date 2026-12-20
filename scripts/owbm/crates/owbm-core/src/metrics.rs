use nix::sys::statvfs::statvfs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostMetrics {
    pub cpu_percent: f32,
    pub cpu_cores: usize,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub swap_used_mb: u64,
    pub swap_total_mb: u64,
    pub zram_used_mb: u64,
    pub zram_total_mb: u64,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
    pub load_avg_1m: f32,
}

#[derive(Debug, Default, Clone, Copy)]
struct CpuTimes {
    idle: u64,
    total: u64,
}

#[derive(Debug, Default)]
pub struct HostMonitor {
    prev_cpu: Option<CpuTimes>,
}

impl HostMonitor {
    pub fn new() -> Self {
        let mut m = Self { prev_cpu: None };
        m.prev_cpu = read_cpu_times();
        m
    }

    pub fn sample(&mut self, workspace_root: &Path) -> HostMetrics {
        let cur_cpu = read_cpu_times();
        let cpu_percent = match (self.prev_cpu, cur_cpu) {
            (Some(prev), Some(cur)) => {
                let total_d = cur.total.saturating_sub(prev.total);
                let idle_d = cur.idle.saturating_sub(prev.idle);
                if total_d == 0 {
                    0.0
                } else {
                    (((total_d.saturating_sub(idle_d)) as f64 / total_d as f64) * 100.0) as f32
                }
            }
            _ => 0.0,
        };
        if cur_cpu.is_some() {
            self.prev_cpu = cur_cpu;
        }

        let (mem_total_kb, mem_avail_kb, swap_total_kb, swap_free_kb) = read_meminfo();
        let mem_used_kb = mem_total_kb.saturating_sub(mem_avail_kb);
        let swap_used_kb = swap_total_kb.saturating_sub(swap_free_kb);
        let (zram_total_kb, zram_used_kb) = read_zram_swaps();
        let (disk_free_gb, disk_total_gb) = read_disk_gb(workspace_root);
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let load_avg_1m = read_loadavg_1m();

        HostMetrics {
            cpu_percent: (cpu_percent * 10.0).round() / 10.0,
            cpu_cores,
            mem_used_mb: mem_used_kb / 1024,
            mem_total_mb: mem_total_kb / 1024,
            swap_used_mb: swap_used_kb / 1024,
            swap_total_mb: swap_total_kb / 1024,
            zram_used_mb: zram_used_kb / 1024,
            zram_total_mb: zram_total_kb / 1024,
            disk_free_gb: (disk_free_gb * 100.0).round() / 100.0,
            disk_total_gb: (disk_total_gb * 100.0).round() / 100.0,
            load_avg_1m,
        }
    }
}

fn read_cpu_times() -> Option<CpuTimes> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let vals: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
    if vals.len() < 4 {
        return None;
    }
    let idle = vals[3].saturating_add(vals.get(4).copied().unwrap_or(0));
    let total: u64 = vals.iter().copied().sum();
    Some(CpuTimes { idle, total })
}

fn parse_mem_kb(line: &str) -> u64 {
    line.split_whitespace()
        .nth(1)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

fn read_meminfo() -> (u64, u64, u64, u64) {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return (0, 0, 0, 0);
    };
    let mut mem_total = 0u64;
    let mut mem_avail = 0u64;
    let mut swap_total = 0u64;
    let mut swap_free = 0u64;
    for line in text.lines() {
        if line.starts_with("MemTotal:") {
            mem_total = parse_mem_kb(line);
        } else if line.starts_with("MemAvailable:") {
            mem_avail = parse_mem_kb(line);
        } else if line.starts_with("SwapTotal:") {
            swap_total = parse_mem_kb(line);
        } else if line.starts_with("SwapFree:") {
            swap_free = parse_mem_kb(line);
        }
    }
    (mem_total, mem_avail, swap_total, swap_free)
}

fn read_zram_swaps() -> (u64, u64) {
    let Ok(text) = fs::read_to_string("/proc/swaps") else {
        return (0, 0);
    };
    let mut total = 0u64;
    let mut used = 0u64;
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 && cols[0].contains("zram") {
            total = total.saturating_add(cols[2].parse::<u64>().unwrap_or(0));
            used = used.saturating_add(cols[3].parse::<u64>().unwrap_or(0));
        }
    }
    (total, used)
}

fn read_disk_gb(path: &Path) -> (f64, f64) {
    let target = if path.exists() { path } else { Path::new("/") };
    let Ok(st) = statvfs(target) else {
        return (0.0, 0.0);
    };
    let block_size = st.fragment_size() as f64;
    let total = (st.blocks() as f64) * block_size / (1024.0 * 1024.0 * 1024.0);
    let free = (st.blocks_available() as f64) * block_size / (1024.0 * 1024.0 * 1024.0);
    (free, total)
}

fn read_loadavg_1m() -> f32 {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f32>().ok())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_host_monitor_samples_linux() {
        let mut mon = HostMonitor::new();
        let m = mon.sample(Path::new("/"));
        assert!(m.cpu_cores >= 1);
        assert!(m.mem_total_mb > 0);
        assert!(m.disk_total_gb > 0.0);
    }
}
