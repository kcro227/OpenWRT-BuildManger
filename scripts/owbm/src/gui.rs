use anyhow::{Context, Result};
use colored::Colorize;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::app::{CONFIG_FILE, SRCS_DIR, TARGETS_DIR};
use crate::config::{read_current_target, read_owrt_target_from};
use crate::owrt::{archive_config, scan_owrt_targets, OwrtTarget};
use crate::targets::{switch_to_at, SwitchDecision, SwitchOutcome};

const INDEX_HTML: &str = include_str!("../web/index.html");

type ApiResult = std::result::Result<Value, (u16, String)>;

#[derive(Debug, Serialize)]
pub struct ConfigEntry {
    pub line: usize,
    pub key: String,
    pub value: String,
}

pub fn run(host: &str, port: u16) -> Result<()> {
    let root = std::env::current_dir().context("无法获取当前工作目录")?;
    if !root.join(CONFIG_FILE).is_file() {
        anyhow::bail!(
            "当前目录 {} 没有 .config，请在 /home/ikun/openwrt 下运行 owbm gui",
            root.display()
        );
    }
    let listener = TcpListener::bind((host, port))
        .with_context(|| format!("绑定 {}:{} 失败", host, port))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let shown_host = if host == "0.0.0.0" || host == "::" {
        "127.0.0.1".to_string()
    } else {
        host.to_string()
    };
    println!("{}", format!("owbm GUI: http://{}:{}/", shown_host, addr.port()).cyan());
    println!("{}", format!("工作目录: {}", root.display()).cyan());
    println!("Ctrl+C 退出");

    let root = Arc::new(root);
    loop {
        if crate::app::INTERRUPTED.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let r = root.clone();
                thread::spawn(move || {
                    let _ = handle_connection(stream, &r);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => thread::sleep(Duration::from_millis(200)),
        }
    }
    Ok(())
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn handle_connection(mut stream: TcpStream, root: &Path) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end;
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = find_subslice(&buf, b"\r\n\r\n") {
            head_end = p;
            break;
        }
        if buf.len() > 256 * 1024 {
            return Ok(());
        }
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut content_length: usize = 0;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    let (status, ctype, out) = dispatch(&method, &target, &body, root);
    let status_text = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        status_text,
        ctype,
        out.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&out)?;
    let _ = stream.flush();
    Ok(())
}

fn json_out(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_else(|_| b"{\"error\":\"serialize\"}".to_vec())
}

fn dispatch(method: &str, target: &str, body: &[u8], root: &Path) -> (u16, &'static str, Vec<u8>) {
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    if method == "GET" && (path == "/" || path == "/index.html") {
        return (200, "text/html; charset=utf-8", INDEX_HTML.as_bytes().to_vec());
    }
    if method == "GET" && path == "/favicon.ico" {
        return (200, "image/x-icon", Vec::new());
    }

    let result: ApiResult = if method == "GET" && path == "/api/overview" {
        api_overview(root)
    } else if method == "GET" && path == "/api/targets" {
        api_targets(root)
    } else if method == "POST" && path == "/api/target/use" {
        api_target_use(root, body)
    } else if method == "POST" && path == "/api/target/save" {
        api_target_save(root)
    } else if method == "GET" && path == "/api/config" {
        api_config(root)
    } else if method == "POST" && path == "/api/config/set" {
        api_config_set(root, body)
    } else if method == "POST" && path == "/api/build/start" {
        api_build_start(root, body)
    } else if method == "POST" && path == "/api/build/stop" {
        api_build_stop(root)
    } else if method == "GET" && path == "/api/logs" {
        api_logs_list(root)
    } else if method == "GET" && path.starts_with("/api/logs/") {
        let id = &path["/api/logs/".len()..];
        api_log_detail(root, id, query)
    } else if method == "POST" && path == "/api/source/update" {
        api_source_update(root)
    } else if method == "GET" && path == "/api/packagelist" {
        api_packagelist(root)
    } else if method == "POST" && path == "/api/packagelist" {
        api_packagelist_save(root, body)
    } else if method == "POST" && path == "/api/sync" {
        api_sync(root)
    } else {
        Err((404, format!("未知路径: {} {}", method, path)))
    };

    match result {
        Ok(v) => (200, "application/json; charset=utf-8", json_out(&v)),
        Err((code, msg)) => (
            code,
            "application/json; charset=utf-8",
            json_out(&json!({ "error": msg })),
        ),
    }
}

