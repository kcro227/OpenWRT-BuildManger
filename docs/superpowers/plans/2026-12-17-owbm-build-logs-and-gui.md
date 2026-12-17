# owbm 构建日志留存与本地图形化维护界面 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (- [ ]) syntax for tracking.

**Goal:** owbm build 自动把构建日志与调试信息落到 logs/build/，并提供 owbm gui 本地网页管理界面（config、编译、拉取源码等）。

**Architecture:** 新增 build_log.rs 负责日志目录、meta.json、stdout/stderr tee、/proc 活跃构建检测；新增 gui.rs 用 std::net::TcpListener 提供 JSON API + 内嵌 index.html 单页；build.rs 接入日志；app.rs 加 gui 与 logs 子命令。

**Tech Stack:** Rust（现有 serde/serde_json/clap/colored/nix/anyhow），无新依赖；HTML+vanilla JS 内嵌。

**Spec:** docs/superpowers/specs/2026-12-17-owbm-build-logs-and-gui-design.md

## Global Constraints

- 仓库根 /home/ikun/openwrt（WSL openwrt），源码 scripts/owbm，产物二进制 /home/ikun/openwrt/owbm。
- 不新增 crate 依赖；日志放 logs/build/；GUI 默认绑定 127.0.0.1:8787。
- 不打断正在进行的构建；替换 /home/ikun/openwrt/owbm 用 rename（mv），不要直接覆盖正在运行的 inode。
- 不改 srcs/<owbm>/.config（除非用户经 GUI 主动操作）；测试不改真实文件。
- 每个任务 cargo test 通过并 Conventional Commits 提交。

## Review Focus

1. 存在其它 owbm build 进程时不得再启动第二个 build（含旧版无日志进程）：find_active_builds 扫 /proc。
2. 大量输出（>1MB）不得因管道未读而死锁：两路 reader 线程持续 drain。
3. CONFIG_X is not set 注释行必须能被 set_config_value 识别（n -> y）。
4. /api/logs/<id> 的 id 必须校验，不能路径穿越。
5. 用户 .config 改动后未保存就切 target：GUI 要把 decision 显式传给 switch_to_at，不能擅自丢弃。

---

### Task 1: build_log 模块

**Files:**
- Create: scripts/owbm/src/build_log.rs
- Modify: scripts/owbm/src/main.rs（加 mod build_log;）
- Test: build_log.rs 内 #[cfg(test)]

**Interfaces:**
- BuildMeta（Serialize, Deserialize）字段见 spec。
- pub struct BuildRun { pub id: String, pub dir: PathBuf, pub log_path: PathBuf, pub meta_path: PathBuf, pub meta: BuildMeta }
- pub struct LoggedOutcome { pub exit_code: Option<i32>, pub success: bool, pub interrupted: bool }
- pub struct ActiveBuild { pub pid: i32, pub cmdline: String }
- pub fn start_build_run(root: &Path, owbm: &str, owrt: &str, argv: Vec<String>) -> Result<BuildRun>
- pub fn run_logged_command(command: &mut Command, log_path: &Path) -> Result<LoggedOutcome>
- pub fn finish_build_run(run: &mut BuildRun, outcome: Option<&LoggedOutcome>) -> BuildMeta
- pub fn list_runs(root: &Path, limit: usize) -> Vec<BuildMeta>
- pub fn read_meta(dir: &Path) -> Option<BuildMeta>
- pub fn find_active_builds(root: &Path, exclude_pid: i32) -> Vec<ActiveBuild>
- pub fn find_active_build(root: &Path, exclude_pid: i32) -> Option<ActiveBuild>
- pub fn print_logs(limit: usize, json: bool) -> Result<()>
- pub fn append_log_line(log_path: &Path, line: &str)

