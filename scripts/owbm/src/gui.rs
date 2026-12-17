use anyhow::{Context, Result};
use eframe::egui;
use std::collections::BTreeMap;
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

fn c_bg() -> egui::Color32 { egui::Color32::from_rgb(9, 14, 26) }
fn c_header() -> egui::Color32 { egui::Color32::from_rgb(13, 22, 40) }
fn c_panel() -> egui::Color32 { egui::Color32::from_rgb(15, 25, 45) }
fn c_card() -> egui::Color32 { egui::Color32::from_rgb(18, 31, 55) }
fn c_border() -> egui::Color32 { egui::Color32::from_rgb(37, 54, 82) }
fn c_text() -> egui::Color32 { egui::Color32::from_rgb(226, 232, 240) }
fn c_muted() -> egui::Color32 { egui::Color32::from_rgb(139, 158, 187) }
fn c_accent() -> egui::Color32 { egui::Color32::from_rgb(56, 189, 248) }
fn c_ok() -> egui::Color32 { egui::Color32::from_rgb(134, 239, 172) }
fn c_bad() -> egui::Color32 { egui::Color32::from_rgb(248, 113, 113) }
fn c_warn() -> egui::Color32 { egui::Color32::from_rgb(253, 224, 71) }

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

enum Modal {
    Dirty { target: String, detail: String },
    ConfirmLoad { target: String },
    EditConfig { key: String, value: String },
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
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("owbm").size(24.0).strong().color(c_accent()));
                    ui.label(egui::RichText::new("管理台").size(14.0).color(c_muted()));
                    ui.add_space(14.0);
                    pill(ui, &format!("owbm: {}", if owbm.is_empty() { "-" } else { &owbm }), c_accent());
                    pill(ui, &format!("owrt: {}", if owrt.is_empty() { "-" } else { &owrt }), c_accent());
                    if dirty {
                        pill(ui, "未保存 (dirty)", c_bad());
                    } else {
                        pill(ui, "存档一致", c_ok());
                    }
                    if let Some(pid) = build_pid {
                        pill(ui, &format!("构建中 pid {}", pid), c_warn());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("刷新全部").clicked() {
                            self.reload_all();
                        }
                    });
                });
            });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(150.0)
            .frame(
                egui::Frame::NONE
                    .fill(c_header())
                    .inner_margin(egui::Margin::symmetric(10, 12)),
            )
            .show(ctx, |ui| {
                let items = [
                    (View::Overview, "概览"),
                    (View::Targets, "Target"),
                    (View::Config, "配置"),
                    (View::Build, "构建"),
                    (View::Logs, "日志"),
                    (View::Packages, "软件包"),
                ];
                for (v, label) in items {
                    ui.add_space(4.0);
                    let selected = self.view == v;
                    if ui
                        .add_sized(
                            [130.0, 30.0],
                            egui::Button::selectable(
                                selected,
                                egui::RichText::new(label).size(15.0).color(if selected {
                                    c_accent()
                                } else {
                                    c_muted()
                                }),
                            ),
                        )
                        .clicked()
                    {
                        self.view = v;
                    }
                }
            });
    }

    fn page_overview(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("概览").size(24.0).strong().color(c_text()));
        ui.add_space(8.0);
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
        let build_line = if let Some(pid) = self.build_pid {
            format!("构建中：pid {}", pid)
        } else if let Some(m) = self.logs.first() {
            format!(
                "最近构建：{} · {} · {} ms",
                m.id,
                state_word(m),
                m.duration_ms
            )
        } else {
            "还没有构建日志".to_string()
        };

        let cards: Vec<(&str, String, Option<egui::Color32>)> = vec![
            ("owbm 目标", if owbm.is_empty() { "-".into() } else { owbm }, None),
            ("OpenWrt target", if owrt.is_empty() { "（未选择）".into() } else { owrt }, None),
            (
                "存档状态",
                if dirty { "未保存 (dirty)".into() } else { "存档一致".into() },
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

        ui.add_space(10.0);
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
        ui.add_space(12.0);
        ui.label(egui::RichText::new(build_line).color(c_muted()).size(13.0));
        ui.label(
            egui::RichText::new("构建日志: logs/build/<id>/build.log · 元数据: meta.json")
                .color(c_muted())
                .size(12.0),
        );
    }

    fn page_targets(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("OpenWrt Target").size(24.0).strong().color(c_text()));
        ui.label(
            egui::RichText::new("切换时若 .config 未保存会询问；未存档 target 的 .config 会备份为 .config.bak-*。")
                .color(c_muted())
                .size(12.5),
        );
        ui.add_space(4.0);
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
        ui.add_space(8.0);
        ui.label(egui::RichText::new("配置 .config").size(24.0).strong().color(c_text()));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.config_filter)
                    .hint_text("搜索 CONFIG_ 项（如 PACKAGE_ 或 mwan3）")
                    .desired_width(420.0),
            );
            if ui.button("刷新").clicked() {
                self.reload_config();
            }
            if ui.button("保存到存档").clicked() {
                self.save_archive();
            }
        });
        let dirty = self.fields.get("dirty").map(|v| v == "true").unwrap_or(true);
        let total = self.config_entries.len();
        let q = self.config_filter.trim().to_lowercase();
        let filtered: Vec<ConfigEntry> = self
            .config_entries
            .iter()
            .filter(|e| q.is_empty() || e.key.to_lowercase().contains(&q))
            .take(500)
            .cloned()
            .collect();
        ui.label(
            egui::RichText::new(format!(
                "{} 项 / 显示 {} 条 / {}",
                total,
                filtered.len(),
                if dirty { "未保存 (dirty)" } else { "与存档一致" }
            ))
            .color(c_muted())
            .size(12.5),
        );
        ui.add_space(4.0);

        let mut set_action: Option<(String, String)> = None;
        let mut edit_action: Option<(String, String)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("cfg_grid")
                    .num_columns(3)
                    .striped(true)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("CONFIG key").color(c_muted()));
                        ui.label(egui::RichText::new("value").color(c_muted()));
                        ui.label("");
                        ui.end_row();
                        for e in &filtered {
                            ui.label(egui::RichText::new(&e.key).monospace().size(12.5));
                            ui.label(egui::RichText::new(&e.value).monospace().size(12.5));
                            if e.value == "y" || e.value == "m" || e.value == "n" {
                                ui.horizontal(|ui| {
                                    if ui.small_button("y").clicked() {
                                        set_action = Some((e.key.clone(), "y".to_string()));
                                    }
                                    if ui.small_button("m").clicked() {
                                        set_action = Some((e.key.clone(), "m".to_string()));
                                    }
                                    if ui.small_button("n").clicked() {
                                        set_action = Some((e.key.clone(), "n".to_string()));
                                    }
                                });
                            } else if ui.small_button("改值…").clicked() {
                                edit_action = Some((e.key.clone(), e.value.clone()));
                            }
                            ui.end_row();
                        }
                    });
            });
        if let Some((k, v)) = set_action {
            self.apply_config_set(&k, &v);
        }
        if let Some((k, v)) = edit_action {
            self.modal = Some(Modal::EditConfig { key: k, value: v });
        }
    }

    fn page_build(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("构建").size(24.0).strong().color(c_text()));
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
        ui.add_space(8.0);
        ui.label(egui::RichText::new("构建日志").size(24.0).strong().color(c_text()));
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
        ui.add_space(8.0);
        ui.label(egui::RichText::new("软件包").size(24.0).strong().color(c_text()));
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
        let Some(mut modal) = self.modal.take() else {
            return;
        };
        let mut close = false;
        let mut switch: Option<(String, SwitchDecision)> = None;
        let mut save_cfg: Option<(String, String)> = None;
        egui::Window::new("owbm 提示")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                match &mut modal {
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
                    Modal::EditConfig { key, value } => {
                        ui.label(format!("修改 {}", key));
                        ui.add(egui::TextEdit::singleline(value).desired_width(420.0));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("确定").clicked() {
                                save_cfg = Some((key.clone(), value.clone()));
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
        if let Some((k, v)) = save_cfg {
            self.apply_config_set(&k, &v);
        }
    }
}

impl eframe::App for OwbmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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

fn state_word(m: &BuildMeta) -> &'static str {
    if m.success {
        "成功"
    } else if m.interrupted {
        "中断"
    } else {
        "失败"
    }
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
