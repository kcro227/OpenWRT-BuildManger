#!/usr/bin/env python3
"""owbm 管理台 — 通过 WSLg 显示的 GTK3 桌面界面。"""

import json
import os
import shlex
import signal
import subprocess
import sys
import threading
from pathlib import Path

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango  # noqa: E402


def config_key_of(line):
    s = line.strip()
    if s.startswith("# ") and s.endswith(" is not set"):
        key = s[2 : -len(" is not set")].strip()
        return key if key.startswith("CONFIG_") else None
    if s.startswith("CONFIG_") and "=" in s:
        return s.split("=", 1)[0]
    return None


def parse_config(text):
    entries = []
    for i, raw in enumerate(text.splitlines(), 1):
        s = raw.strip()
        if s.startswith("# "):
            if s.endswith(" is not set"):
                key = s[2 : -len(" is not set")].strip()
                if key.startswith("CONFIG_"):
                    entries.append({"line": i, "key": key, "value": "n"})
            continue
        if s.startswith("CONFIG_") and "=" in s:
            key, value = s.split("=", 1)
            entries.append({"line": i, "key": key, "value": value})
    return entries


def set_config_value(text, key, value):
    if not key.startswith("CONFIG_") or "=" in key or "\n" in key:
        raise ValueError("无效的配置 key: " + key)
    replacement = ("# " + key + " is not set") if value == "n" else (key + "=" + value)
    lines = text.splitlines()
    found = False
    for i, line in enumerate(lines):
        if config_key_of(line) == key:
            lines[i] = replacement
            found = True
            break
    if not found and value != "n":
        lines.append(replacement)
    out = "\n".join(lines)
    if text.endswith("\n") and not out.endswith("\n"):
        out += "\n"
    return out