fn api_err(e: anyhow::Error) -> (u16, String) {
    (500, format!("{:#}", e))
}

fn bad(msg: impl Into<String>) -> (u16, String) {
    (400, msg.into())
}

fn json_body(body: &[u8]) -> std::result::Result<Value, (u16, String)> {
    serde_json::from_slice(body).map_err(|e| bad(format!("无效 JSON: {}", e)))
}

fn json_value(entries: &[ConfigEntry]) -> Value {
    serde_json::to_value(entries).unwrap_or(Value::Null)
}

fn git_text(dir: &Path, args: &[&str]) -> String {
    if dir.as_os_str().is_empty() {
        return String::new();
    }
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

fn git_summary(dir: &Path) -> Value {
    let porcelain = git_text(dir, &["status", "--porcelain"]);
    json!({
        "branch": git_text(dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "head": git_text(dir, &["rev-parse", "--short", "HEAD"]),
        "subject": git_text(dir, &["log", "-1", "--format=%s"]),
        "dirty": porcelain.lines().filter(|l| !l.trim().is_empty()).count(),
    })
}

fn meta_value(root: &Path, m: &crate::build_log::BuildMeta) -> Value {
    let path = crate::build_log::build_log_root(root)
        .join(&m.id)
        .join("build.log");
    let size = fs::metadata(&path).map(|x| x.len()).unwrap_or(0);
    let mut v = serde_json::to_value(m).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert("log_size".to_string(), json!(size));
    }
    v
}

fn targets_rows(root: &Path) -> std::result::Result<(String, Vec<Value>), (u16, String)> {
    let owbm = read_current_target(&root.join(CONFIG_FILE))
        .map_err(api_err)?
        .unwrap_or_default();
    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm)).unwrap_or_default();
    let current = read_owrt_target_from(&root.join(CONFIG_FILE)).map_err(api_err)?;
    let rows: Vec<Value> = known
        .iter()
        .map(|t| {
            json!({
                "id": t.id(),
                "archived": archive_config(&root.join(TARGETS_DIR), &owbm, t).is_file(),
                "current": current.as_ref() == Some(t),
            })
        })
        .collect();
    Ok((owbm, rows))
}