- [ ] **Step 1: 写失败测试**：test_unique_run_dir、test_meta_roundtrip、test_list_runs_sorted、test_run_logged_command_captures_output（sh -c 'echo out; echo err >&2; exit 3'，断言 log 里两行、exit_code=Some(3)、success=false、interrupted=false）。
- [ ] **Step 2: cargo test build_log 确认失败**
- [ ] **Step 3: 实现**
- [ ] **Step 4: cargo test build_log 通过**
- [ ] **Step 5: commit** feat(owbm): 构建日志模块（meta/tee/活跃构建检测）

### Task 2: build 接入日志 + owbm logs

**Files:** Modify scripts/owbm/src/build.rs、scripts/owbm/src/app.rs
**Interfaces:** app.rs 新增 Logs(LogsArgs)（--limit 默认 10，--json）并接到 build_log::print_logs。
- [ ] **Step 1: 修改 build()**：先 find_active_build 防并发；start_build_run；run_logged_command(make -C srcs/<target> extra_args)；finish；打印日志路径；失败 bail 带日志路径。
- [ ] **Step 2: cargo test 全绿；cargo build --release**
- [ ] **Step 3: 手工烟测 ./owbm logs 可列出（此时可能为空）**
- [ ] **Step 4: commit** feat(owbm): build 落盘构建日志与 owbm logs 命令

### Task 3: gui.rs HTTP server 与 API

**Files:** Create scripts/owbm/src/gui.rs；Modify app.rs 加 Gui(GuiArgs { host, port })、main.rs mod gui。
**Interfaces:** pub fn run(host: &str, port: u16) -> Result<()>；pub fn parse_config_entries(content: &str) -> Vec<ConfigEntry>；pub fn set_config_value(content: &str, key: &str, value: &str) -> Result<String>；pub fn split_args(s: &str) -> Vec<String>。
- [ ] **Step 1: 写失败测试**：parse entries（y/m/字符串/# 未设置）、set_config_value（y->n 写 # is not set、n->y 变 CONFIG_X=y、不存在追加）、split_args 引号。
- [ ] **Step 2: cargo test gui 失败**
- [ ] **Step 3: 实现**：TcpListener 非阻塞 accept + thread per connection；路由见 spec；JSON 错误 ({"error":...})；id 白名单校验；动态 /api/logs/<id> 支持 offset/tail（每次 <=1MiB）。
- [ ] **Step 4: cargo test gui 通过**
- [ ] **Step 5: commit** feat(owbm): owbm gui 本地 HTTP API

### Task 4: web/index.html 单页

**Files:** Create scripts/owbm/web/index.html；gui.rs include_str!("../web/index.html") 提供 GET /。
**Requirements:** tabs: 概览 / Target / 配置 / 构建 / 日志 / 软件包；轮询 /api/overview 2s；构建时轮询日志 0.5s；不用外部 CDN、不用 JS 模板字符串（便于嵌入）；所有 API 用到。
- [ ] Step 1: 写 HTML/CSS/JS
- [ ] Step 2: cargo build --release（嵌入编译）
- [ ] Step 3: 起临时端口 curl 验 / 与 /api/overview
- [ ] Step 4: commit feat(owbm): owbm gui 单页管理界面

### Task 5: owd/completion 更新 + 文档

**Files:** Modify owd（cmd_log 先找 $ROOT/logs/build/*/build.log）、scripts/completion.bash（加 gui logs）
- [ ] Step 1: 改 owd cmd_log；bash -n owd
- [ ] Step 2: completion 加 gui logs；bash -n
- [ ] Step 3: commit feat(owbm): owd log 与补全适配构建日志与 gui

### Task 6: 总验证与安装

- [ ] cargo test 全绿；cargo build --release
- [ ] 以 rename 安装二进制：cp target/release/owbm owbm.new && mv owbm.new owbm
- [ ] ./owbm --help 含 gui/logs；./owbm logs
- [ ] ./owbm status --format json 与改动前比对（sha256 config 不变）
- [ ] 起 gui 临时端口：curl /api/overview /api/config /api/logs
- [ ] 杀 server 进程
- [ ] git log --oneline 查所有提交；git status 干净（build.log 保持 untracked）
