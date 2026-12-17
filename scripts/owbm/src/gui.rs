use anyhow::{Context, Result};
use eframe::egui;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::app::{CONFIG_FILE, SRCS_DIR, TARGETS_DIR};
use crate::build_log::BuildMeta;
use crate::owrt::{archive_config, scan_owrt_targets, OwrtTarget};
use crate::targets::{switch_to_at, SwitchDecision, SwitchOutcome};

fn c_bg() -> egui::Color32 { egui::Color32::from_rgb(11, 15, 20) }
fn c_header() -> egui::Color32 { egui::Color32::from_rgb(15, 20, 27) }
fn c_sidebar() -> egui::Color32 { egui::Color32::from_rgb(15, 20, 27) }
fn c_panel() -> egui::Color32 { egui::Color32::from_rgb(20, 26, 34) }
fn c_card() -> egui::Color32 { egui::Color32::from_rgb(26, 34, 44) }
fn c_border() -> egui::Color32 { egui::Color32::from_rgb(35, 44, 56) }
fn c_text() -> egui::Color32 { egui::Color32::from_rgb(230, 237, 243) }
fn c_muted() -> egui::Color32 { egui::Color32::from_rgb(139, 148, 158) }
fn c_accent() -> egui::Color32 { egui::Color32::from_rgb(56, 189, 248) }
fn c_ok() -> egui::Color32 { egui::Color32::from_rgb(52, 211, 153) }
fn c_bad() -> egui::Color32 { egui::Color32::from_rgb(248, 113, 113) }
fn c_warn() -> egui::Color32 { egui::Color32::from_rgb(251, 191, 36) }
fn c_hover() -> egui::Color32 { egui::Color32::from_rgb(31, 41, 55) }
fn c_accent_soft() -> egui::Color32 { egui::Color32::from_rgba_unmultiplied(56, 189, 248, 28) }

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Overview,
    Targets,
    Config,
    Build,
    Logs,
    Packages,
}

#[derive(Clone)]
struct TargetRow {
    id: String,
    archived: bool,
    current: bool,
}

#[derive(Clone)]
struct ConfigEntry {
    key: String,
    value: String,
}

#[derive(Clone)]
struct KItem {
    symbol: String,
    prompt: String,
    kind: String,
    default: String,
    depends: String,
    help: String,
    path: Vec<String>,
    order: usize,
    cond: String,
}

#[derive(Clone)]
struct KMenuInfo {
    path: Vec<String>,
    title: String,
    order: usize,
    is_choice: bool,
    cond: String,
}

enum Modal {
    Dirty { target: String, detail: String },
    ConfirmLoad { target: String },
}

enum AppMsg {
    BuildLine(String),
    BuildDone(i32),
    SourceDone(i32, String),
}

struct OwbmApp {
    root: PathBuf,
    owbm_bin: PathBuf,
    view: View,
    fields: BTreeMap<String, String>,
    known_targets: Vec<OwrtTarget>,
    target_rows: Vec<TargetRow>,
    config_path: PathBuf,
    config_entries: Vec<ConfigEntry>,
    config_filter: String,
    cfg_only_modified: bool,
    cfg_only_enabled: bool,
    cfg_baseline: HashMap<String, String>,
    kconfig: Vec<KItem>,
    kmenus: Vec<KMenuInfo>,
    kconfig_loaded: bool,
    kconfig_visible: Vec<bool>,
    kconfig_error: Option<String>,
    config_values: HashMap<String, String>,
    cfg_menu_path: Vec<String>,
    cfg_selected: Option<usize>,
    cfg_edit_for: Option<usize>,
    cfg_edit_value: String,
    logs: Vec<BuildMeta>,
    selected_log: Option<String>,
    log_text: String,
    pkg_path: Option<PathBuf>,
    pkg_text: String,
    build_args: String,
    build_pid: Option<u32>,
    build_log: String,
    notice: String,
    notice_error: bool,
    modal: Option<Modal>,
    tx: Sender<AppMsg>,
    rx: Receiver<AppMsg>,
    ctx: egui::Context,
    self_test: bool,
    started: Instant,
    frames: u64,
}