fn api_overview(root: &Path) -> ApiResult {
    let fields = crate::status::status_fields_at(root).map_err(api_err)?;
    let mut sm = Map::new();
    for (k, v) in fields {
        sm.insert(k.to_ascii_lowercase(), Value::String(v));
    }
    let owbm = sm
        .get("owbm_target")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let src_dir = sm
        .get("src_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm)).unwrap_or_default();
    let current = read_owrt_target_from(&root.join(CONFIG_FILE)).map_err(api_err)?;
    let rows: Vec<Value> = known
        .iter()
        .map(|t| {
            json!({
                "id": t.id(),
                "archived": archive_config(&root.join(TARGETS_DIR), &owbm, t).is_file(),
                "current": current.as_ref() == Some(t),
            })
        })
        .collect();
    let mut owbm_targets: Vec<String> = fs::read_dir(root.join(TARGETS_DIR))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    owbm_targets.sort();

    let active: Vec<Value> = crate::build_log::find_active_builds(root, 0)
        .into_iter()
        .map(|a| json!({ "pid": a.pid, "cmdline": a.cmdline }))
        .collect();
    let runs = crate::build_log::list_runs(root, 8);
    let logs: Vec<Value> = runs.iter().map(|m| meta_value(root, m)).collect();
    let latest = logs.first().cloned().unwrap_or(Value::Null);

    Ok(json!({
        "status": sm,
        "owbm_target": owbm,
        "owbm_targets": owbm_targets,
        "targets": rows,
        "build": { "active": active, "latest": latest },
        "logs": logs,
        "git": git_summary(Path::new(&src_dir)),
        "nproc": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

fn api_targets(root: &Path) -> ApiResult {
    let (owbm, rows) = targets_rows(root)?;
    Ok(json!({ "owbm_target": owbm, "targets": rows }))
}

fn api_target_use(root: &Path, body: &[u8]) -> ApiResult {
    let v = json_body(body)?;
    let target = v
        .get("target")
        .and_then(|x| x.as_str())
        .ok_or_else(|| bad("缺少 target"))?;
    let decision = match v.get("decision").and_then(|x| x.as_str()) {
        Some("save") => Some(SwitchDecision::Save),
        Some("discard") => Some(SwitchDecision::Discard),
        Some("abort") | Some("") | None => None,
        Some(other) => return Err(bad(format!("未知 decision: {}", other))),
    };
    let owbm = read_current_target(&root.join(CONFIG_FILE))
        .map_err(api_err)?
        .ok_or_else(|| bad("根 .config 没有 CONFIG_TARGET"))?;
    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm)).map_err(api_err)?;
    let t = OwrtTarget::resolve(target, &known).map_err(|e| bad(format!("{:#}", e)))?;
    match switch_to_at(root, &owbm, &t, decision) {
        Ok(SwitchOutcome::Switched) => Ok(json!({ "ok": true, "outcome": "switched" })),
        Ok(SwitchOutcome::BackedUp(p)) => Ok(json!({
            "ok": true, "outcome": "backed_up", "backup": p.display().to_string()
        })),
        Ok(SwitchOutcome::NoArchive) => Ok(json!({ "ok": true, "outcome": "no_archive" })),
        Ok(SwitchOutcome::Cancelled) => Ok(json!({ "ok": true, "outcome": "cancelled" })),
        Err(e) => Err((409, format!("{:#}", e))),
    }
}

fn api_target_save(root: &Path) -> ApiResult {
    let owbm = read_current_target(&root.join(CONFIG_FILE))
        .map_err(api_err)?
        .ok_or_else(|| bad("根 .config 没有 CONFIG_TARGET"))?;
    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm)).map_err(api_err)?;
    let saved = crate::targets::save_archive_at(root, &owbm, &known).map_err(api_err)?;
    Ok(json!({ "ok": true, "saved": saved.id() }))
}

pub fn parse_config_entries(content: &str) -> Vec<ConfigEntry> {
    let mut out = Vec::new();
    for (i, raw) in content.lines().enumerate() {
        let l = raw.trim();
        if let Some(rest) = l.strip_prefix("# ") {
            if let Some(k) = rest.strip_suffix(" is not set") {
                let k = k.trim();
                if k.starts_with("CONFIG_") {
                    out.push(ConfigEntry {
                        line: i + 1,
                        key: k.to_string(),
                        value: "n".to_string(),
                    });
                }
            }
            continue;
        }
        if l.starts_with("CONFIG_") {
            if let Some(eq) = l.find('=') {
                out.push(ConfigEntry {
                    line: i + 1,
                    key: l[..eq].to_string(),
                    value: l[eq + 1..].to_string(),
                });
            }
        }
    }
    out
}

fn config_line_key(line: &str) -> Option<String> {
    let l = line.trim();
    if let Some(rest) = l.strip_prefix("# ") {
        if let Some(k) = rest.strip_suffix(" is not set") {
            let k = k.trim();
            if k.starts_with("CONFIG_") {
                return Some(k.to_string());
            }
        }
        return None;
    }
    if l.starts_with("CONFIG_") {
        if let Some(eq) = l.find('=') {
            return Some(l[..eq].to_string());
        }
    }
    None
}

pub fn set_config_value(content: &str, key: &str, value: &str) -> Result<String> {
    if !key.starts_with("CONFIG_") || key.contains('=') || key.contains('\n') {
        anyhow::bail!("无效的配置 key: {}", key);
    }
    let replacement = if value == "n" {
        format!("# {} is not set", key)
    } else {
        format!("{}={}", key, value)
    };
    let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
    let mut found = false;
    for line in lines.iter_mut() {
        if config_line_key(line).as_deref() == Some(key) {
            *line = replacement.clone();
            found = true;
            break;
        }
    }
    if !found && value != "n" {
        lines.push(replacement);
    }
    let mut out = lines.join("\n");
    if content.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

pub fn split_args(s: &str) -> Vec<String> {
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
                        out.push(cur.clone());
                        cur.clear();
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

fn api_config(root: &Path) -> ApiResult {
    let (owbm, _) = targets_rows(root)?;
    let path = root.join(SRCS_DIR).join(&owbm).join(CONFIG_FILE);
    let content = fs::read_to_string(&path).map_err(|e| api_err(e.into()))?;
    let entries = parse_config_entries(&content);
    let fields = crate::status::status_fields_at(root).map_err(api_err)?;
    let dirty = fields
        .iter()
        .find(|(k, _)| k == "DIRTY")
        .map(|(_, v)| v == "true")
        .unwrap_or(true);
    Ok(json!({
        "path": path.display().to_string(),
        "line_count": content.lines().count(),
        "entries": json_value(&entries),
        "dirty": dirty,
    }))
}

fn api_config_set(root: &Path, body: &[u8]) -> ApiResult {
    let v = json_body(body)?;
    let key = v.get("key").and_then(|x| x.as_str()).ok_or_else(|| bad("缺少 key"))?;
    let value = v.get("value").and_then(|x| x.as_str()).ok_or_else(|| bad("缺少 value"))?;
    let (owbm, _) = targets_rows(root)?;
    let path = root.join(SRCS_DIR).join(&owbm).join(CONFIG_FILE);
    let content = fs::read_to_string(&path).map_err(|e| api_err(e.into()))?;
    let new = set_config_value(&content, key, value).map_err(api_err)?;
    fs::write(&path, new).map_err(|e| api_err(e.into()))?;
    Ok(json!({ "ok": true, "key": key, "value": value }))
}

fn api_build_start(root: &Path, body: &[u8]) -> ApiResult {
    let v = json_body(body).unwrap_or_else(|_| json!({}));
    let args_str = v.get("args").and_then(|x| x.as_str()).unwrap_or("");
    let args = split_args(args_str);
    let active = crate::build_log::find_active_builds(root, 0);
    if !active.is_empty() {
        let pids: Vec<String> = active.iter().map(|a| a.pid.to_string()).collect();
        return Err((409, format!("已有构建在运行（pid {}）", pids.join(","))));
    }
    let exe = std::env::current_exe().map_err(|e| api_err(e.into()))?;
    let mut cmd = Command::new(exe);
    cmd.arg("build").args(&args).current_dir(root)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| api_err(e.into()))?;
    let pid = child.id();
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(json!({ "ok": true, "pid": pid, "args": args }))
}

fn api_build_stop(root: &Path) -> ApiResult {
    let active = crate::build_log::find_active_builds(root, 0);
    let mut pids = Vec::new();
    for a in &active {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(a.pid),
            nix::sys::signal::Signal::SIGINT,
        );
        pids.push(a.pid);
    }
    Ok(json!({ "ok": true, "signaled": pids }))
}

fn api_logs_list(root: &Path) -> ApiResult {
    let runs = crate::build_log::list_runs(root, 100);
    let logs: Vec<Value> = runs.iter().map(|m| meta_value(root, m)).collect();
    Ok(json!({ "logs": logs }))
}

fn api_log_detail(root: &Path, id: &str, query: &str) -> ApiResult {
    if id.is_empty()
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(bad("非法日志 id"));
    }
    let dir = crate::build_log::build_log_root(root).join(id);
    let path = dir.join("build.log");
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(_) => return Err((404, format!("日志不存在: {}", id))),
    };
    let size = meta.len();
    let offset: u64 = query
        .split('&')
        .find_map(|p| {
            let (k, v) = p.split_once('=')?;
            if k == "offset" { v.parse().ok() } else { None }
        })
        .unwrap_or(0);
    let tail: Option<u64> = query.split('&').find_map(|p| {
        let (k, v) = p.split_once('=')?;
        if k == "tail" { v.parse().ok() } else { None }
    });
    let start = match tail {
        Some(t) => size.saturating_sub(t),
        None => offset.min(size),
    };
    let mut f = fs::File::open(&path).map_err(|e| api_err(e.into()))?;
    f.seek(SeekFrom::Start(start)).map_err(|e| api_err(e.into()))?;
    let mut buf = Vec::new();
    f.take(1024 * 1024).read_to_end(&mut buf).map_err(|e| api_err(e.into()))?;
    let next = start + buf.len() as u64;
    let text = String::from_utf8_lossy(&buf).to_string();
    Ok(json!({
        "id": id,
        "size": size,
        "start": start,
        "next": next,
        "complete": next >= size,
        "data": text,
        "meta": crate::build_log::read_meta(&dir).map(|m| meta_value(root, &m)).unwrap_or(Value::Null),
    }))
}

