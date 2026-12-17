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

fn c_bg() -> egui::Color32 { egui::Color32::from_rgb(8, 11, 20) }
fn c_header() -> egui::Color32 { egui::Color32::from_rgb(13, 17, 28) }
fn c_sidebar() -> egui::Color32 { egui::Color32::from_rgb(12, 16, 26) }
fn c_panel() -> egui::Color32 { egui::Color32::from_rgb(17, 22, 35) }
fn c_card() -> egui::Color32 { egui::Color32::from_rgb(21, 27, 42) }
fn c_border() -> egui::Color32 { egui::Color32::from_rgb(44, 55, 78) }
fn c_text() -> egui::Color32 { egui::Color32::from_rgb(235, 240, 248) }
fn c_muted() -> egui::Color32 { egui::Color32::from_rgb(148, 163, 184) }
fn c_accent() -> egui::Color32 { egui::Color32::from_rgb(124, 156, 255) }
fn c_ok() -> egui::Color32 { egui::Color32::from_rgb(74, 222, 128) }
fn c_bad() -> egui::Color32 { egui::Color32::from_rgb(248, 113, 113) }
fn c_warn() -> egui::Color32 { egui::Color32::from_rgb(251, 191, 36) }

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
    kconfig: Vec<KItem>,
    kconfig_loaded: bool,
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
            kconfig: Vec::new(),
            kconfig_loaded: false,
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
        if !self.kconfig_loaded {
            self.load_kconfig();
        }
    }

    fn load_kconfig(&mut self) {
        let src = self.fields.get("src_dir").cloned().unwrap_or_default();
        if src.is_empty() {
            return;
        }
        match parse_kconfig_tree(Path::new(&src)) {
            Ok(items) => {
                self.kconfig = items;
                self.kconfig_loaded = true;
                self.kconfig_error = None;
                if self.cfg_menu_path.is_empty() {
                    if let Some(p) = self.kconfig.iter().find(|i| !i.path.is_empty()).map(|i| i.path.clone()) {
                        self.cfg_menu_path = p;
                    }
                }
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
            .exact_width(190.0)
            .frame(
                egui::Frame::NONE
                    .fill(c_sidebar())
                    .inner_margin(egui::Margin::symmetric(12, 14)),
            )
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("工作台").size(11.0).color(c_muted()));
                ui.add_space(8.0);
                let items = [
                    (View::Overview, "概览"),
                    (View::Targets, "Target"),
                    (View::Config, "配置"),
                    (View::Build, "构建"),
                    (View::Logs, "日志"),
                    (View::Packages, "软件包"),
                ];
                for (v, label) in items {
                    let selected = self.view == v;
                    let color = if selected {
                        egui::Color32::from_rgb(10, 14, 24)
                    } else {
                        c_text()
                    };
                    if ui
                        .add_sized(
                            [166.0, 34.0],
                            egui::Button::selectable(
                                selected,
                                egui::RichText::new(label).size(14.5).color(color),
                            ),
                        )
                        .clicked()
                    {
                        self.view = v;
                    }
                    ui.add_space(3.0);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .size(11.0)
                            .color(c_muted()),
                    );
                    ui.label(egui::RichText::new("owbm 管理台").size(12.0).color(c_muted()));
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

    fn page_config(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "配置 .config", "menuconfig 风格 · Kconfig 菜单树");
        let dirty = self.fields.get("dirty").map(|v| v == "true").unwrap_or(true);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.config_filter)
                    .hint_text("搜索配置项（prompt / 符号）")
                    .desired_width(380.0),
            );
            if ui.button("保存到存档").clicked() {
                self.save_archive();
            }
            if ui.button("刷新").clicked() {
                self.reload_config();
            }
            if ui.button("重新解析 Kconfig").clicked() {
                self.kconfig_loaded = false;
                self.load_kconfig();
            }
            if dirty {
                pill(ui, "未保存 (dirty)", c_bad());
            } else {
                pill(ui, "与存档一致", c_ok());
            }
        });
        if let Some(err) = self.kconfig_error.clone() {
            ui.colored_label(c_bad(), err);
        }
        ui.label(
            egui::RichText::new(format!(
                "Kconfig 项 {} 条 / 原始 .config 项 {} 条",
                self.kconfig.len(),
                self.config_entries.len()
            ))
            .color(c_muted())
            .size(12.0),
        );
        ui.add_space(6.0);

        let q = self.config_filter.trim().to_lowercase();
        let mut new_selected: Option<usize> = None;
        let mut set_action: Option<(usize, String)> = None;
        let mut open_child: Option<String> = None;
        let mut new_root: Option<String> = None;
        let mut new_len: Option<usize> = None;

        if !q.is_empty() {
            let total_hits = self
                .kconfig
                .iter()
                .filter(|it| {
                    it.prompt.to_lowercase().contains(&q) || it.symbol.to_lowercase().contains(&q)
                })
                .count();
            let hits: Vec<usize> = self
                .kconfig
                .iter()
                .enumerate()
                .filter(|(_, it)| {
                    it.prompt.to_lowercase().contains(&q) || it.symbol.to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .take(400)
                .collect();
            ui.label(
                egui::RichText::new(format!("搜索结果: {} 条（显示 {} 条）", total_hits, hits.len()))
                    .color(c_muted()),
            );
            let rows: Vec<(usize, KItem, String)> = hits
                .iter()
                .map(|&i| {
                    let it = self.kconfig[i].clone();
                    let v = self.config_values.get(&it.symbol).cloned().unwrap_or_default();
                    (i, it, v)
                })
                .collect();
            egui::ScrollArea::vertical()
                .max_height(360.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (i, it, v) in &rows {
                        let selected = self.cfg_selected == Some(*i);
                        let mut picked: Option<usize> = None;
                        let mut setv: Option<String> = None;
                        kconfig_row(ui, *i, it, v, selected, &mut picked, &mut setv);
                        if picked.is_some() {
                            new_selected = Some(*i);
                        }
                        if let Some(s) = setv {
                            set_action = Some((*i, s));
                        }
                        ui.label(
                            egui::RichText::new(it.path.join(" / "))
                                .size(11.0)
                                .color(c_muted()),
                        );
                    }
                });
        } else {
            let mut top_menus: BTreeMap<String, usize> = BTreeMap::new();
            for it in &self.kconfig {
                if let Some(first) = it.path.first() {
                    *top_menus.entry(first.clone()).or_insert(0) += 1;
                }
            }
            let body_h = (ui.available_height() - 4.0).max(300.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(240.0, body_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::Frame::NONE
                            .fill(c_sidebar())
                            .stroke(egui::Stroke::new(1.0, c_border()))
                            .corner_radius(10)
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_min_height(body_h - 16.0);
                                ui.label(
                                    egui::RichText::new("配置分类").size(11.0).color(c_muted()),
                                );
                                ui.add_space(2.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("cfg-menu-list")
                                    .show(ui, |ui| {
                                        for (name, n) in &top_menus {
                                            let selected = self
                                                .cfg_menu_path
                                                .first()
                                                .map(|s| s == name)
                                                .unwrap_or(false);
                                            if ui
                                                .add_sized(
                                                    [222.0, 28.0],
                                                    egui::Button::selectable(
                                                        selected,
                                                        egui::RichText::new(format!(
                                                            "{}  ({})",
                                                            name, n
                                                        ))
                                                        .size(13.0),
                                                    ),
                                                )
                                                .clicked()
                                            {
                                                new_root = Some(name.clone());
                                            }
                                        }
                                    });
                            });
                    },
                );
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    let path = self.cfg_menu_path.clone();
                    ui.horizontal(|ui| {
                        if !path.is_empty() && ui.button("上一级").clicked() {
                            new_len = Some(path.len() - 1);
                        }
                        if ui.button("根目录").clicked() {
                            new_len = Some(0);
                        }
                        for (i, seg) in path.iter().enumerate() {
                            ui.label(egui::RichText::new("›").color(c_muted()));
                            if ui.button(seg).clicked() {
                                new_len = Some(i + 1);
                            }
                        }
                    });
                    if let Some(n) = new_len {
                        self.cfg_menu_path.truncate(n);
                    }
                    let len = self.cfg_menu_path.len();
                    let mut children: BTreeMap<String, usize> = BTreeMap::new();
                    for it in &self.kconfig {
                        if it.path.len() > len && it.path[..len] == self.cfg_menu_path[..] {
                            *children.entry(it.path[len].clone()).or_insert(0) += 1;
                        }
                    }
                    if !children.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new("子菜单:").color(c_muted()));
                            for (name, n) in &children {
                                if ui.button(format!("{} ({})", name, n)).clicked() {
                                    open_child = Some(name.clone());
                                }
                            }
                        });
                    }
                    let here: Vec<usize> = self
                        .kconfig
                        .iter()
                        .enumerate()
                        .filter(|(_, it)| it.path == self.cfg_menu_path)
                        .map(|(i, _)| i)
                        .collect();
                    if here.is_empty() && children.is_empty() {
                        ui.label(egui::RichText::new("这个菜单下没有可配置项").color(c_muted()));
                    }
                    let rows: Vec<(usize, KItem, String)> = here
                        .iter()
                        .map(|&i| {
                            let it = self.kconfig[i].clone();
                            let v = self.config_values.get(&it.symbol).cloned().unwrap_or_default();
                            (i, it, v)
                        })
                        .collect();
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, it, v) in &rows {
                                let selected = self.cfg_selected == Some(*i);
                                let mut picked: Option<usize> = None;
                                let mut setv: Option<String> = None;
                                kconfig_row(ui, *i, it, v, selected, &mut picked, &mut setv);
                                if picked.is_some() {
                                    new_selected = Some(*i);
                                }
                                if let Some(s) = setv {
                                    set_action = Some((*i, s));
                                }
                            }
                        });
                });
            });
        }

        if let Some(name) = new_root {
            self.cfg_menu_path = vec![name];
            self.cfg_selected = None;
        }
        if let Some(name) = open_child {
            self.cfg_menu_path.push(name);
        }
        if let Some(i) = new_selected {
            self.cfg_selected = Some(i);
            if self.cfg_edit_for != Some(i) {
                self.cfg_edit_for = Some(i);
                self.cfg_edit_value = self
                    .config_values
                    .get(&self.kconfig[i].symbol)
                    .cloned()
                    .unwrap_or_default();
            }
        }
        if let Some((i, v)) = set_action {
            self.kconfig_set(i, &v);
        }

        if let Some(i) = self.cfg_selected {
            if i < self.kconfig.len() {
                let item = self.kconfig[i].clone();
                let value = self.config_values.get(&item.symbol).cloned().unwrap_or_default();
                ui.separator();
                ui.label(egui::RichText::new(&item.prompt).size(17.0).strong().color(c_text()));
                ui.label(
                    egui::RichText::new(format!(
                        "CONFIG_{} · {} · 当前值: {}",
                        item.symbol, item.kind, value
                    ))
                    .monospace()
                    .size(12.5)
                    .color(c_muted()),
                );
                if !item.depends.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("depends on: {}", item.depends))
                            .size(12.0)
                            .color(c_warn()),
                    );
                }
                if !item.default.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("default: {}", item.default))
                            .size(12.0)
                            .color(c_muted()),
                    );
                }
                ui.label(
                    egui::RichText::new(format!("菜单: {}", item.path.join(" / ")))
                        .size(12.0)
                        .color(c_muted()),
                );
                if !item.help.is_empty() {
                    egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(item.help.trim())
                                .size(12.5)
                                .color(c_text()),
                        );
                    });
                }
                if item.kind != "bool" && item.kind != "tristate" {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg_edit_value)
                                .desired_width(420.0),
                        );
                        if ui.button("应用").clicked() {
                            let v = self.cfg_edit_value.clone();
                            self.kconfig_set(i, &v);
                        }
                    });
                }
                if ui.button("在菜单中定位").clicked() {
                    self.config_filter.clear();
                    self.cfg_menu_path = item.path.clone();
                    self.cfg_selected = Some(i);
                }
            }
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
}