pub fn run() -> Result<()> {
    let root = std::env::current_dir().context("无法获取当前工作目录")?;
    if !root.join(CONFIG_FILE).is_file() {
        anyhow::bail!(
            "当前目录 {} 没有 .config，请在 /home/ikun/openwrt 下运行 owbm gui",
            root.display()
        );
    }
    // WSLg 的 Wayland 后端没有可用的 glutin GL config，但 X11 (WSLg) 可用。
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        std::env::remove_var("WAYLAND_DISPLAY");
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([980.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native(
        "owbm 管理台",
        options,
        Box::new(|cc| Ok(Box::new(OwbmApp::new(cc)))),
    )
    .map_err(|e| anyhow::anyhow!("GUI 启动失败: {e}"))
}

impl OwbmApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let (tx, rx) = mpsc::channel();
        setup_style(&cc.egui_ctx);
        let self_test = std::env::var("OWBM_GUI_SELFTEST").map(|v| v == "1").unwrap_or(false);
        let mut app = Self {
            owbm_bin: root.join("owbm"),
            root,
            view: View::Overview,
            fields: BTreeMap::new(),
            known_targets: Vec::new(),
            target_rows: Vec::new(),
            config_path: PathBuf::new(),
            config_entries: Vec::new(),
            config_filter: String::new(),
            cfg_only_modified: false,
            cfg_only_enabled: false,
            cfg_baseline: HashMap::new(),
            kconfig: Vec::new(),
            kmenus: Vec::new(),
            kconfig_loaded: false,
            kconfig_visible: Vec::new(),
            kconfig_error: None,
            config_values: HashMap::new(),
            cfg_menu_path: Vec::new(),
            cfg_selected: None,
            cfg_edit_for: None,
            cfg_edit_value: String::new(),
            logs: Vec::new(),
            selected_log: None,
            log_text: String::new(),
            pkg_path: None,
            pkg_text: String::new(),
            build_args: format!(
                "-j{} V=s",
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1)
            ),
            build_pid: None,
            build_log: String::new(),
            notice: "就绪".to_string(),
            notice_error: false,
            modal: None,
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            self_test,
            started: Instant::now(),
            frames: 0,
        };
        app.reload_all();
        app
    }

    fn set_ok(&mut self, msg: impl Into<String>) {
        self.notice = msg.into();
        self.notice_error = false;
    }

    fn set_err(&mut self, msg: impl Into<String>) {
        self.notice = msg.into();
        self.notice_error = true;
    }

    fn reload_all(&mut self) {
        self.cfg_baseline.clear();
        self.reload_status();
        self.reload_targets();
        self.reload_config();
        self.reload_logs();
        self.reload_packagelist();
    }

    fn reload_status(&mut self) {
        match crate::status::status_fields_at(&self.root) {
            Ok(fields) => {
                self.fields = fields
                    .into_iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), v))
                    .collect();
            }
            Err(e) => self.set_err(format!("status 失败: {:#}", e)),
        }
    }

    fn reload_targets(&mut self) {
        let owbm = self.fields.get("owbm_target").cloned().unwrap_or_default();
        let src = self.root.join(SRCS_DIR).join(&owbm);
        self.known_targets = scan_owrt_targets(&src).unwrap_or_default();
        let cur = self.fields.get("owrt_target").cloned().unwrap_or_default();
        let targets_dir = self.root.join(TARGETS_DIR);
        self.target_rows = self
            .known_targets
            .iter()
            .map(|t| TargetRow {
                id: t.id(),
                archived: archive_config(&targets_dir, &owbm, t).is_file(),
                current: t.id() == cur,
            })
            .collect();
    }

    fn reload_config(&mut self) {
        if let Some(p) = self.fields.get("src_config") {
            if !p.is_empty() {
                self.config_path = PathBuf::from(p);
            }
        }
        let text = fs::read_to_string(&self.config_path).unwrap_or_default();
        self.config_entries = parse_config_entries(&text);
        self.config_values = self
            .config_entries
            .iter()
            .filter_map(|e| {
                e.key
                    .strip_prefix("CONFIG_")
                    .map(|k| (k.to_string(), e.value.clone()))
            })
            .collect();
        if self.cfg_baseline.is_empty() {
            self.cfg_baseline = self.config_values.clone();
        }
        if !self.kconfig_loaded {
            self.load_kconfig();
        }
        self.refresh_kconfig_visibility();
    }

    fn cfg_row_passes(&self, i: usize, it: &KItem) -> bool {
        if !self.kconfig_visible.get(i).copied().unwrap_or(true) {
            return false;
        }
        let v = self.config_values.get(&it.symbol).map(String::as_str).unwrap_or("n");
        if self.cfg_only_enabled {
            let enabled = if it.kind == "bool" || it.kind == "tristate" {
                matches!(v, "y" | "m")
            } else {
                !v.is_empty()
            };
            if !enabled {
                return false;
            }
        }
        if self.cfg_only_modified {
            if let Some(b) = self.cfg_baseline.get(&it.symbol) {
                if b == v { return false; }
            } else {
                return false;
            }
        }
        true
    }

    fn refresh_kconfig_visibility(&mut self) {
        self.kconfig_visible = self
            .kconfig
            .iter()
            .map(|it| kconfig_item_visible(it, &self.kmenus, &self.config_values))
            .collect();
    }

    fn load_kconfig(&mut self) {
        let src = self.fields.get("src_dir").cloned().unwrap_or_default();
        if src.is_empty() {
            return;
        }
        match parse_kconfig_tree(Path::new(&src)) {
            Ok((items, menus)) => {
                self.kconfig = items;
                self.kmenus = menus;
                self.kconfig_loaded = true;
                self.kconfig_error = None;
                self.refresh_kconfig_visibility();
            }
            Err(e) => {
                self.kconfig_error = Some(format!("Kconfig 解析失败: {:#}", e));
            }
        }
    }

    fn kconfig_set(&mut self, idx: usize, value: &str) {
        let Some(it) = self.kconfig.get(idx) else { return };
        let key = format!("CONFIG_{}", it.symbol);
        self.apply_config_set(&key, value);
        self.cfg_edit_value = value.to_string();
    }

    fn reload_logs(&mut self) {
        self.logs = crate::build_log::list_runs(&self.root, 200);
        let keep = self
            .selected_log
            .as_ref()
            .map(|id| self.logs.iter().any(|m| &m.id == id))
            .unwrap_or(false);
        if !keep {
            self.selected_log = self.logs.first().map(|m| m.id.clone());
        }
        if let Some(id) = self.selected_log.clone() {
            self.load_log_text(&id);
        }
    }

    fn load_log_text(&mut self, id: &str) {
        let p = self.root.join("logs").join("build").join(id).join("build.log");
        match fs::read(&p) {
            Ok(data) => {
                const MAX: usize = 200_000;
                if data.len() > MAX {
                    let tail = &data[data.len() - MAX..];
                    self.log_text = format!(
                        "…（只显示末尾 200KB，共 {} 字节）\n{}",
                        data.len(),
                        String::from_utf8_lossy(tail)
                    );
                } else {
                    self.log_text = String::from_utf8_lossy(&data).to_string();
                }
            }
            Err(e) => self.log_text = format!("读取日志失败: {}", e),
        }
    }

    fn reload_packagelist(&mut self) {
        self.pkg_path = self
            .fields
            .get("archive_config")
            .filter(|s| !s.is_empty())
            .map(|s| Path::new(s).with_file_name("packagelist.txt"));
        self.pkg_text = self
            .pkg_path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default();
    }

    fn drain_msgs(&mut self, _ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::BuildLine(line) => self.build_log.push_str(&line),
                AppMsg::BuildDone(code) => {
                    self.build_pid = None;
                    if code == 0 {
                        self.set_ok("构建完成（退出码 0）");
                    } else {
                        self.set_err(format!("构建结束，退出码 {}", code));
                    }
                    self.reload_all();
                }
                AppMsg::SourceDone(code, out) => {
                    if code == 0 {
                        self.set_ok(format!("源码更新完成：{}", out.trim()));
                    } else {
                        self.set_err(format!("源码更新失败：{}", out.trim()));
                    }
                    self.reload_all();
                }
            }
        }
    }

    fn do_switch(&mut self, id: &str, decision: Option<SwitchDecision>) {
        let owbm = self.fields.get("owbm_target").cloned().unwrap_or_default();
        let Some(t) = self.known_targets.iter().find(|t| t.id() == id).cloned() else {
            self.set_err(format!("未知 target: {}", id));
            return;
        };
        match switch_to_at(&self.root, &owbm, &t, decision) {
            Ok(SwitchOutcome::Switched) => {
                self.modal = None;
                self.set_ok(format!("已切换到 {} 并载入存档。", t.id()));
                self.reload_all();
            }
            Ok(SwitchOutcome::BackedUp(p)) => {
                self.modal = None;
                self.set_ok(format!(
                    "已切换到 {}；原 .config 备份为 {}。该 target 还没有存档。",
                    t.id(),
                    p.display()
                ));
                self.reload_all();
            }
            Ok(SwitchOutcome::NoArchive) => {
                self.modal = None;
                self.set_ok(format!("已切换到 {}；该 target 还没有存档。", t.id()));
                self.reload_all();
            }
            Ok(SwitchOutcome::Cancelled) => {
                self.modal = None;
                self.set_ok("已取消切换。");
            }
            Err(e) => {
                let msg = format!("{:#}", e);
                if decision.is_none() && msg.contains("未保存") {
                    self.modal = Some(Modal::Dirty {
                        target: id.to_string(),
                        detail: msg.clone(),
                    });
                }
                self.set_err(msg);
            }
        }
    }

    fn save_archive(&mut self) {
        let owbm = self.fields.get("owbm_target").cloned().unwrap_or_default();
        let known = self.known_targets.clone();
        match crate::targets::save_archive_at(&self.root, &owbm, &known) {
            Ok(t) => {
                self.set_ok(format!("已保存存档: {}", t.id()));
                self.reload_all();
            }
            Err(e) => self.set_err(format!("保存存档失败: {:#}", e)),
        }
    }

    fn apply_config_set(&mut self, key: &str, value: &str) {
        let text = match fs::read_to_string(&self.config_path) {
            Ok(t) => t,
            Err(e) => {
                self.set_err(format!("读取 .config 失败: {}", e));
                return;
            }
        };
        match set_config_value(&text, key, value) {
            Ok(new) => {
                if let Err(e) = fs::write(&self.config_path, new) {
                    self.set_err(format!("写入 .config 失败: {}", e));
                    return;
                }
                self.reload_config();
                self.reload_status();
                self.set_ok(format!("{} = {}", key, value));
            }
            Err(e) => self.set_err(format!("{:#}", e)),
        }
    }

    fn spawn_source_update(&mut self) {
        let src = self.fields.get("src_dir").cloned().unwrap_or_default();
        if src.is_empty() {
            return;
        }
        if self.build_pid.is_some() {
            self.set_err("构建运行中，暂不拉取源码更新");
            return;
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let out = Command::new("git")
                .arg("-C")
                .arg(&src)
                .args(["pull", "--ff-only"])
                .output();
            match out {
                Ok(o) => {
                    let mut text = String::from_utf8_lossy(&o.stdout).to_string();
                    text.push_str(&String::from_utf8_lossy(&o.stderr));
                    let _ = tx.send(AppMsg::SourceDone(o.status.code().unwrap_or(-1), text));
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::SourceDone(-1, format!("{}", e)));
                }
            }
            ctx.request_repaint();
        });
        self.set_ok("正在拉取源码更新...");
    }

    fn start_build(&mut self) {
        if self.build_pid.is_some() {
            self.set_err("已有构建在运行");
            return;
        }
        let args = split_args(&self.build_args);
        let mut cmd = Command::new(&self.owbm_bin);
        cmd.arg("build")
            .args(&args)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                self.build_pid = Some(pid);
                self.build_log.clear();
                self.set_ok(format!("构建已启动 (pid {})", pid));
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                thread::spawn(move || {
                    let out = child.stdout.take();
                    let err = child.stderr.take();
                    let tx2 = tx.clone();
                    let t_err = thread::spawn(move || {
                        if let Some(e) = err {
                            for line in BufReader::new(e).lines() {
                                if let Ok(l) = line {
                                    let _ = tx2.send(AppMsg::BuildLine(format!("{}\n", l)));
                                }
                            }
                        }
                    });
                    if let Some(o) = out {
                        for line in BufReader::new(o).lines() {
                            if let Ok(l) = line {
                                let _ = tx.send(AppMsg::BuildLine(format!("{}\n", l)));
                            }
                        }
                    }
                    let _ = t_err.join();
                    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                    let _ = tx.send(AppMsg::BuildDone(code));
                    ctx.request_repaint();
                });
            }
            Err(e) => self.set_err(format!("启动构建失败: {}", e)),
        }
    }

    fn stop_build(&mut self) {
        if let Some(pid) = self.build_pid {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGINT,
            );
            self.set_ok(format!("已向 pid {} 发送 SIGINT", pid));
        }
    }

    fn header(&mut self, ctx: &egui::Context) {
        let owbm = self.fields.get("owbm_target").cloned().unwrap_or_default();
        let owrt = self.fields.get("owrt_target").cloned().unwrap_or_default();
        let dirty = self.fields.get("dirty").map(|v| v == "true").unwrap_or(true);
        let build_pid = self.build_pid;
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::NONE
                    .fill(c_header())
                    .inner_margin(egui::Margin::symmetric(18, 9)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("owbm").size(21.0).strong().color(c_text()));
                    ui.label(egui::RichText::new("OpenWrt Build Manager").size(12.0).color(c_muted()));
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(if owbm.is_empty() { "无目标" } else { &owbm })
                            .size(14.0)
                            .strong()
                            .color(c_text()),
                    );
                    if !owrt.is_empty() {
                        ui.label(egui::RichText::new("›").color(c_muted()));
                        ui.label(egui::RichText::new(&owrt).size(14.0).strong().color(c_text()));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("刷新全部").clicked() {
                            self.reload_all();
                        }
                        if let Some(pid) = build_pid {
                            pill(ui, &format!("构建中 pid {}", pid), c_warn());
                        }
                        if dirty {
                            pill(ui, "未保存 (dirty)", c_bad());
                        } else {
                            pill(ui, "已保存", c_ok());
                        }
                    });
                });
            });
    }
    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(214.0)
            .frame(
                egui::Frame::NONE
                    .fill(c_sidebar())
                    .inner_margin(egui::Margin::symmetric(14, 14)),
            )
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("WORKSPACE").size(10.0).strong().color(c_muted()));
                ui.add_space(6.0);
                let top = [
                    (View::Overview, "◉", "概览"),
                    (View::Targets, "◎", "Target"),
                    (View::Config, "●", "配置"),
                ];
                for (v, icon, label) in top {
                    if nav_button(ui, self.view == v, icon, label) {
                        self.view = v;
                    }
                    ui.add_space(2.0);
                }
                ui.add_space(12.0);
                ui.label(egui::RichText::new("BUILD").size(10.0).strong().color(c_muted()));
                ui.add_space(6.0);
                let bottom = [
                    (View::Build, "⚒", "构建"),
                    (View::Logs, "▤", "日志"),
                    (View::Packages, "□", "软件包"),
                ];
                for (v, icon, label) in bottom {
                    if nav_button(ui, self.view == v, icon, label) {
                        self.view = v;
                    }
                    ui.add_space(2.0);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        egui::RichText::new(format!("owbm v{}", env!("CARGO_PKG_VERSION")))
                            .size(11.0)
                            .color(c_muted()),
                    );
                });
            });
    }
    fn page_overview(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "概览", "当前构建环境与产物的快照");
        let owbm = self.fields.get("owbm_target").cloned().unwrap_or_default();
        let owrt = self.fields.get("owrt_target").cloned().unwrap_or_default();
        let dirty = self.fields.get("dirty").map(|v| v == "true").unwrap_or(true);
        let fw = self.fields.get("firmware").cloned().unwrap_or_default();
        let fw_name = Path::new(&fw)
            .file_name()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_string();
        let src_dir = self.fields.get("src_dir").cloned().unwrap_or_default();
        let git = if src_dir.is_empty() {
            "-".to_string()
        } else {
            let branch = git_text(Path::new(&src_dir), &["rev-parse", "--abbrev-ref", "HEAD"]);
            let head = git_text(Path::new(&src_dir), &["rev-parse", "--short", "HEAD"]);
            let porcelain = git_text(Path::new(&src_dir), &["status", "--porcelain"]);
            let n = porcelain.lines().filter(|l| !l.trim().is_empty()).count();
            format!(
                "{} @ {}{}",
                if branch.is_empty() { "-" } else { &branch },
                if head.is_empty() { "-" } else { &head },
                if n > 0 { format!(" · {} 改动", n) } else { String::new() }
            )
        };

        let cards: Vec<(&str, String, Option<egui::Color32>)> = vec![
            ("owbm 目标", if owbm.is_empty() { "-".into() } else { owbm }, None),
            ("OpenWrt target", if owrt.is_empty() { "（未选择）".into() } else { owrt }, None),
            (
                "存档状态",
                if dirty { "未保存 (dirty)".into() } else { "与存档一致".into() },
                Some(if dirty { c_bad() } else { c_ok() }),
            ),
            ("固件", if fw_name.is_empty() { "无".into() } else { fw_name }, None),
            ("源码 git", git, None),
            ("源码目录", src_dir, None),
        ];
        let mut i = 0;
        while i < cards.len() {
            ui.columns(3, |cols| {
                for k in 0..3 {
                    if let Some((title, value, color)) = cards.get(i + k) {
                        card(&mut cols[k], title, value, *color);
                    }
                }
            });
            i += 3;
        }

        ui.add_space(16.0);
        section_label(ui, "快捷操作");
        ui.horizontal(|ui| {
            if ui.button("配置 .config").clicked() {
                self.view = View::Config;
            }
            if ui.button("编译").clicked() {
                self.view = View::Build;
            }
            if ui.button("拉取更新源码").clicked() {
                self.spawn_source_update();
            }
            if ui.button("保存存档").clicked() {
                self.save_archive();
            }
            if ui.button("刷新").clicked() {
                self.reload_all();
            }
        });

        ui.add_space(16.0);
        section_label(ui, "最近构建");
        if let Some(m) = self.logs.first() {
            let text = format!(
                "{}   ·   {}   ·   {} ms",
                m.id,
                state_word(m),
                m.duration_ms
            );
            ui.label(egui::RichText::new(text).size(13.0).color(c_text()));
            if !m.argv.is_empty() {
                ui.label(
                    egui::RichText::new(m.argv.iter().skip(2).cloned().collect::<Vec<_>>().join(" "))
                        .monospace()
                        .size(12.0)
                        .color(c_muted()),
                );
            }
        } else {
            ui.label(egui::RichText::new("还没有构建日志").size(13.0).color(c_muted()));
        }
        ui.label(
            egui::RichText::new("构建日志: logs/build/<id>/build.log · 元数据: meta.json")
                .color(c_muted())
                .size(11.5),
        );
    }
    fn page_targets(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "OpenWrt Target", "切换时若 .config 未保存会询问；未存档 target 的 .config 会备份为 .config.bak-*。");
        let rows = self.target_rows.clone();
        let mut action: Option<(String, u8)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for r in &rows {
                    let fill = if r.current { c_card() } else { c_panel() };
                    egui::Frame::NONE
                        .fill(fill)
                        .stroke(egui::Stroke::new(1.0, c_border()))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(&r.id).monospace().size(15.0).color(c_text()));
                                if r.current {
                                    pill(ui, "当前", c_accent());
                                }
                                if r.archived {
                                    pill(ui, "有存档", c_ok());
                                } else {
                                    pill(ui, "无存档", c_muted());
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.button("切换").clicked() {
                                        action = Some((r.id.clone(), 0));
                                    }
                                    if ui.button("载入存档").clicked() {
                                        action = Some((r.id.clone(), 1));
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("保存存档").clicked() {
                self.save_archive();
            }
            if ui.button("刷新").clicked() {
                self.reload_all();
            }
        });
        if let Some((id, kind)) = action {
            if kind == 0 {
                self.do_switch(&id, None);
            } else {
                self.modal = Some(Modal::ConfirmLoad { target: id });
            }
        }
    }

    fn config_inspector(&mut self, ui: &mut egui::Ui) {
        egui::Frame::NONE
            .fill(c_panel())
            .stroke(egui::Stroke::new(1.0, c_border()))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(egui::RichText::new("INSPECTOR").size(10.0).strong().color(c_muted()));
                ui.add_space(8.0);
                if let Some(i) = self.cfg_selected {
                    if i < self.kconfig.len() {
                        let item = self.kconfig[i].clone();
                        let value = self.config_values.get(&item.symbol).cloned().unwrap_or_default();
                        ui.label(egui::RichText::new(&item.prompt).size(16.0).strong().color(c_text()));
                        ui.add_space(10.0);
                        section_label(ui, "SYMBOL");
                        ui.horizontal(|ui| {
                            code_pill(ui, &format!("CONFIG_{}", item.symbol));
                        });
                        ui.add_space(8.0);
                        section_label(ui, "TYPE");
                        ui.label(egui::RichText::new(format!("{}  ·  当前值 {}", item.kind, value)).size(12.0).color(c_text()));
                        ui.add_space(8.0);
                        section_label(ui, "DEPENDS ON");
                        let dep = if item.depends.is_empty() { "—".to_string() } else { item.depends.clone() };
                        let dep_ok = cond_ok(&item.cond, &self.config_values);
                        ui.label(egui::RichText::new(dep).size(12.0).color(if dep_ok { c_ok() } else { c_warn() }));
                        ui.add_space(8.0);
                        section_label(ui, "DEFAULT");
                        ui.label(egui::RichText::new(if item.default.is_empty() { "—" } else { &item.default }).size(12.0).color(c_text()));
                        ui.add_space(8.0);
                        section_label(ui, "HELP");
                        if item.help.is_empty() {
                            ui.label(egui::RichText::new("—").size(12.0).color(c_muted()));
                        } else {
                            egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                                ui.label(egui::RichText::new(item.help.trim()).size(12.0).color(c_text()));
                            });
                        }
                        if item.kind != "bool" && item.kind != "tristate" {
                            ui.add_space(10.0);
                            section_label(ui, "VALUE");
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.cfg_edit_value).desired_width(170.0));
                                if accent_button(ui, "应用") {
                                    let v = self.cfg_edit_value.clone();
                                    self.kconfig_set(i, &v);
                                }
                            });
                        }
                    }
                } else {
                    ui.label(egui::RichText::new("未选择配置项").size(14.0).color(c_text()));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("从左侧列表选择一项查看详情").size(12.0).color(c_muted()));
                    ui.add_space(16.0);
                    section_label(ui, "快捷键速查");
                    for (k, d) in [
                        ("Space", "切换选中项"),
                        ("Enter", "进入菜单"),
                        ("Backspace", "返回上级"),
                        ("/", "聚焦搜索"),
                        ("Ctrl+S", "保存到存档"),
                    ] {
                        ui.horizontal(|ui| {
                            keycap(ui, k);
                            ui.label(egui::RichText::new(d).size(12.0).color(c_muted()));
                        });
                        ui.add_space(4.0);
                    }
                }
            });
    }

    fn page_config(&mut self, ui: &mut egui::Ui) {
        let dirty = self.fields.get("dirty").map(|v| v == "true").unwrap_or(true);
        let owbm = self.fields.get("owbm_target").cloned().unwrap_or_default();
        let owrt = self.fields.get("owrt_target").cloned().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("配置 .config").size(22.0).strong().color(c_text()));
            ui.add_space(8.0);
            ui.label(egui::RichText::new(format!("{} › {}", if owbm.is_empty() { "无目标" } else { &owbm }, owrt)).size(12.0).color(c_muted()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if dirty {
                    pill(ui, "● 有未保存更改", c_warn());
                } else {
                    pill(ui, "● 已保存", c_ok());
                }
                pill(ui, &format!("Kconfig {} 项", self.kconfig.len()), c_muted());
            });
        });
        if let Some(err) = self.kconfig_error.clone() {
            ui.colored_label(c_bad(), err);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.config_filter)
                    .id(egui::Id::new("owbm_config_search"))
                    .hint_text("搜索 prompt / 符号…   /")
                    .desired_width(340.0),
            );
            ui.add_space(8.0);
            if ui.add(egui::Button::selectable(self.cfg_only_modified, egui::RichText::new("仅已修改").size(12.0))).clicked() {
                self.cfg_only_modified = !self.cfg_only_modified;
            }
            if ui.add(egui::Button::selectable(self.cfg_only_enabled, egui::RichText::new("仅已启用").size(12.0))).clicked() {
                self.cfg_only_enabled = !self.cfg_only_enabled;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ghost_button(ui, "重新解析 Kconfig") {
                    self.kconfig_loaded = false;
                    self.load_kconfig();
                }
                if ui.button("↻ 刷新").clicked() {
                    self.reload_config();
                }
                if accent_button(ui, "保存到存档  Ctrl+S") {
                    self.save_archive();
                }
            });
        });
        ui.add_space(4.0);

        let q = self.config_filter.trim().to_lowercase();
        let mut new_selected: Option<usize> = None;
        let mut set_action: Option<(usize, String)> = None;
        let mut open_child: Option<String> = None;
        let mut new_len: Option<usize> = None;

        ui.horizontal(|ui| {
            if ui.link(egui::RichText::new("根目录").size(12.5)).clicked() {
                new_len = Some(0);
            }
            for (i, seg) in self.cfg_menu_path.iter().enumerate() {
                ui.label(egui::RichText::new("›").size(12.0).color(c_muted()));
                if ui.link(egui::RichText::new(seg).size(12.5)).clicked() {
                    new_len = Some(i + 1);
                }
            }
            if !self.cfg_menu_path.is_empty() && ui.link(egui::RichText::new("上一级").size(12.0)).clicked() {
                new_len = Some(self.cfg_menu_path.len() - 1);
            }
        });
        if let Some(n) = new_len {
            self.cfg_menu_path.truncate(n);
        }

        let avail_h = ui.available_height();
        let inspector_w = 330.0;
        let main_w = (ui.available_width() - inspector_w - 14.0).max(320.0);

        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(main_w, avail_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::Frame::NONE
                        .fill(c_panel())
                        .stroke(egui::Stroke::new(1.0, c_border()))
                        .corner_radius(10)
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            egui::ScrollArea::vertical()
                                .max_height(avail_h - 14.0)
                                .auto_shrink([false, false])
                                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                                .show(ui, |ui| {
                                    if q.is_empty() {
                                        let len = self.cfg_menu_path.len();
                                        let mut child_menus: Vec<usize> = self
                                            .kmenus
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, m)| {
                                                m.path.len() == len + 1 && m.path[..len] == self.cfg_menu_path[..]
                                            })
                                            .filter(|(_, m)| {
                                                self.kconfig.iter().enumerate().any(|(i, it)| {
                                                    self.kconfig_visible.get(i).copied().unwrap_or(true)
                                                        && it.path.starts_with(&m.path)
                                                })
                                            })
                                            .map(|(i, _)| i)
                                            .collect();
                                        child_menus.sort_by_key(|&i| self.kmenus[i].order);
                                        let here: Vec<usize> = self
                                            .kconfig
                                            .iter()
                                            .enumerate()
                                            .filter(|(i, it)| {
                                                self.cfg_row_passes(*i, it)
                                                    && it.path == self.cfg_menu_path
                                            })
                                            .map(|(i, _)| i)
                                            .collect();
                                        let mut seq: Vec<(usize, bool, usize)> = Vec::new();
                                        for &mi in &child_menus {
                                            seq.push((self.kmenus[mi].order, true, mi));
                                        }
                                        for &ii in &here {
                                            seq.push((self.kconfig[ii].order, false, ii));
                                        }
                                        seq.sort_by_key(|e| e.0);
                                        if seq.is_empty() {
                                            ui.label(egui::RichText::new("这个菜单下没有可配置项").size(12.5).color(c_muted()));
                                        }
                                        for (_, is_menu, idx) in &seq {
                                            if *is_menu {
                                                let m = self.kmenus[*idx].clone();
                                                let current = if m.is_choice {
                                                    self.kconfig
                                                        .iter()
                                                        .find(|it| {
                                                            it.path == m.path
                                                                && self
                                                                    .config_values
                                                                    .get(&it.symbol)
                                                                    .map(|v| v == "y")
                                                                    .unwrap_or(false)
                                                        })
                                                        .map(|it| it.prompt.clone())
                                                        .unwrap_or_default()
                                                } else {
                                                    String::new()
                                                };
                                                if menu_row(ui, &m.title, if current.is_empty() { None } else { Some(current.as_str()) }) {
                                                    open_child = Some(m.title.clone());
                                                }
                                            } else {
                                                let i = *idx;
                                                let it = self.kconfig[i].clone();
                                                let v = self.config_values.get(&it.symbol).cloned().unwrap_or_else(|| {
                                                    if it.kind == "bool" || it.kind == "tristate" {
                                                        "n".to_string()
                                                    } else {
                                                        String::new()
                                                    }
                                                });
                                                let selected = self.cfg_selected == Some(i);
                                                let mut picked: Option<usize> = None;
                                                let mut setv: Option<String> = None;
                                                kconfig_row(ui, i, &it, &v, selected, &mut picked, &mut setv);
                                                if picked.is_some() {
                                                    new_selected = Some(i);
                                                }
                                                if let Some(s) = setv {
                                                    set_action = Some((i, s));
                                                }
                                            }
                                        }
                                    } else {
                                        let total_hits = self
                                            .kconfig
                                            .iter()
                                            .enumerate()
                                            .filter(|(i, it)| {
                                                self.cfg_row_passes(*i, it)
                                                    && (it.prompt.to_lowercase().contains(&q)
                                                        || it.symbol.to_lowercase().contains(&q))
                                            })
                                            .count();
                                        let hits: Vec<usize> = self
                                            .kconfig
                                            .iter()
                                            .enumerate()
                                            .filter(|(i, it)| {
                                                self.cfg_row_passes(*i, it)
                                                    && (it.prompt.to_lowercase().contains(&q)
                                                        || it.symbol.to_lowercase().contains(&q))
                                            })
                                            .map(|(i, _)| i)
                                            .take(400)
                                            .collect();
                                        ui.label(egui::RichText::new(format!("搜索结果 {} 条（显示 {} 条）", total_hits, hits.len())).size(12.0).color(c_muted()));
                                        for i in hits {
                                            let it = self.kconfig[i].clone();
                                            let v = self.config_values.get(&it.symbol).cloned().unwrap_or_else(|| {
                                                if it.kind == "bool" || it.kind == "tristate" { "n".to_string() } else { String::new() }
                                            });
                                            let selected = self.cfg_selected == Some(i);
                                            let mut picked: Option<usize> = None;
                                            let mut setv: Option<String> = None;
                                            kconfig_row(ui, i, &it, &v, selected, &mut picked, &mut setv);
                                            if picked.is_some() {
                                                new_selected = Some(i);
                                            }
                                            if let Some(s) = setv {
                                                set_action = Some((i, s));
                                            }
                                            ui.label(egui::RichText::new(it.path.join(" / ")).size(10.5).color(c_muted()));
                                        }
                                    }
                                });
                        });
                },
            );
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(
                egui::vec2(inspector_w, avail_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    self.config_inspector(ui);
                },
            );
        });

        if let Some(name) = open_child {
            self.cfg_menu_path.push(name);
            self.cfg_selected = None;
        }
        if let Some(i) = new_selected {
            self.cfg_selected = Some(i);
            if self.cfg_edit_for != Some(i) {
                self.cfg_edit_for = Some(i);
                self.cfg_edit_value = self.config_values.get(&self.kconfig[i].symbol).cloned().unwrap_or_default();
            }
        }
        if let Some((i, v)) = set_action {
            self.kconfig_set(i, &v);
        }
    }

    fn page_build(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "构建", "make 参数与实时构建输出");
        let running = self.build_pid.is_some();
        ui.horizontal(|ui| {
            ui.label("make 参数");
            ui.add(
                egui::TextEdit::singleline(&mut self.build_args)
                    .desired_width(420.0)
                    .hint_text("-j16 V=s"),
            );
            if ui.add_enabled(!running, egui::Button::new("开始构建")).clicked() {
                self.start_build();
            }
            if ui.add_enabled(running, egui::Button::new("停止")).clicked() {
                self.stop_build();
            }
        });
        let state = if let Some(pid) = self.build_pid {
            format!("构建中 pid {}", pid)
        } else {
            "空闲".to_string()
        };
        ui.label(egui::RichText::new(state).color(c_muted()).size(12.5));
        ui.add_space(4.0);
        let mut text = std::mem::take(&mut self.build_log);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(28)
                        .interactive(false),
                );
            });
        self.build_log = text;
    }

    fn page_logs(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "构建日志", "logs/build 历史构建与完整 build.log");
        ui.horizontal(|ui| {
            if ui.button("刷新日志列表").clicked() {
                self.reload_logs();
            }
        });
        let logs = self.logs.clone();
        let mut clicked: Option<String> = None;
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for m in &logs {
                    let selected = self.selected_log.as_deref() == Some(m.id.as_str());
                    let text = format!(
                        "{}  {}  {} ms  {}",
                        m.id,
                        state_word(m),
                        m.duration_ms,
                        m.argv.iter().skip(2).cloned().collect::<Vec<_>>().join(" ")
                    );
                    if ui.selectable_label(selected, text).clicked() {
                        clicked = Some(m.id.clone());
                    }
                }
            });
        if let Some(id) = clicked {
            self.selected_log = Some(id.clone());
            self.load_log_text(&id);
        }
        let mut text = std::mem::take(&mut self.log_text);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(24)
                        .interactive(false),
                );
            });
        self.log_text = text;
    }

    fn page_packages(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "软件包", "当前 target 的 packagelist 与 sync 检查");
        ui.label(
            egui::RichText::new(
                self.pkg_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "（还没有选择 OpenWrt target）".to_string()),
            )
            .monospace()
            .size(12.5)
            .color(c_muted()),
        );
        ui.horizontal(|ui| {
            if ui.button("刷新").clicked() {
                self.reload_packagelist();
            }
            if ui.button("保存 packagelist").clicked() {
                if let Some(p) = self.pkg_path.clone() {
                    if let Err(e) = fs::write(&p, &self.pkg_text) {
                        self.set_err(format!("保存失败: {}", e));
                    } else {
                        self.set_ok("packagelist 已保存");
                    }
                }
            }
            if ui.button("sync 检查").clicked() {
                if let Some(p) = self.pkg_path.clone() {
                    match crate::packages::sync_check(&self.root, &p) {
                        Ok(missing) if missing.is_empty() => self.set_ok("sync 通过：全部找到"),
                        Ok(missing) => self.set_err(format!("缺少 {} 个包：{}", missing.len(), missing.join(", "))),
                        Err(e) => self.set_err(format!("sync 失败: {:#}", e)),
                    }
                }
            }
        });
        ui.add_space(4.0);
        let mut text = std::mem::take(&mut self.pkg_text);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(26),
                );
            });
        self.pkg_text = text;
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::NONE
                    .fill(c_header())
                    .inner_margin(egui::Margin::symmetric(16, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let color = if self.notice_error { c_bad() } else { c_muted() };
                    ui.label(egui::RichText::new(&self.notice).color(color).size(12.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "owbm {} · {}",
                                env!("CARGO_PKG_VERSION"),
                                self.root.display()
                            ))
                            .color(c_muted())
                            .size(11.5),
                        );
                    });
                });
            });
    }

    fn draw_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        let mut close = false;
        let mut switch: Option<(String, SwitchDecision)> = None;
        egui::Window::new("owbm 提示")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                match &modal {
                    Modal::Dirty { target, detail } => {
                        ui.label("当前 .config 与存档不一致（未保存）。");
                        ui.add_space(4.0);
                        ui.label(detail.as_str());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("保存并切换").clicked() {
                                switch = Some((target.clone(), SwitchDecision::Save));
                                close = true;
                            }
                            if ui.button("不保存直接切换").clicked() {
                                switch = Some((target.clone(), SwitchDecision::Discard));
                                close = true;
                            }
                            if ui.button("取消").clicked() {
                                close = true;
                            }
                        });
                    }
                    Modal::ConfirmLoad { target } => {
                        ui.label(format!(
                            "将用 {} 的存档覆盖当前 .config（未保存修改会丢失）。继续？",
                            target
                        ));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("继续").clicked() {
                                switch = Some((target.clone(), SwitchDecision::Discard));
                                close = true;
                            }
                            if ui.button("取消").clicked() {
                                close = true;
                            }
                        });
                    }
                }
            });
        if close {
            self.modal = None;
        } else {
            self.modal = Some(modal);
        }
        if let Some((id, dec)) = switch {
            self.do_switch(&id, Some(dec));
        }
    }
    fn handle_config_keys(&mut self, ctx: &egui::Context) {
        if self.view != View::Config {
            return;
        }
        let focused = ctx.memory(|m| m.focused()).is_some();
        let (slash, space, enter, backspace, ctrl_s) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Slash),
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Backspace),
                i.modifiers.command && i.key_pressed(egui::Key::S),
            )
        });
        if ctrl_s {
            self.save_archive();
            return;
        }
        if focused {
            return;
        }
        if slash {
            ctx.memory_mut(|m| m.request_focus(egui::Id::new("owbm_config_search")));
            return;
        }
        if backspace && !self.cfg_menu_path.is_empty() {
            self.cfg_menu_path.pop();
            self.cfg_selected = None;
            return;
        }
        if enter {
            if let Some(i) = self.cfg_selected {
                if let Some(it) = self.kconfig.get(i).cloned() {
                    self.cfg_menu_path = it.path;
                    self.cfg_selected = None;
                }
            }
            return;
        }
        if space {
            if let Some(i) = self.cfg_selected {
                if let Some(it) = self.kconfig.get(i).cloned() {
                    let cur = self.config_values.get(&it.symbol).cloned().unwrap_or_default();
                    let next = if it.kind == "bool" {
                        if cur == "y" { "n" } else { "y" }
                    } else if it.kind == "tristate" {
                        match cur.as_str() { "y" => "n", "m" => "y", _ => "m" }
                    } else {
                        return;
                    };
                    self.kconfig_set(i, next);
                }
            }
        }
    }

}