fn api_source_update(root: &Path) -> ApiResult {
    let owbm = read_current_target(&root.join(CONFIG_FILE))
        .map_err(api_err)?
        .ok_or_else(|| bad("根 .config 没有 CONFIG_TARGET"))?;
    let src = root.join(SRCS_DIR).join(&owbm);
    if !src.is_dir() {
        return Err(bad(format!("源码目录不存在: {}", src.display())));
    }
    let before = git_text(&src, &["rev-parse", "HEAD"]);
    let out = Command::new("git")
        .arg("-C")
        .arg(&src)
        .args(["pull", "--ff-only"])
        .output()
        .map_err(|e| api_err(e.into()))?;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let after = git_text(&src, &["rev-parse", "HEAD"]);
    Ok(json!({
        "ok": out.status.success(),
        "exit_code": out.status.code(),
        "output": text,
        "changed": before != after,
        "head": git_text(&src, &["rev-parse", "--short", "HEAD"]),
    }))
}

fn api_packagelist(_root: &Path) -> ApiResult {
    let path = crate::packages::current_packagelist_path().map_err(api_err)?;
    let text = fs::read_to_string(&path).unwrap_or_default();
    Ok(json!({ "path": path.display().to_string(), "text": text }))
}

fn api_packagelist_save(_root: &Path, body: &[u8]) -> ApiResult {
    let v = json_body(body)?;
    let text = v.get("text").and_then(|x| x.as_str()).ok_or_else(|| bad("缺少 text"))?;
    let path = crate::packages::current_packagelist_path().map_err(api_err)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| api_err(e.into()))?;
    }
    fs::write(&path, text).map_err(|e| api_err(e.into()))?;
    Ok(json!({ "ok": true, "path": path.display().to_string() }))
}