impl eframe::App for OwbmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if crate::app::INTERRUPTED.load(std::sync::atomic::Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.drain_msgs(ctx);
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

fn kconfig_row(
    ui: &mut egui::Ui,
    idx: usize,
    item: &KItem,
    value: &str,
    selected: bool,
    picked: &mut Option<usize>,
    set_value: &mut Option<String>,
) {
    ui.horizontal(|ui| {
        match item.kind.as_str() {
            "bool" => {
                let mut checked = value == "y";
                let resp = ui.checkbox(
                    &mut checked,
                    egui::RichText::new(&item.prompt).size(14.0),
                );
                if resp.changed() {
                    *set_value = Some(if checked { "y".to_string() } else { "n".to_string() });
                }
                if resp.clicked() {
                    *picked = Some(idx);
                }
            }
            "tristate" => {
                let cur = if value == "y" || value == "m" { value } else { "n" };
                let next = match cur {
                    "y" => "n",
                    "m" => "y",
                    _ => "m",
                };
                if ui.small_button(cur).clicked() {
                    *set_value = Some(next.to_string());
                    *picked = Some(idx);
                }
                if ui
                    .selectable_label(selected, egui::RichText::new(&item.prompt).size(14.0))
                    .clicked()
                {
                    *picked = Some(idx);
                }
            }
            _ => {
                if ui
                    .selectable_label(
                        selected,
                        egui::RichText::new(format!("{}  =  {}", item.prompt, value)).size(14.0),
                    )
                    .clicked()
                {
                    *picked = Some(idx);
                }
            }
        }
        ui.label(
            egui::RichText::new(format!("[{}]", item.symbol))
                .monospace()
                .size(11.0)
                .color(c_muted()),
        );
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
    s.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn first_quoted(s: &str) -> String {
    if let Some(i) = s.find('"') {
        if let Some(j) = s[i + 1..].find('"') {
            return s[i + 1..i + 1 + j].to_string();
        }
    }
    String::new()
}

fn parse_type_line(line: &str) -> Option<(String, String)> {
    for kind in ["bool", "tristate", "string", "int", "hex"] {
        if line == kind || line.starts_with(&format!("{} ", kind)) || line.starts_with(&format!("{}\t", kind)) {
            let rest = line[kind.len()..].trim();
            return Some((kind.to_string(), first_quoted(rest)));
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

fn parse_kconfig_tree(src_root: &Path) -> Result<Vec<KItem>> {
    let root_in = src_root.join("Config.in");
    if !root_in.is_file() {
        anyhow::bail!("{} 不存在", root_in.display());
    }
    let mut todo = vec![root_in];
    let mut seen = std::collections::HashSet::new();
    let mut items: Vec<KItem> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    while let Some(file) = todo.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        let text = match fs::read_to_string(&file) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let raw = lines[i];
            let t = raw.trim();
            if t.is_empty() || t.starts_with('#') {
                i += 1;
                continue;
            }
            if t == "endmenu" {
                stack.pop();
                i += 1;
                continue;
            }
            if let Some(rest) = t.strip_prefix("menu ") {
                let title = unquote(rest);
                if !title.is_empty() {
                    stack.push(title);
                }
                i += 1;
                continue;
            }
            if t == "menu" {
                i += 1;
                continue;
            }
            if t.starts_with("source ") || t.starts_with("rsource ") || t.starts_with("osource ") {
                let rest = t.split_whitespace().skip(1).collect::<Vec<_>>().join(" ");
                let pat = first_quoted(&rest);
                if !pat.is_empty() {
                    for f in glob_expand(src_root, &pat) {
                        todo.push(f);
                    }
                }
                i += 1;
                continue;
            }
            if t == "choice"
                || t.starts_with("choice ")
                || t == "endchoice"
                || t == "endif"
                || t.starts_with("if ")
                || t.starts_with("comment ")
            {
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
                    path: stack.clone(),
                };
                i += 1;
                while i < lines.len() {
                    let l = lines[i];
                    let lt = l.trim();
                    if lt.is_empty() {
                        i += 1;
                        continue;
                    }
                    let ind = leading_ws(l);
                    if ind <= block_indent && is_block_keyword(lt) {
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
                    if let Some((kind, prompt)) = parse_type_line(lt) {
                        if item.kind.is_empty() {
                            item.kind = kind;
                        }
                        if item.prompt.is_empty() && !prompt.is_empty() {
                            item.prompt = prompt;
                        }
                        i += 1;
                        continue;
                    }
                    if let Some(rest) = lt.strip_prefix("prompt ") {
                        let p = first_quoted(rest);
                        if item.prompt.is_empty() && !p.is_empty() {
                            item.prompt = p;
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
                    items.push(item);
                }
                continue;
            }
            i += 1;
        }
    }
    let mut seen_symbols = std::collections::HashSet::new();
    items.retain(|it| seen_symbols.insert(it.symbol.clone()));
    Ok(items)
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
                if ch == '"' || ch == '\'' {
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
        let items = parse_kconfig_tree(&dir).unwrap();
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
            let items = parse_kconfig_tree(p).unwrap();
            let mut syms = std::collections::HashSet::new();
            for it in &items {
                syms.insert(it.symbol.clone());
            }
            println!("kconfig items: {}, unique: {}", items.len(), syms.len());
            assert!(items.len() > 1000, "items={}", items.len());
            assert!(items.iter().any(|i| i.symbol.starts_with("PACKAGE_")));
        }
    }
}