impl eframe::App for OwbmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if crate::app::INTERRUPTED.load(std::sync::atomic::Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.drain_msgs(ctx);
        self.handle_config_keys(ctx);
        self.header(ctx);
        self.sidebar(ctx);
        let view = self.view;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(c_bg())
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show(ctx, |ui| match view {
                View::Overview => self.page_overview(ui),
                View::Targets => self.page_targets(ui),
                View::Config => self.page_config(ui),
                View::Build => self.page_build(ui),
                View::Logs => self.page_logs(ui),
                View::Packages => self.page_packages(ui),
            });
        self.draw_modal(ctx);
        self.status_bar(ctx);

        if self.build_pid.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.self_test {
            self.frames += 1;
            ctx.request_repaint_after(Duration::from_millis(50));
            if self.started.elapsed() > Duration::from_millis(1200) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}


fn nav_icon(ui: &mut egui::Ui, kind: &str, col: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    match kind {
        "◉" => {
            for (dx, dy) in [(-3.0, -3.0), (2.0, -3.0), (-3.0, 2.0), (2.0, 2.0)] {
                p.rect_filled(
                    egui::Rect::from_min_size(c + egui::vec2(dx, dy), egui::vec2(5.0, 5.0)),
                    1.2,
                    col,
                );
            }
        }
        "◎" => {
            p.circle_stroke(c, 5.0, egui::Stroke::new(1.3, col));
            p.circle_filled(c, 1.5, col);
        }
        "●" => {
            for (y, x) in [(-4.0, -2.0), (0.0, 3.0), (4.0, -1.0)] {
                p.line_segment(
                    [c + egui::vec2(-5.0, y), c + egui::vec2(5.0, y)],
                    egui::Stroke::new(1.3, col),
                );
                p.circle_filled(c + egui::vec2(x, y), 1.8, col);
            }
        }
        "⚒" => {
            p.line_segment([c + egui::vec2(-4.0, 4.0), c + egui::vec2(3.0, -3.0)], egui::Stroke::new(1.6, col));
            p.line_segment([c + egui::vec2(1.0, -5.0), c + egui::vec2(5.0, -1.0)], egui::Stroke::new(2.2, col));
        }
        "▤" => {
            for y in [-4.0, 0.0, 4.0] {
                p.line_segment(
                    [c + egui::vec2(-5.0, y), c + egui::vec2(5.0, y)],
                    egui::Stroke::new(1.3, col),
                );
            }
        }
        _ => {
            p.rect_stroke(rect.shrink(2.0), 2.0, egui::Stroke::new(1.2, col), egui::StrokeKind::Inside);
            p.line_segment(
                [c + egui::vec2(-3.0, 0.0), c + egui::vec2(3.0, 0.0)],
                egui::Stroke::new(1.2, col),
            );
        }
    }
}

fn nav_button(ui: &mut egui::Ui, selected: bool, icon: &str, label: &str) -> bool {
    let fill = if selected { c_accent_soft() } else { egui::Color32::TRANSPARENT };
    let stroke = if selected {
        egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(56, 189, 248, 110))
    } else {
        egui::Stroke::NONE
    };
    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                nav_icon(ui, icon, if selected { c_accent() } else { c_muted() });
                ui.add_space(4.0);
                ui.label(egui::RichText::new(label).size(14.0).color(c_text()));
            });
        });
    let rect = resp.response.rect;
    if selected {
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + 7.0),
            egui::vec2(3.0, rect.height() - 14.0),
        );
        ui.painter().rect_filled(bar, 1.5, c_accent());
    }
    ui.interact(rect, ui.id().with(("nav", label)), egui::Sense::click())
        .clicked()
}
fn page_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(title).size(26.0).strong().color(c_text()));
    if !subtitle.is_empty() {
        ui.label(egui::RichText::new(subtitle).size(12.5).color(c_muted()));
    }
    ui.add_space(10.0);
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(12.0).color(c_muted()));
    ui.add_space(2.0);
}