class OwbmGui(Gtk.Window):
    def __init__(self, root):
        super().__init__(title="owbm 管理台")
        self.root = root
        self.owbm_bin = str(root / "owbm")
        self.status = {}
        self.build_proc = None
        self.cfg_entries = []
        self.cfg_path = None
        self.logs = []

        self.set_default_size(1280, 860)
        self.set_border_width(10)
        self.connect("destroy", Gtk.main_quit)

        outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.add(outer)

        header = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
        htitle = Gtk.Label()
        htitle.set_markup("<b>owbm 管理台</b>")
        header.pack_start(htitle, False, False, 0)
        self.chip_owbm = Gtk.Label(label="owbm -")
        self.chip_owrt = Gtk.Label(label="owrt -")
        self.chip_dirty = Gtk.Label(label="")
        header.pack_start(self.chip_owbm, False, False, 0)
        header.pack_start(self.chip_owrt, False, False, 0)
        header.pack_start(self.chip_dirty, False, False, 0)
        outer.pack_start(header, False, False, 0)

        self.notebook = Gtk.Notebook()
        outer.pack_start(self.notebook, True, True, 0)

        self.ov = {}
        self._build_overview_page()
        self._build_target_page()
        self._build_config_page()
        self._build_build_page()
        self._build_logs_page()
        self._build_pkg_page()

        self.refresh_all()

    # ---------- helpers ----------
    def run_owbm(self, *args):
        return subprocess.run(
            [self.owbm_bin, *args], cwd=str(self.root), capture_output=True, text=True
        )

    @staticmethod
    def _git(src, *args):
        try:
            p = subprocess.run(
                ["git", "-C", str(src), *args], capture_output=True, text=True
            )
            return p.stdout.strip() if p.returncode == 0 else ""
        except OSError:
            return ""

    def message(self, title, text, kind=Gtk.MessageType.INFO):
        dlg = Gtk.MessageDialog(
            transient_for=self,
            modal=True,
            message_type=kind,
            buttons=Gtk.ButtonsType.OK,
            text=title,
        )
        dlg.format_secondary_text(text or "")
        dlg.run()
        dlg.destroy()

    def confirm(self, title, text):
        dlg = Gtk.MessageDialog(
            transient_for=self,
            modal=True,
            message_type=Gtk.MessageType.QUESTION,
            buttons=Gtk.ButtonsType.OK_CANCEL,
            text=title,
        )
        dlg.format_secondary_text(text or "")
        resp = dlg.run()
        dlg.destroy()
        return resp == Gtk.ResponseType.OK

    # ---------- overview ----------
    def _build_overview_page(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        grid = Gtk.Grid(column_spacing=12, row_spacing=6)
        rows = [
            ("owbm_target", "owbm 目标"),
            ("owrt_target", "OpenWrt target"),
            ("dirty", "存档状态"),
            ("firmware", "固件"),
            ("git", "源码 git"),
            ("src_dir", "源码目录"),
        ]
        for i, (key, label) in enumerate(rows):
            l = Gtk.Label(label=label)
            l.set_xalign(0)
            l.set_size_request(110, -1)
            v = Gtk.Label(label="-")
            v.set_xalign(0)
            v.set_selectable(True)
            grid.attach(l, 0, i, 1, 1)
            grid.attach(v, 1, i, 1, 1)
            self.ov[key] = v
        box.pack_start(grid, False, False, 0)

        btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        items = [
            ("配置 .config", lambda *_: self.notebook.set_current_page(2)),
            ("编译", lambda *_: self.notebook.set_current_page(3)),
            ("拉取更新源码", self.on_source_update),
            ("保存存档", self.on_save_archive),
            ("刷新", self.refresh_all),
        ]
        for text, cb in items:
            b = Gtk.Button(label=text)
            b.connect("clicked", cb)
            btns.pack_start(b, False, False, 0)
        box.pack_start(btns, False, False, 0)

        self.ov_build_label = Gtk.Label(label="")
        self.ov_build_label.set_xalign(0)
        self.ov_build_label.set_selectable(True)
        box.pack_start(self.ov_build_label, False, False, 0)

        self.notebook.append_page(box, Gtk.Label(label="概览"))

    def refresh_status(self):
        try:
            p = self.run_owbm("status", "--format", "json")
            if p.returncode != 0:
                raise RuntimeError((p.stderr or p.stdout).strip())
            self.status = json.loads(p.stdout)
        except Exception as exc:  # noqa: BLE001
            self.chip_owrt.set_text("status 失败")
            self.chip_dirty.set_text(str(exc)[:200])
            return

        s = self.status
        self.chip_owbm.set_text("owbm: " + (s.get("owbm_target") or "-"))
        self.chip_owrt.set_text("owrt: " + (s.get("owrt_target") or "-"))
        self.chip_dirty.set_text("未保存 (dirty)" if s.get("dirty") == "true" else "存档一致")

        self.ov["owbm_target"].set_text(s.get("owbm_target") or "-")
        self.ov["owrt_target"].set_text(s.get("owrt_target") or "-")
        self.ov["dirty"].set_text("未保存 (dirty)" if s.get("dirty") == "true" else "存档一致")
        fw = s.get("firmware") or ""
        self.ov["firmware"].set_text(Path(fw).name if fw else "无")
        self.ov["firmware"].set_tooltip_text(fw)
        self.ov["src_dir"].set_text(s.get("src_dir") or "-")

        src = s.get("src_dir") or ""
        if src:
            branch = self._git(src, "rev-parse", "--abbrev-ref", "HEAD") or "-"
            head = self._git(src, "rev-parse", "--short", "HEAD") or "-"
            porcelain = self._git(src, "status", "--porcelain")
            n = len([x for x in porcelain.splitlines() if x.strip()])
            self.ov["git"].set_text(branch + " @ " + head + ((" · " + str(n) + " 改动") if n else ""))
        else:
            self.ov["git"].set_text("-")

        if self.build_proc is not None and self.build_proc.poll() is None:
            self.ov_build_label.set_text("构建中：pid " + str(self.build_proc.pid))
        elif self.logs:
            m = self.logs[0]
            state = "成功" if m.get("success") else ("中断" if m.get("interrupted") else "失败")
            self.ov_build_label.set_text(
                "最近构建：" + str(m.get("id", "")) + " · " + state
            )
        else:
            self.ov_build_label.set_text("还没有构建日志")

    def refresh_all(self, *_):
        self.refresh_status()
        self.load_targets()
        self.load_config()
        self.load_logs()
        self.load_packagelist()

    # ---------- target ----------
    def _build_target_page(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        hint = Gtk.Label(label="OpenWrt target 列表。切换时若 .config 未保存会询问；未存档 target 的 .config 会备份为 .config.bak-*。")
        hint.set_xalign(0)
        box.pack_start(hint, False, False, 0)

        self.target_model = Gtk.ListStore(str, str)
        self.target_view = Gtk.TreeView(model=self.target_model)
        for idx, title in [(0, "OpenWrt target"), (1, "状态")]:
            col = Gtk.TreeViewColumn(title, Gtk.CellRendererText(), text=idx)
            col.set_resizable(True)
            self.target_view.append_column(col)
        sw = Gtk.ScrolledWindow()
        sw.set_vexpand(True)
        sw.add(self.target_view)
        box.pack_start(sw, True, True, 0)

        btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        for text, cb in [
            ("切换", self.on_switch_target),
            ("切换并载入存档（丢弃修改）", self.on_load_archive),
            ("保存存档", self.on_save_archive),
            ("刷新", self.load_targets),
        ]:
            b = Gtk.Button(label=text)
            b.connect("clicked", cb)
            btns.pack_start(b, False, False, 0)
        box.pack_start(btns, False, False, 0)
        self.notebook.append_page(box, Gtk.Label(label="Target"))

    def load_targets(self, *_):
        p = self.run_owbm("target", "list", "--plain")
        if p.returncode != 0:
            return
        current = self.status.get("owrt_target") or ""
        owbm = self.status.get("owbm_target") or ""
        self.target_model.clear()
        for line in p.stdout.splitlines():
            tid = line.strip()
            if not tid:
                continue
            arc = self.root / "targets" / owbm / tid.replace("/", "_") / ".config"
            state = ("当前 · " if tid == current else "") + ("有存档" if arc.is_file() else "无存档")
            self.target_model.append([tid, state])

    def _selected_target(self):
        model, it = self.target_view.get_selection().get_selected()
        if it is None:
            return None
        return model.get_value(it, 0)

    def ask_decision(self, detail):
        dlg = Gtk.Dialog(title="当前 .config 未保存", transient_for=self, modal=True)
        dlg.set_default_size(520, 160)
        area = dlg.get_content_area()
        label = Gtk.Label(label=detail)
        label.set_line_wrap(True)
        area.add(label)
        dlg.add_button("保存并切换", 1)
        dlg.add_button("不保存直接切换", 2)
        dlg.add_button("取消", Gtk.ResponseType.CANCEL)
        dlg.show_all()
        resp = dlg.run()
        dlg.destroy()
        if resp == 1:
            return "save"
        if resp == 2:
            return "discard"
        return None

    def on_switch_target(self, *_):
        tid = self._selected_target()
        if not tid:
            self.message("没有选中", "请先在列表里选择一个 OpenWrt target。")
            return
        p = self.run_owbm("target", "use", tid)
        if p.returncode != 0 and "未保存" in (p.stdout + p.stderr):
            decision = self.ask_decision((p.stdout + p.stderr).strip())
            if decision is None:
                return
            p = self.run_owbm("target", "use", tid, "--save" if decision == "save" else "--force")
        if p.returncode == 0:
            self.message("已切换", (p.stdout or "").strip())
            self.refresh_all()
        else:
            self.message("切换失败", (p.stdout + p.stderr).strip(), Gtk.MessageType.ERROR)

    def on_load_archive(self, *_):
        tid = self._selected_target()
        if not tid:
            self.message("没有选中", "请先在列表里选择一个 OpenWrt target。")
            return
        if not self.confirm("载入存档", "将用 " + tid + " 的存档覆盖当前 .config（未保存修改会丢失）。继续？"):
            return
        p = self.run_owbm("target", "use", tid, "--force")
        if p.returncode == 0:
            self.message("已载入存档", (p.stdout or "").strip())
            self.refresh_all()
        else:
            self.message("载入失败", (p.stdout + p.stderr).strip(), Gtk.MessageType.ERROR)

    def on_save_archive(self, *_):
        p = self.run_owbm("target", "save")
        if p.returncode == 0:
            self.message("已保存存档", (p.stdout or "").strip())
            self.refresh_all()
        else:
            self.message("保存失败", (p.stdout + p.stderr).strip(), Gtk.MessageType.ERROR)

    # ---------- config ----------
    def _build_config_page(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        self.cfg_search = Gtk.SearchEntry()
        self.cfg_search.set_placeholder_text("搜索 CONFIG_ 项（如 PACKAGE_ 或 mwan3）")
        self.cfg_search.set_hexpand(True)
        self.cfg_search.connect("search-changed", lambda *_: self.filter_config())
        top.pack_start(self.cfg_search, True, True, 0)
        for text, cb in [("刷新", self.load_config), ("保存到存档", self.on_save_archive)]:
            b = Gtk.Button(label=text)
            b.connect("clicked", cb)
            top.pack_start(b, False, False, 0)
        box.pack_start(top, False, False, 0)

        self.cfg_info = Gtk.Label(label="")
        self.cfg_info.set_xalign(0)
        box.pack_start(self.cfg_info, False, False, 0)

        self.cfg_model = Gtk.ListStore(str, str)
        self.cfg_view = Gtk.TreeView(model=self.cfg_model)
        c1 = Gtk.TreeViewColumn("CONFIG key", Gtk.CellRendererText(), text=0)
        c1.set_resizable(True)
        c1.set_expand(True)
        c2 = Gtk.TreeViewColumn("value", Gtk.CellRendererText(), text=1)
        c2.set_resizable(True)
        self.cfg_view.append_column(c1)
        self.cfg_view.append_column(c2)
        sw = Gtk.ScrolledWindow()
        sw.set_vexpand(True)
        sw.add(self.cfg_view)
        box.pack_start(sw, True, True, 0)

        btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        for text, val in [("设为 y", "y"), ("设为 m", "m"), ("设为 n", "n")]:
            b = Gtk.Button(label=text)
            b.connect("clicked", lambda _w, v=val: self.on_cfg_set(v))
            btns.pack_start(b, False, False, 0)
        be = Gtk.Button(label="改值...")
        be.connect("clicked", self.on_cfg_edit)
        btns.pack_start(be, False, False, 0)
        box.pack_start(btns, False, False, 0)

        self.notebook.append_page(box, Gtk.Label(label="配置"))

    def load_config(self, *_):
        path = self.status.get("src_config") or ""
        if not path:
            return
        self.cfg_path = Path(path)
        try:
            text = self.cfg_path.read_text(encoding="utf-8")
        except OSError:
            return
        self.cfg_entries = parse_config(text)
        self.filter_config()

    def filter_config(self, *_):
        q = self.cfg_search.get_text().strip().lower()
        self.cfg_model.clear()
        n = 0
        for e in self.cfg_entries:
            if q and q not in e["key"].lower():
                continue
            self.cfg_model.append([e["key"], e["value"]])
            n += 1
            if n >= 500:
                break
        self.cfg_info.set_text(
            str(len(self.cfg_entries)) + " 项 / 显示 " + str(n) + " 条 / "
            + ("未保存 (dirty)" if self.status.get("dirty") == "true" else "与存档一致")
        )

    def on_cfg_set(self, value, *_):
        model, it = self.cfg_view.get_selection().get_selected()
        if it is None:
            self.message("没有选中", "请先选中一个 CONFIG 项。")
            return
        key = model.get_value(it, 0)
        try:
            text = self.cfg_path.read_text(encoding="utf-8")
            new = set_config_value(text, key, value)
            self.cfg_path.write_text(new, encoding="utf-8")
        except Exception as exc:  # noqa: BLE001
            self.message("修改失败", str(exc), Gtk.MessageType.ERROR)
            return
        self.load_config()
        self.refresh_status()

    def on_cfg_edit(self, *_):
        model, it = self.cfg_view.get_selection().get_selected()
        if it is None:
            self.message("没有选中", "请先选中一个 CONFIG 项。")
            return
        key = model.get_value(it, 0)
        cur = model.get_value(it, 1)
        dlg = Gtk.Dialog(title="修改 " + key, transient_for=self, modal=True)
        entry = Gtk.Entry()
        entry.set_text(cur)
        dlg.get_content_area().add(entry)
        dlg.add_button("取消", Gtk.ResponseType.CANCEL)
        dlg.add_button("确定", Gtk.ResponseType.OK)
        dlg.show_all()
        resp = dlg.run()
        val = entry.get_text()
        dlg.destroy()
        if resp == Gtk.ResponseType.OK:
            self.on_cfg_set(val)

    # ---------- build ----------
    def _build_build_page(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        top.pack_start(Gtk.Label(label="make 参数"), False, False, 0)
        self.build_args = Gtk.Entry()
        self.build_args.set_hexpand(True)
        self.build_args.set_text("-j" + str(os.cpu_count() or 1) + " V=s")
        top.pack_start(self.build_args, True, True, 0)
        self.btn_start = Gtk.Button(label="开始构建")
        self.btn_start.connect("clicked", self.start_build)
        top.pack_start(self.btn_start, False, False, 0)
        self.btn_stop = Gtk.Button(label="停止")
        self.btn_stop.connect("clicked", self.stop_build)
        top.pack_start(self.btn_stop, False, False, 0)
        box.pack_start(top, False, False, 0)

        self.build_state_label = Gtk.Label(label="")
        self.build_state_label.set_xalign(0)
        box.pack_start(self.build_state_label, False, False, 0)

        self.build_view = Gtk.TextView()
        self.build_view.set_editable(False)
        self.build_view.set_cursor_visible(False)
        self.build_view.modify_font(Pango.FontDescription("monospace"))
        sw = Gtk.ScrolledWindow()
        sw.set_vexpand(True)
        sw.add(self.build_view)
        box.pack_start(sw, True, True, 0)

        self.notebook.append_page(box, Gtk.Label(label="构建"))

    def _append_build(self, text):
        buf = self.build_view.get_buffer()
        buf.insert(buf.get_end_iter(), text)
        self.build_view.scroll_mark_onscreen(buf.get_insert())
        return False

    def start_build(self, *_):
        if self.build_proc is not None and self.build_proc.poll() is None:
            self.message("构建运行中", "已有构建在运行，pid " + str(self.build_proc.pid))
            return
        try:
            args = shlex.split(self.build_args.get_text())
        except ValueError as exc:
            self.message("参数错误", str(exc), Gtk.MessageType.ERROR)
            return
        try:
            proc = subprocess.Popen(
                [self.owbm_bin, "build", *args],
                cwd=str(self.root),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                bufsize=1,
            )
        except OSError as exc:
            self.message("启动失败", str(exc), Gtk.MessageType.ERROR)
            return
        self.build_proc = proc
        self.build_view.get_buffer().set_text("")
        self.build_state_label.set_text("构建中 pid " + str(proc.pid))
        self.btn_start.set_sensitive(False)

        def reader():
            try:
                for line in proc.stdout:
                    GLib.idle_add(self._append_build, line)
            finally:
                rc = proc.wait()
                GLib.idle_add(self._build_done, rc)

        threading.Thread(target=reader, daemon=True).start()

    def _build_done(self, rc):
        self.build_state_label.set_text("构建结束，退出码 " + str(rc))
        self.btn_start.set_sensitive(True)
        self.refresh_all()
        return False

    def stop_build(self, *_):
        if self.build_proc is None or self.build_proc.poll() is not None:
            self.message("没有构建", "当前没有正在运行的构建。")
            return
        try:
            os.kill(self.build_proc.pid, signal.SIGINT)
            self.build_state_label.set_text("已发送 SIGINT，等待退出...")
        except OSError as exc:
            self.message("停止失败", str(exc), Gtk.MessageType.ERROR)

    # ---------- logs ----------
    def _build_logs_page(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        top = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        b = Gtk.Button(label="刷新日志列表")
        b.connect("clicked", self.load_logs)
        top.pack_start(b, False, False, 0)
        box.pack_start(top, False, False, 0)

        self.log_model = Gtk.ListStore(str, str, str, str, str)
        self.log_view = Gtk.TreeView(model=self.log_model)
        for idx, title in [(0, "id"), (1, "开始 (UTC)"), (2, "结果"), (3, "耗时"), (4, "参数")]:
            col = Gtk.TreeViewColumn(title, Gtk.CellRendererText(), text=idx)
            col.set_resizable(True)
            self.log_view.append_column(col)
        self.log_view.get_selection().connect("changed", self.on_log_selected)
        sw = Gtk.ScrolledWindow()
        sw.set_vexpand(True)
        sw.add(self.log_view)
        box.pack_start(sw, True, True, 0)

        self.log_text = Gtk.TextView()
        self.log_text.set_editable(False)
        self.log_text.modify_font(Pango.FontDescription("monospace"))
        sw2 = Gtk.ScrolledWindow()
        sw2.set_vexpand(True)
        sw2.add(self.log_text)
        box.pack_start(sw2, True, True, 0)
        self.notebook.append_page(box, Gtk.Label(label="日志"))

    def load_logs(self, *_):
        logs_dir = self.root / "logs" / "build"
        found = []
        if logs_dir.is_dir():
            for d in logs_dir.iterdir():
                if not d.is_dir():
                    continue
                try:
                    m = json.loads((d / "meta.json").read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    continue
                found.append(m)
        found.sort(key=lambda m: m.get("started_epoch", 0), reverse=True)
        self.logs = found
        self.log_model.clear()
        for m in found:
            state = "成功" if m.get("success") else ("中断" if m.get("interrupted") else "失败")
            args = " ".join(m.get("argv", [])[2:])
            self.log_model.append([
                str(m.get("id", "")),
                str(m.get("started_at", "")),
                state,
                str(round(m.get("duration_ms", 0) / 1000)) + "s",
                args,
            ])

    def on_log_selected(self, selection):
        model, it = selection.get_selected()
        if it is None:
            return
        lid = model.get_value(it, 0)
        path = self.root / "logs" / "build" / lid / "build.log"
        try:
            data = path.read_bytes()
            text = data[-200000:].decode("utf-8", "replace")
            if len(data) > 200000:
                text = "…（只显示末尾 200KB，共 " + str(len(data)) + " 字节）\n" + text
            self.log_text.get_buffer().set_text(text)
        except OSError as exc:
            self.log_text.get_buffer().set_text(str(exc))

    # ---------- package ----------
    def _build_pkg_page(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.pkg_path_label = Gtk.Label(label="")
        self.pkg_path_label.set_xalign(0)
        self.pkg_path_label.set_selectable(True)
        box.pack_start(self.pkg_path_label, False, False, 0)
        self.pkg_view = Gtk.TextView()
        self.pkg_view.modify_font(Pango.FontDescription("monospace"))
        sw = Gtk.ScrolledWindow()
        sw.set_vexpand(True)
        sw.add(self.pkg_view)
        box.pack_start(sw, True, True, 0)
        btns = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        for text, cb in [
            ("刷新", self.load_packagelist),
            ("保存 packagelist", self.save_packagelist),
            ("sync 检查", self.on_sync),
        ]:
            b = Gtk.Button(label=text)
            b.connect("clicked", cb)
            btns.pack_start(b, False, False, 0)
        box.pack_start(btns, False, False, 0)
        self.pkg_result = Gtk.Label(label="")
        self.pkg_result.set_xalign(0)
        box.pack_start(self.pkg_result, False, False, 0)
        self.notebook.append_page(box, Gtk.Label(label="软件包"))

    def _packagelist_path(self):
        owbm = self.status.get("owbm_target") or ""
        owrt = self.status.get("owrt_target") or ""
        if not owbm or not owrt:
            return None
        return self.root / "targets" / owbm / owrt.replace("/", "_") / "packagelist.txt"

    def load_packagelist(self, *_):
        path = self._packagelist_path()
        if path is None:
            self.pkg_path_label.set_text("还没有选择 OpenWrt target")
            return
        self.pkg_path_label.set_text(str(path))
        try:
            text = path.read_text(encoding="utf-8")
        except OSError:
            text = ""
        self.pkg_view.get_buffer().set_text(text)

    def save_packagelist(self, *_):
        path = self._packagelist_path()
        if path is None:
            return
        buf = self.pkg_view.get_buffer()
        text = buf.get_text(buf.get_start_iter(), buf.get_end_iter(), True)
        path.write_text(text, encoding="utf-8")
        self.message("保存成功", str(path))

    def on_sync(self, *_):
        p = self.run_owbm("sync")
        self.pkg_result.set_text(((p.stdout or "") + (p.stderr or "")).strip())

    # ---------- source update ----------
    def on_source_update(self, *_):
        src = self.status.get("src_dir") or ""
        if not src:
            return
        if self.build_proc is not None and self.build_proc.poll() is None:
            self.message("构建运行中", "构建正在运行，暂不拉取源码更新。")
            return

        def worker():
            p = subprocess.run(
                ["git", "-C", src, "pull", "--ff-only"], capture_output=True, text=True
            )
            out = (p.stdout or "") + (p.stderr or "")
            GLib.idle_add(self._source_update_done, p.returncode, out)

        threading.Thread(target=worker, daemon=True).start()

    def _source_update_done(self, rc, out):
        if rc == 0:
            self.message("源码更新完成", out.strip())
        else:
            self.message("源码更新失败", out.strip(), Gtk.MessageType.ERROR)
        self.refresh_all()
        return False


def main():
    argv = sys.argv[1:]
    self_test = "--self-test" in argv
    argv = [a for a in argv if a != "--self-test"]
    root = Path(argv[0]).resolve() if argv else Path.cwd().resolve()
    if not (root / "owbm").is_file():
        sys.stderr.write("owbm gui: 找不到 " + str(root / "owbm") + "，请在 /home/ikun/openwrt 下运行。\n")
        return 2
    win = OwbmGui(root)
    win.show_all()
    if self_test:
        GLib.timeout_add(1200, Gtk.main_quit)
    Gtk.main()
    if self_test:
        print("owbm gui self-test OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