fn api_sync(root: &Path) -> ApiResult {
    let path = crate::packages::current_packagelist_path().map_err(api_err)?;
    let missing = crate::packages::sync_check(root, &path).map_err(api_err)?;
    Ok(json!({ "missing": missing }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_config_entries_basic() {
        let content = "# CONFIG_FOO is not set\nCONFIG_BAR=y\nCONFIG_BAZ=\"hello\"\n# a comment\n";
        let e = parse_config_entries(content);
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].key, "CONFIG_FOO");
        assert_eq!(e[0].value, "n");
        assert_eq!(e[1].key, "CONFIG_BAR");
        assert_eq!(e[1].value, "y");
        assert_eq!(e[2].value, "\"hello\"");
    }

    #[test]
    fn test_set_config_value_toggle() {
        let content = "# CONFIG_FOO is not set\nCONFIG_BAR=y\n";
        let a = set_config_value(content, "CONFIG_FOO", "y").unwrap();
        assert!(a.contains("CONFIG_FOO=y"));
        assert!(!a.contains("# CONFIG_FOO is not set"));
        let b = set_config_value(&a, "CONFIG_BAR", "n").unwrap();
        assert!(b.contains("# CONFIG_BAR is not set"));
        let c = set_config_value(&b, "CONFIG_NEW", "m").unwrap();
        assert!(c.ends_with("CONFIG_NEW=m\n"));
    }

    #[test]
    fn test_split_args_quotes() {
        let a = split_args("-j16 V=s \"foo bar\" 'a b'");
        assert_eq!(
            a,
            vec!["-j16".to_string(), "V=s".to_string(), "foo bar".to_string(), "a b".to_string()]
        );
        assert!(split_args("   ").is_empty());
    }
}