fn state_word(m: &BuildMeta) -> &'static str {
    if m.success {
        "成功"
    } else if m.interrupted {
        "中断"
    } else {
        "失败"
    }
}

fn accent_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .size(12.5)
                .strong()
                .color(egui::Color32::from_rgb(8, 20, 30)),
        )
        .fill(c_accent())
        .corner_radius(7),
    )
    .clicked()
}

fn ghost_button(ui: &mut egui::Ui, text: &str) -> bool {
    ui.add(
        egui::Button::new(egui::RichText::new(text).size(12.5).color(c_muted())).frame(false),
    )
    .clicked()
}

fn code_pill(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .fill(egui::Color32::from_rgb(13, 22, 34))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).monospace().size(10.5).color(c_muted()));
        });
}

fn keycap(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .fill(c_card())
        .stroke(egui::Stroke::new(1.0, c_border()))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).monospace().size(11.0).color(c_text()));
        });
}

fn menu_row(ui: &mut egui::Ui, title: &str, current: Option<&str>) -> bool {
    let resp = egui::Frame::NONE
        .fill(c_card())
        .stroke(egui::Stroke::new(1.0, c_border()))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("▸").size(12.0).color(c_accent()));
                ui.add_space(2.0);
                ui.label(egui::RichText::new(title).size(13.5).strong().color(c_text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("›").size(18.0).color(c_muted()));
                    if let Some(v) = current {
                        if !v.is_empty() {
                            egui::Frame::NONE
                                .fill(c_accent_soft())
                                .corner_radius(10)
                                .inner_margin(egui::Margin::symmetric(8, 2))
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(v).size(12.0).color(c_accent()));
                                });
                        }
                    }
                });
            });
        });
    let rect = resp.response.rect;
    let r = ui.interact(rect, ui.id().with(("menu_row", title)), egui::Sense::click());
    if r.hovered() {
        ui.painter().rect_stroke(rect, 8.0, egui::Stroke::new(1.0, c_accent()), egui::StrokeKind::Inside);
    }
    r.clicked()
}

