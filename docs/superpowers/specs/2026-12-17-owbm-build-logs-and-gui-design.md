# owbm 构建日志留存与本地图形化维护界面 设计

日期：2026-12-17
状态：已确认（用户授权按判断执行）
仓库：~/openwrt（kcro227/OpenWRT-Builder，分支 rust）

## 意图与为什么

用户要两件事：给 owbm 的构建过程自动留存构建日志和调试信息；再做一个便于维护的图形化界面，快速 config、编译、拉取更新源码等。

现状：owbm 是纯 CLI（Rust，7 个模块）。build() 直接继承 make 的 stdio，自身不落盘；根目录的 build.log 只是用户手工 | tee 的产物；owd log 只找 srcs/<owbm>/logs 与 tmp 下 3 天内的 *.txt。GUI 也没有接口层。

## 目标

- owbm build 每次构建生成 logs/build/<id>/{build.log,meta.json}：完整 stdout/stderr、起止时间、耗时、argv、owbm/owrt target、dirty 状态、.config sha256、源码 git branch/HEAD/dirty 数、owbm 仓库 HEAD、退出码、interrupted、hostname、kernel。
- 构建结束仍在终端回显并打印日志路径；失败也留下日志。
- owbm logs [--limit N] [--json] 列出最近构建日志。
- owbm gui [--host 127.0.0.1] [--port 8787]：纯 std 的本地 HTTP server + 内嵌单页，浏览器打开。
- GUI 第一版：总览状态；OpenWrt target 列表/切换/保存/载入；.config 搜索与 y/m/n 切换 + 保存存档；启动构建、实时日志、停止；源码 git pull --ff-only 与 git 状态；构建日志浏览；packagelist 查看/编辑 + sync。
- 并发保护：发现已有 owbm build 进程时报错，不启动新的构建（含旧版无日志的 build 进程）。
- owd log 优先读 logs/build/*/build.log。

## 非目标

- 不做浏览器内的 menuconfig 终端仿真；复杂修改仍提示走 owbm target config。
- 不做远程访问/鉴权；GUI 只绑定 127.0.0.1。
- 不新增 crate 依赖。
- 不改 OpenWrt 源码树，不重写已有 target/save/load 语义。

## 约束

- 无新依赖：std::net::TcpListener + 已有 serde_json/clap/nix。
- 日志位置 logs/build/（.gitignore 已忽略 /logs/）。
- 运行目录必须是项目根 /home/ikun/openwrt。
- 不打断正在进行的构建；替换 owbm 二进制用 rename，已运行进程不受影响。
- 每个任务提交 Conventional Commits。

## 方案（Approaches）

- A（选定）本地 Web UI：owbm gui 用 std::net::TcpListener 起服务、内嵌 HTML/JS，浏览器访问 http://127.0.0.1:8787。零新依赖，Windows 浏览器可直接走 WSL2 localhost 转发；实时日志轮询即可。代价是 UI 代码嵌在二进制里，改页面要重编。
- B 终端 TUI：ANSI 全屏界面，不开浏览器。不用网络、轻；但“图形化”最弱，长日志滚动与鼠标操作差。
- C 桌面 App（Tauri/egui）：体验最好，但引入新依赖与构建链，重且无必要。
- 日志方案：A（选定）在 Rust 里 tee 子进程 stdout/stderr 到文件（可控、能拿退出码）；B 外部 | tee（依赖 shell，退出码管道处理复杂，已手工做过）。

## 数据结构

logs/build/<id>/
  build.log    # stdout+stderr 原样文本，开头有 header
  meta.json    # 构建元数据

id = UTC 时间戳 YYYYMMDD-HHMMSS + "-" + owbm target + "-" + owrt target 的 / 换 _（空则 none）。
meta.json 字段：schema、id、started_at、started_epoch、ended_at、ended_epoch、duration_ms、argv、owbm_target、owrt_target、src_dir、src_config、archive_config、dirty_before、src_config_sha256、archive_config_sha256、source_git_branch、source_git_head、source_git_dirty、owbm_git_head、exit_code、success、interrupted、log_file、hostname、kernel。

## HTTP API 约定

- GET /                              -> 单页 HTML
- GET /api/overview                  -> status 字段 + targets + git + build(active/latest) + logs + nproc
- GET /api/targets                   -> [{id, archived, current}]
- POST /api/target/use               -> {target, decision: save|discard|abort|null}
- POST /api/target/save              -> 按 .config 内容保存存档
- GET /api/config                    -> .config 解析后的 entries
- POST /api/config/set               -> {key, value}
- POST /api/build/start              -> {args}，spawn owbm build
- POST /api/build/stop               -> SIGINT 给正在跑的 owbm build
- GET /api/logs                      -> 构建日志列表（含 log_size）
- GET /api/logs/<id>?offset=N|tail=N -> 日志分块/尾部
- POST /api/source/update            -> git pull --ff-only
- GET /api/packagelist               -> 当前 target 的 packagelist 文本
- POST /api/packagelist              -> {text}
- POST /api/sync                      -> 返回 missing

## 行为细则

- 已有构建检测：扫 /proc，argv[0] 文件名 owbm 且 argv[1]=build 且 cwd==root（不含自身）。发现即 bail。
- Ctrl+C：INTERRUPTED -> 向子进程发 SIGINT（沿用 run_make 原行为），meta.interrupted=true。
- GUI start 构建：spawn 当前 exe 的 build（stdout 丢弃，日志文件里已有）；stop 发 SIGINT 给 owbm build。
- config set：CONFIG_X=y/m -> CONFIG_X=y；n -> # CONFIG_X is not set；不存在则追加。改完即 dirty，保存存档走 save_archive_at（按内容识别 target）。
- source update 只做 git pull --ff-only，输出原样显示，失败不破坏本地改动。
- GUI 只绑定 127.0.0.1；--host 可改。

## 验证

- cargo test 全绿；cargo build --release；./owbm --help 出现 gui/logs。
- 冒烟：./owbm status --format json 前后一致；启动 gui 于临时端口，curl /api/overview、/api/config；不触发真实 build。
- 改 .config 的单元测试用临时目录，不动真实文件。


## 修订（2026-12-17）：改用 WSLg 桌面 GUI

用户要求「不要使用网页，而是使用 WSLg 的桌面 API」。owbm gui 不再起 HTTP server，也不再提供 HTML 页面；改为 Python 3 + PyGObject GTK3 写的原生窗口（通过 WSLg 的 X11/Wayland 显示），由 owbm gui 调用 scripts/owbm/gui.py 启动。功能不变（概览 / Target / 配置 / 构建 / 日志 / 软件包）。原 gui.rs 的 HTTP server 与 web/index.html 已删除；原 Rust 侧配置解析测试移到 scripts/owbm/test_gui.py。


## 修订（2026-12-17 第二次）：Rust eframe/egui 原生界面

用户要求“优化界面，可以使用 rust 的图形库等，制作美观的 UI”。GUI 从 Python GTK3 改为 Rust eframe 0.32.3 + egui 0.32.3（glow 渲染，WSLg X11）。owbm gui 直接启动进程内 egui 窗口，不再依赖 python3/PyGObject，gui.py/test_gui.py 已删除，配置解析测试移回 gui.rs。深色主题 + 左侧导航 + 卡片概览。启动时移除 WAYLAND_DISPLAY 强制 WSLg X11（WSLg Wayland 下 glutin 无 GL config）。


## 修订（2026-12-17 第三次）：配置页改为 menuconfig 风格

用户反馈「配置功能优化，可以参考 menuconfig 或者其他更好的 config 工具，而不是手动改条目」。
gui.rs 新增最小 Kconfig 解析器：从 Config.in 递归 source（含 glob 与 tmp/.config-package.in），解析 menu/config/menuconfig/prompt/类型/depends/default/help，生成菜单树（15256 条、按 symbol 去重 14692 条）。
配置页改为：菜单层级导航（根目录/上一级/面包屑/子菜单）+ prompt 列表 + 详情 help 面板；bool 勾选，tristate 循环 n→m→y，string/int 在详情区编辑；跨菜单搜索 prompt 或符号。


## 修订（2026-12-17 第四次）：现代化布局重做

用户反馈结构不对、界面不美观、影响操作，要求参考现代化工具布局。重做：顶部状态栏（目标面包屑+状态 pill+刷新）、左侧 190px 导航、卡片化概览（卡片撑满列宽）、统一下方状态栏；配置页改成左侧 Kconfig 分类列表 + 右侧面包屑/子菜单/条目/详情双栏；修复缺字（去掉字体没有的符号）、Ctrl+C 关闭。