fn cfg_checkbox(ui: &mut egui::Ui, value: &str, tri: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    let state = if tri {
        value.to_string()
    } else if value == "y" {
        "y".to_string()
    } else {
        "n".to_string()
    };
    let active = state == "y" || state == "m";
    let bg = if state == "m" {
        c_warn()
    } else if state == "y" {
        c_accent()
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 4.0, bg);
    let stroke_col = if active {
        if state == "m" { c_warn() } else { c_accent() }
    } else {
        c_border()
    };
    ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.2, stroke_col), egui::StrokeKind::Inside);
    if state == "y" {
        let ink = egui::Color32::from_rgb(8, 20, 30);
        let p1 = egui::pos2(rect.left() + 4.0, rect.center().y + 0.5);
        let p2 = egui::pos2(rect.left() + 8.0, rect.bottom() - 4.5);
        let p3 = egui::pos2(rect.right() - 3.5, rect.top() + 4.5);
        ui.painter().line_segment([p1, p2], egui::Stroke::new(2.0, ink));
        ui.painter().line_segment([p2, p3], egui::Stroke::new(2.0, ink));
    } else if state == "m" {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "M",
            egui::FontId::proportional(11.0),
            egui::Color32::from_rgb(8, 20, 30),
        );
    }
    response.clicked()
}

fn kconfig_row(
    ui: &mut egui::Ui,
    idx: usize,
    item: &KItem,
    value: &str,
    selected: bool,
    picked: &mut Option<usize>,
    set_value: &mut Option<String>,
) {
    let bool_like = item.kind == "bool" || item.kind == "tristate";
    let fill = if selected { c_accent_soft() } else { egui::Color32::TRANSPARENT };
    egui::Frame::NONE
        .fill(fill)
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                if bool_like {
                    if cfg_checkbox(ui, value, item.kind == "tristate") {
                        let next = if item.kind == "bool" {
                            if value == "y" { "n" } else { "y" }
                        } else {
                            match value {
                                "y" => "n",
                                "m" => "y",
                                _ => "m",
                            }
                        };
                        *set_value = Some(next.to_string());
                        *picked = Some(idx);
                    }
                    ui.add_space(2.0);
                }
                let label = ui.add(
                    egui::Label::new(egui::RichText::new(&item.prompt).size(13.5).color(c_text()))
                        .sense(egui::Sense::click()),
                );
                if label.clicked() {
                    *picked = Some(idx);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    code_pill(ui, &format!("CONFIG_{}", item.symbol));
                    if !bool_like {
                        let shown = if value.is_empty() { "未设置".to_string() } else { value.chars().take(30).collect::<String>() };
                        ui.label(
                            egui::RichText::new(shown)
                                .monospace()
                                .size(12.0)
                                .color(if value.is_empty() { c_muted() } else { c_accent() }),
                        );
                    }
                });
            });
        });
}

fn git_text(dir: &Path, args: &[&str]) -> String {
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

fn pill(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::NONE
        .stroke(egui::Stroke::new(1.0, color))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(12.0).color(color));
        });
}

fn card(ui: &mut egui::Ui, title: &str, value: &str, accent: Option<egui::Color32>) {
    egui::Frame::NONE
        .fill(c_card())
        .stroke(egui::Stroke::new(1.0, c_border()))
        .corner_radius(10)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(64.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(title).size(12.0).color(c_muted()));
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(value)
                        .size(15.0)
                        .color(accent.unwrap_or_else(c_text)),
                );
            });
        });
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Ok(data) = std::fs::read("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf") {
        fonts.font_data.insert(
            "cjk".to_string(),
            egui::FontData::from_owned(data).into(),
        );
        if let Some(f) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            f.push("cjk".to_string());
        }
        if let Some(f) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            f.push("cjk".to_string());
        }
    }
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = c_bg();
    visuals.window_fill = c_panel();
    visuals.extreme_bg_color = egui::Color32::from_rgb(6, 11, 20);
    visuals.faint_bg_color = egui::Color32::from_rgb(17, 27, 46);
    visuals.code_bg_color = egui::Color32::from_rgb(8, 13, 24);
    visuals.selection.bg_fill = egui::Color32::from_rgb(14, 116, 144);
    visuals.hyperlink_color = c_accent();
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(30, 41, 59);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(38, 58, 88);
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(14, 116, 144);
    visuals.widgets.inactive.fg_stroke =
        egui::Stroke::new(1.0, egui::Color32::from_rgb(203, 213, 225));
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, c_border());
    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 7.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
    });
}

fn leading_ws(s: &str) -> usize {
    let mut col = 0;
    for c in s.chars() {
        match c {
            ' ' => col += 1,
            '\t' => col += 8 - (col % 8),
            _ => break,
        }
    }
    col
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('\u{22}') && t.ends_with('\u{22}') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn first_quoted(s: &str) -> String {
    if let Some(i) = s.find('\u{22}') {
        if let Some(j) = s[i + 1..].find('\u{22}') {
            return s[i + 1..i + 1 + j].to_string();
        }
    }
    String::new()
}

fn prompt_condition(text: &str) -> String {
    if let Some(i) = text.find('\u{22}') {
        if let Some(j) = text[i + 1..].find('\u{22}') {
            let tail = text[i + 1 + j + 1..].trim();
            if let Some(rest) = tail.strip_prefix("if ") {
                return rest.trim().to_string();
            }
        }
    }
    String::new()
}

fn parse_type_line(line: &str) -> Option<(String, String, String)> {
    for kind in ["bool", "tristate", "string", "int", "hex"] {
        if line == kind || line.starts_with(&format!("{} ", kind)) || line.starts_with(&format!("{}\t", kind)) {
            let rest = line[kind.len()..].trim();
            return Some((kind.to_string(), first_quoted(rest), prompt_condition(rest)));
        }
    }
    None
}

fn is_block_keyword(t: &str) -> bool {
    t.starts_with("config ")
        || t.starts_with("menuconfig ")
        || t.starts_with("menu ")
        || t == "menu"
        || t == "endmenu"
        || t.starts_with("source ")
        || t.starts_with("rsource ")
        || t.starts_with("osource ")
        || t == "choice"
        || t.starts_with("choice ")
        || t == "endchoice"
        || t == "endif"
        || t.starts_with("if ")
        || t.starts_with("comment ")
}

fn wildcard_match(pat: &str, name: &str) -> bool {
    if pat == "*" {
        return true;
    }
    if let Some((a, b)) = pat.split_once('*') {
        name.starts_with(a) && name.ends_with(b)
    } else {
        pat == name
    }
}

fn glob_expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut cur = vec![root.to_path_buf()];
    for seg in pattern.split('/') {
        let mut next = Vec::new();
        for base in cur {
            if seg.contains('*') {
                if let Ok(rd) = fs::read_dir(&base) {
                    for e in rd.flatten() {
                        let name = e.file_name().to_string_lossy().to_string();
                        if wildcard_match(seg, &name) {
                            next.push(e.path());
                        }
                    }
                }
            } else if !seg.is_empty() {
                next.push(base.join(seg));
            }
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur.into_iter().filter(|p| p.is_file()).collect()
}

struct KParse {
    items: Vec<KItem>,
    menus: Vec<KMenuInfo>,
    stack: Vec<String>,
    owner_stack: Vec<usize>,
    cond_stack: Vec<String>,
    seq: usize,
    seen: std::collections::HashSet<PathBuf>,
}

impl KParse {
    fn next_order(&mut self) -> usize {
        self.seq += 1;
        self.seq
    }
}

fn parse_kconfig_tree(src_root: &Path) -> Result<(Vec<KItem>, Vec<KMenuInfo>)> {
    let root_in = src_root.join("Config.in");
    if !root_in.is_file() {
        anyhow::bail!("{} 不存在", root_in.display());
    }
    let mut st = KParse {
        items: Vec::new(),
        menus: Vec::new(),
        stack: Vec::new(),
        owner_stack: Vec::new(),
        cond_stack: Vec::new(),
        seq: 0,
        seen: std::collections::HashSet::new(),
    };
    parse_kcfg_file(src_root, &root_in, &mut st);
    let mut seen_symbols = std::collections::HashSet::new();
    st.items.retain(|it| seen_symbols.insert(it.symbol.clone()));
    Ok((st.items, st.menus))
}

fn parse_kcfg_file(src_root: &Path, file: &Path, st: &mut KParse) {
    if !st.seen.insert(file.to_path_buf()) {
        return;
    }
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(_) => return,
    };
    let text = text.replace('\\', " ");
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            i += 1;
            continue;
        }
        if t == "endmenu" || t == "endchoice" {
            st.stack.pop();
            st.owner_stack.pop();
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("menu ") {
            let title = unquote(rest);
            if !title.is_empty() {
                st.stack.push(title.clone());
                let order = st.next_order();
                let cond = st.cond_stack.join(" && ");
                st.menus.push(KMenuInfo {
                    path: st.stack.clone(),
                    title,
                    order,
                    is_choice: false,
                    cond,
                });
                st.owner_stack.push(st.menus.len() - 1);
            }
            i += 1;
            continue;
        }
        if t == "menu" {
            i += 1;
            continue;
        }
        if t == "choice" || t.starts_with("choice ") {
            let mut prompt = String::new();
            let mut choice_prompt_cond = String::new();
            let mut j = i + 1;
            while j < lines.len() {
                let lt = lines[j].trim();
                if lt == "endchoice" || lt.starts_with("config ") || lt.starts_with("menuconfig ") {
                    break;
                }
                if lt.starts_with("prompt ") {
                    prompt = first_quoted(lt);
                    choice_prompt_cond = prompt_condition(lt);
                    break;
                }
                j += 1;
            }
            let title = if prompt.is_empty() { "Choice".to_string() } else { prompt };
            st.stack.push(title.clone());
            let order = st.next_order();
            let mut conds = st.cond_stack.clone();
            if !choice_prompt_cond.is_empty() {
                conds.push(format!("({})", choice_prompt_cond));
            }
            let cond = conds.join(" && ");
            st.menus.push(KMenuInfo {
                path: st.stack.clone(),
                title,
                order,
                is_choice: true,
                cond,
            });
            st.owner_stack.push(st.menus.len() - 1);
            i += 1;
            continue;
        }
        if t.starts_with("source ") || t.starts_with("rsource ") || t.starts_with("osource ") {
            let rest = t.split_whitespace().skip(1).collect::<Vec<_>>().join(" ");
            let pat = first_quoted(&rest);
            if !pat.is_empty() {
                for f in glob_expand(src_root, &pat) {
                    parse_kcfg_file(src_root, &f, st);
                }
            }
            i += 1;
            continue;
        }
        if t == "endif" {
            st.cond_stack.pop();
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("if ") {
            st.cond_stack.push(rest.trim().to_string());
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("depends on ") {
            if let Some(&mi) = st.owner_stack.last() {
                if !st.menus[mi].cond.is_empty() {
                    st.menus[mi].cond.push_str(" && ");
                }
                st.menus[mi].cond.push_str(rest.trim());
            }
            i += 1;
            continue;
        }
        if t.starts_with("comment ") || t.starts_with("prompt ") {
            i += 1;
            continue;
        }
        if let Some(sym) = t
            .strip_prefix("config ")
            .or_else(|| t.strip_prefix("menuconfig "))
        {
            let block_indent = leading_ws(raw);
            let mut item = KItem {
                symbol: sym.trim().to_string(),
                prompt: String::new(),
                kind: String::new(),
                default: String::new(),
                depends: String::new(),
                help: String::new(),
                path: st.stack.clone(),
                order: st.next_order(),
                cond: String::new(),
            };
            let mut prompt_cond = String::new();
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                let lt = l.trim();
                if lt.is_empty() {
                    i += 1;
                    continue;
                }
                if is_block_keyword(lt) {
                    break;
                }
                if lt == "help" || lt == "---help---" {
                    i += 1;
                    while i < lines.len() {
                        let hl = lines[i];
                        if hl.trim().is_empty() {
                            item.help.push('\n');
                            i += 1;
                            continue;
                        }
                        if leading_ws(hl) <= block_indent {
                            break;
                        }
                        item.help.push_str(hl.trim());
                        item.help.push('\n');
                        i += 1;
                    }
                    continue;
                }
                if let Some((kind, prompt, cond)) = parse_type_line(lt) {
                    if item.kind.is_empty() {
                        item.kind = kind;
                    }
                    if item.prompt.is_empty() && !prompt.is_empty() {
                        item.prompt = prompt;
                    }
                    if prompt_cond.is_empty() && !cond.is_empty() {
                        prompt_cond = cond;
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("prompt ") {
                    let p = first_quoted(rest);
                    if item.prompt.is_empty() && !p.is_empty() {
                        item.prompt = p;
                    }
                    if prompt_cond.is_empty() {
                        let c = prompt_condition(rest);
                        if !c.is_empty() {
                            prompt_cond = c;
                        }
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("depends on ") {
                    if !item.depends.is_empty() {
                        item.depends.push_str(" && ");
                    }
                    item.depends.push_str(rest.trim());
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("default ") {
                    if !item.default.is_empty() {
                        item.default.push_str(" | ");
                    }
                    item.default.push_str(rest.trim());
                    i += 1;
                    continue;
                }
                i += 1;
            }
            if !item.prompt.is_empty() && !item.kind.is_empty() {
                let mut conds: Vec<String> = st.cond_stack.clone();
                if !item.depends.is_empty() {
                    conds.push(format!("({})", item.depends));
                }
                if !prompt_cond.is_empty() {
                    conds.push(format!("({})", prompt_cond));
                }
                item.cond = conds.join(" && ");
                st.items.push(item);
            }
            continue;
        }
        i += 1;
    }
}

fn cond_truthy(s: &str) -> bool {
    s == "y" || s == "m" || (!s.is_empty() && s != "n" && s != "0")
}

fn cond_tokenize(s: &str) -> Vec<String> {
    let cs: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '&' && i + 1 < cs.len() && cs[i + 1] == '&' {
            out.push("&&".to_string());
            i += 2;
            continue;
        }
        if c == '|' && i + 1 < cs.len() && cs[i + 1] == '|' {
            out.push("||".to_string());
            i += 2;
            continue;
        }
        if c == '!' && i + 1 < cs.len() && cs[i + 1] == '=' {
            out.push("!=".to_string());
            i += 2;
            continue;
        }
        if c == '!' {
            out.push("!".to_string());
            i += 1;
            continue;
        }
        if (c == '<' || c == '>') && i + 1 < cs.len() && cs[i + 1] == '=' {
            out.push(format!("{}=", c));
            i += 2;
            continue;
        }
        if c == '<' || c == '>' || c == '=' || c == '(' || c == ')' {
            out.push(c.to_string());
            i += 1;
            continue;
        }
        if c == '\u{22}' {
            let mut j = i + 1;
            while j < cs.len() && cs[j] != '\u{22}' {
                j += 1;
            }
            let end = if j < cs.len() { j + 1 } else { j };
            out.push(cs[i..end].iter().collect());
            i = end;
            continue;
        }
        let mut j = i;
        while j < cs.len()
            && (cs[j].is_alphanumeric()
                || cs[j] == '_'
                || cs[j] == '-'
                || cs[j] == '.'
                || cs[j] == '+')
        {
            j += 1;
        }
        if j == i {
            i += 1;
        } else {
            out.push(cs[i..j].iter().collect());
            i = j;
        }
    }
    out
}

fn cond_value(tok: &str, vals: &HashMap<String, String>) -> String {
    if tok.len() >= 2 && tok.starts_with('\u{22}') && tok.ends_with('\u{22}') {
        return tok[1..tok.len() - 1].to_string();
    }
    match tok {
        "y" | "m" | "n" => tok.to_string(),
        _ => vals.get(tok).cloned().unwrap_or_else(|| "n".to_string()),
    }
}

fn cond_cmp(a: &str, op: &str, b: &str) -> bool {
    if op == "=" {
        return a == b;
    }
    if op == "!=" {
        return a != b;
    }
    let (Ok(x), Ok(y)) = (a.parse::<i64>(), b.parse::<i64>()) else {
        return true;
    };
    match op {
        "<" => x < y,
        ">" => x > y,
        "<=" => x <= y,
        ">=" => x >= y,
        _ => true,
    }
}

struct CondEval<'a> {
    toks: Vec<String>,
    pos: usize,
    vals: &'a HashMap<String, String>,
}

impl<'a> CondEval<'a> {
    fn peek(&self) -> Option<&str> {
        self.toks.get(self.pos).map(|s| s.as_str())
    }

    fn parse_or(&mut self) -> Option<bool> {
        let mut v = self.parse_and()?;
        while self.peek() == Some("||") {
            self.pos += 1;
            let r = self.parse_and()?;
            v = v || r;
        }
        Some(v)
    }

    fn parse_and(&mut self) -> Option<bool> {
        let mut v = self.parse_unary()?;
        while self.peek() == Some("&&") {
            self.pos += 1;
            let r = self.parse_unary()?;
            v = v && r;
        }
        Some(v)
    }

    fn parse_unary(&mut self) -> Option<bool> {
        if self.peek() == Some("!") {
            self.pos += 1;
            return Some(!self.parse_unary()?);
        }
        if self.peek() == Some("(") {
            self.pos += 1;
            let v = self.parse_or()?;
            if self.peek() != Some(")") {
                return None;
            }
            self.pos += 1;
            return Some(v);
        }
        let tok = self.toks.get(self.pos)?.clone();
        self.pos += 1;
        if let Some(op) = self.peek() {
            if matches!(op, "=" | "!=" | "<" | ">" | "<=" | ">=") {
                let op = op.to_string();
                self.pos += 1;
                let rhs = self.toks.get(self.pos)?.clone();
                self.pos += 1;
                let a = cond_value(&tok, self.vals);
                let b = cond_value(&rhs, self.vals);
                return Some(cond_cmp(&a, &op, &b));
            }
        }
        let v = cond_value(&tok, self.vals);
        Some(cond_truthy(&v))
    }
}

fn eval_cond(expr: &str, vals: &HashMap<String, String>) -> bool {
    let toks = cond_tokenize(expr);
    if toks.is_empty() {
        return true;
    }
    let mut p = CondEval { toks, pos: 0, vals };
    p.parse_or().unwrap_or(true)
}

fn cond_ok(expr: &str, vals: &HashMap<String, String>) -> bool {
    let e = expr.trim();
    e.is_empty() || eval_cond(e, vals)
}

fn kconfig_item_visible(it: &KItem, menus: &[KMenuInfo], vals: &HashMap<String, String>) -> bool {
    if !cond_ok(&it.cond, vals) {
        return false;
    }
    for m in menus {
        if m.path.len() <= it.path.len()
            && it.path.starts_with(&m.path)
            && !cond_ok(&m.cond, vals)
        {
            return false;
        }
    }
    true
}

fn config_key_of(line: &str) -> Option<String> {
    let s = line.trim();
    if let Some(rest) = s.strip_prefix("# ") {
        if let Some(k) = rest.strip_suffix(" is not set") {
            let k = k.trim();
            if k.starts_with("CONFIG_") {
                return Some(k.to_string());
            }
        }
        return None;
    }
    if s.starts_with("CONFIG_") {
        if let Some(eq) = s.find('=') {
            return Some(s[..eq].to_string());
        }
    }
    None
}

fn parse_config_entries(text: &str) -> Vec<ConfigEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let s = line.trim();
        if s.starts_with("# ") {
            if let Some(k) = s
                .strip_prefix("# ")
                .and_then(|r| r.strip_suffix(" is not set"))
                .map(|k| k.trim())
                .filter(|k| k.starts_with("CONFIG_"))
            {
                out.push(ConfigEntry {
                    key: k.to_string(),
                    value: "n".to_string(),
                });
            }
            continue;
        }
        if s.starts_with("CONFIG_") {
            if let Some(eq) = s.find('=') {
                out.push(ConfigEntry {
                    key: s[..eq].to_string(),
                    value: s[eq + 1..].to_string(),
                });
            }
        }
    }
    out
}

fn set_config_value(text: &str, key: &str, value: &str) -> Result<String> {
    if !key.starts_with("CONFIG_") || key.contains('=') || key.contains('\n') {
        anyhow::bail!("无效的配置 key: {}", key);
    }
    let replacement = if value == "n" {
        format!("# {} is not set", key)
    } else {
        format!("{}={}", key, value)
    };
    let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let mut found = false;
    for line in lines.iter_mut() {
        if config_key_of(line).as_deref() == Some(key) {
            *line = replacement.clone();
            found = true;
            break;
        }
    }
    if !found && value != "n" {
        lines.push(replacement);
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

fn split_args(s: &str) -> Vec<String> {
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
                if ch == '\u{22}' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_config_entries() {
        let text = "# CONFIG_FOO is not set\nCONFIG_BAR=y\nCONFIG_BAZ=\"hello\"\n# note\n";
        let e = parse_config_entries(text);
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].key, "CONFIG_FOO");
        assert_eq!(e[0].value, "n");
        assert_eq!(e[1].key, "CONFIG_BAR");
        assert_eq!(e[1].value, "y");
        assert_eq!(e[2].value, "\"hello\"");
    }

    #[test]
    fn test_set_config_value() {
        let text = "# CONFIG_FOO is not set\nCONFIG_BAR=y\n";
        let a = set_config_value(text, "CONFIG_FOO", "y").unwrap();
        assert!(a.contains("CONFIG_FOO=y"));
        assert!(!a.contains("# CONFIG_FOO is not set"));
        let b = set_config_value(&a, "CONFIG_BAR", "n").unwrap();
        assert!(b.contains("# CONFIG_BAR is not set"));
        let c = set_config_value(&b, "CONFIG_NEW", "m").unwrap();
        assert!(c.ends_with("CONFIG_NEW=m\n"));
    }

    #[test]
    fn test_split_args() {
        let a = split_args("-j16 V=s \"foo bar\" 'a b'");
        assert_eq!(
            a,
            vec!["-j16".to_string(), "V=s".to_string(), "foo bar".to_string(), "a b".to_string()]
        );
        assert!(split_args("   ").is_empty());
    }
}

#[cfg(test)]
mod kconfig_tests {
    use super::*;

    #[test]
    fn test_parse_kconfig_tree_basic() {
        let dir = std::env::temp_dir().join(format!("owbm-kc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(
            dir.join("Config.in"),
            "mainmenu \"t\"\nmenu \"Menu A\"\n\tconfig FOO\n\t\tbool \"Foo prompt\"\n\t\tdefault y\n\t\thelp\n\t\t  Help line.\n\tconfig BAR\n\t\ttristate \"Bar prompt\"\n\t\tdepends on FOO\nendmenu\nsource \"sub/K.in\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("sub/K.in"),
            "config BAZ\n\tstring \"Baz\"\n\tdefault \"x\"\n",
        )
        .unwrap();
        let (items, menus) = parse_kconfig_tree(&dir).unwrap();
        assert!(menus.iter().any(|m| m.title == "Menu A"));
        assert!(items
            .iter()
            .any(|i| i.symbol == "FOO" && i.kind == "bool" && i.prompt == "Foo prompt"));
        assert!(items
            .iter()
            .any(|i| i.symbol == "BAR" && i.kind == "tristate" && i.depends == "FOO"));
        let foo = items.iter().find(|i| i.symbol == "FOO").unwrap();
        assert_eq!(foo.path, vec!["Menu A".to_string()]);
        assert!(foo.help.contains("Help line."));
        assert!(items.iter().any(|i| i.symbol == "BAZ" && i.kind == "string"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_real_kconfig_if_present() {
        let p = std::path::Path::new("/home/ikun/openwrt/srcs/immortal");
        if p.join("Config.in").is_file() {
            let (items, menus) = parse_kconfig_tree(p).unwrap();
            println!("menus: {}", menus.len());
            let mut syms = std::collections::HashSet::new();
            for it in &items {
                syms.insert(it.symbol.clone());
            }
            println!("kconfig items: {}, unique: {}", items.len(), syms.len());

            for it in items.iter() {
                if it.prompt.contains("BPF toolchain") || it.prompt.contains("Binutils Version") || it.prompt.contains("gdb with python") || it.prompt.contains("Rust toolchain") || it.prompt.contains("C Library implementation") {
                    println!("EXTRA {} cond={:?} path={:?} prompt={:?}", it.symbol, it.cond, it.path, it.prompt);
                }
            }
            for sym in ["DEVEL", "TARGET_OPTIONS", "TOOLCHAINOPTS", "TARGET_ROOTFS_INITRAMFS"] {
                if let Some(it) = items.iter().find(|i| i.symbol == sym) {
                    println!("SYM {} cond={:?} path={:?} prompt={:?}", sym, it.cond, it.path, it.prompt);
                }
            }
            assert!(items.len() > 1000, "items={}", items.len());
            assert!(items.iter().any(|i| i.symbol.starts_with("PACKAGE_")));
        }
    }
}
