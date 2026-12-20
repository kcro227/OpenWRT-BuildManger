# OpenWRT-BuildManger (`owbm` / `owbmd`)

> 面向 **OpenWrt / ImmortalWrt** 的多源码、多硬件平台构建与配置管理系统（Rust C/S 架构服务端 + 终端 CLI），配套 Windows 原生桌面客户端 [**OWBM-DeaskTop**](https://github.com/kcro227/OWBM-DeaskTop)。

[![Desktop Client](https://img.shields.io/badge/Windows%20Client-OWBM--DeaskTop-3B82F6?style=flat-square)](https://github.com/kcro227/OWBM-DeaskTop)
[![Client Releases](https://img.shields.io/github/v/release/kcro227/OWBM-DeaskTop?label=Client%20Release&style=flat-square&color=22C55E)](https://github.com/kcro227/OWBM-DeaskTop/releases)
[![Rust](https://img.shields.io/badge/Rust-Workspace%20(5%20crates)-DEA584?style=flat-square)]()

---

## 配套桌面客户端

本项目为 **WSL / Linux 服务端与命令行部分**；如果你希望在 Windows 上使用图形化工作台（VS Code 双栏布局、可视化 Kconfig 配置树、实时彩色日志、多标签 WSL 终端与路由器直连安全刷机），请前往配套客户端仓库：

- **客户端源码仓库**：<https://github.com/kcro227/OWBM-DeaskTop>
- **客户端预编译下载（Releases）**：<https://github.com/kcro227/OWBM-DeaskTop/releases>

```text
┌──────────────────────────────────────────────────────────┐
│  Windows 桌面客户端  OWBM-DeaskTop (.NET 11 / Avalonia)   │
│  https://github.com/kcro227/OWBM-DeaskTop                │
└───────────┬──────────────────────────────────┬───────────┘
            │ HTTP REST + WebSocket            │ SSH (SFTP / SCP / Pipe)
            │ 127.0.0.1:27410 + Bearer Token   │ DPAPI 加密直连局域网 IP
            ▼                                  ▼
┌───────────────────────────────┐   ┌──────────────────────┐
│  WSL / Linux 服务端 (本仓库)   │   │  OpenWrt / Immortal  │
│  · owbmd  守护服务 (REST/WS/PTY)│   │  路由器 (Dropbear)   │
│  · owbm   终端 CLI (共享锁互斥) │   └──────────────────────┘
│  · owbm-core 核心构建/Kconfig  │
└───────────────────────────────┘
```

---

## 核心特性

- **双入口统一内核（`owbmd` + `owbm`）**：
  - `owbmd`：轻量 Rust 守护进程（Axum HTTP REST + WebSocket 日志流 + 登录态交互式 PTY + 内存态 Kconfig 会话），供 Windows 客户端或远端连接。
  - `owbm`：零服务依赖的原生终端 CLI，完整保留终端日常交互命令与 `make menuconfig` 原生 TTY 体验。
  - 二者通过 `.owbm/workspace.lock` 文件锁协同：终端手动执行 `./owbm build` 时，`owbmd` 自动进入“外部构建保护模式”，桌面端只读防护并实时尾随日志输出。
- **多源码目标 & 110+ 硬件平台配置存档**：
  - 支持在 `targets/` 下维护多套 OpenWrt / ImmortalWrt 源码目标与任意数量硬件平台的 `.config` 存档，切换前自动检测脏配置（支持保存或放弃），支持配置导出/导入备份。
- **完整登录交互环境热加载与 PATH 自动清洗（`shell_env`）**：
  - 服务端启动与执行构建阶段前自动热加载用户登录交互式 Shell 环境（`~/.bashrc` / `~/.profile` / `scripts/env.sh`，基于文件 `mtime` 缓存），自动过滤含空格或相对路径的 Windows `PATH` 条目（根治 OpenWrt `rules.mk` 的 `find: The relative path ...` 报错），并注入安全终端色彩环境变量。
- **自定义包源、清单与自动化流水线**：
  - 统一管理 `packages/feeds.config`、平台 `packagelist.txt`、源码 `package/custom/` 已安装包、`targets/<target>/custom/` 自定义脚本及多步骤构建流水线（支持 `PreBuild` / `PostBuild` 钩子）。
- **日志零残留临时缓冲（Spool + ACK）**：
  - 服务端仅在 `.owbm/spool/<run_id>/` 暂存运行期日志，客户端归档到 Windows 本地并发送 ACK 后服务端立即清理，避免 WSL 虚拟磁盘膨胀。
- **原子化热发布脚本**：
  - `scripts/build.sh` 采用 `install` + `mv -f` 原子替换二进制，即使 `owbmd` 正在运行也可安全覆盖升级，杜绝 `Text file busy`。

---

## 目录结构

```text
/home/ikun/openwrt/
├── owbm / owbmd               # 编译生成的 CLI 与守护服务二进制（已 gitignore）
├── owd                        # 快捷包装脚本（如 owd daemon）
├── scripts/
│   ├── build.sh               # 编译并原子安装 owbm / owbmd
│   ├── env.sh                 # 将工作区加入 PATH 并加载 Bash 补全
│   ├── completion.bash        # Bash 自动补全脚本
│   └── owbm/                  # 5-crate Rust Workspace
│       ├── crates/
│       │   ├── owbm-protocol/ # 跨语言 REST / WS / Kconfig / 包 / 流水线 DTO
│       │   ├── owbm-core/     # 构建引擎、Kconfig 解析器、shell_env、锁、日志缓冲、流水线
│       │   ├── owbmd/         # Axum HTTP + WS + PTY 守护进程
│       │   ├── owbm-cli/      # 终端命令行工具
│       │   └── xtask-schema/  # OpenAPI 3.1 与 WS Event JSON Schema 导出器
│       └── protocol/          # 自动生成的 openapi.json & ws-events.schema.json
├── targets/                   # 源码目标定义、各平台 .config 存档与自定义脚本
├── packages/                  # 自定义软件源 feeds.config 与本地仓库缓存
├── srcs/                      # 实际拉取的 OpenWrt / ImmortalWrt 源码目录
└── docs/                      # 架构与使用说明文档（docs/owbm-gui.md）
```

---

## 快速开始

### 1. 编译安装服务端（WSL / Linux）

环境要求：Rust 稳定版工具链（`cargo` / `rustc`）及常规 OpenWrt 编译依赖。

```bash
git clone -b rust https://github.com/kcro227/OpenWRT-BuildManger.git /home/ikun/openwrt
cd /home/ikun/openwrt

# 编译 Release 版本并原子安装 ./owbm 与 ./owbmd
bash scripts/build.sh release

# 可选：在 ~/.bashrc 中加载环境变量与 Bash Tab 补全
source /home/ikun/openwrt/scripts/env.sh
```

### 2. 配合 Windows 桌面客户端使用（推荐）

直接从 [**OWBM-DeaskTop Releases**](https://github.com/kcro227/OWBM-DeaskTop/releases) 下载 `owbm-desktop-vX.Y.Z-win-x64-standalone.exe` 并双击启动：

- **本机 WSL 模式**：客户端会自动检测 `127.0.0.1:27410`，若 `owbmd` 未运行则静默通过 `wsl.exe` 拉起托管实例并自动读取 `0600` Bearer Token，全程零手动配置；空闲超时后自动优雅退出。
- **远端 Linux / 常驻模式**：可在 Linux 侧手动常驻运行 `owbmd`，客户端通过 SSH 端口转发连接：

```bash
# Linux 构建机侧常驻启动
./owbmd --root /home/ikun/openwrt --bind 127.0.0.1 --port 27410
# 或：
./owd daemon

# Windows 侧建立 SSH 本地端口转发
ssh -L 27410:127.0.0.1:27410 user@build-server
```

> 安全说明：除 `GET /api/v1/health` 外所有接口强制校验 `Authorization: Bearer <token>`（Token 存储于 `~/.config/owbm/tokens/<workspace_hash>.token`，权限 `0600`），并校验 `Host` 白名单且拒绝携带浏览器 `Origin` 头的请求。

---

## 常用终端 CLI 命令（`./owbm`）

```bash
./owbm list                         # 列出全部源码目标，标记当前目标
./owbm select                       # 交互式选择源码目标与硬件平台
./owbm status                       # 查看当前目标、平台、Git 与配置存档状态
./owbm target list mediatek         # 按关键字筛选 OpenWrt 硬件平台
./owbm target list -a --plain       # 仅列出已存档平台
./owbm target use mediatek/filogic  # 切换硬件平台（默认保护未存档修改）
./owbm target config                # 在当前终端运行原生 make menuconfig
./owbm target save                  # 将源码 .config 保存至当前平台存档
./owbm build -j$(nproc)             # 带共享锁与自动日志滚动清理的编译
./owbm logs -n 3                    # 查看最近 3 次 CLI 构建日志
./owbm run git status -sb           # 在当前源码目录中直接执行命令
```

---

## 开发测试与协议同步

```bash
cd /home/ikun/openwrt/scripts/owbm

# 运行全部 Rust 单元测试与 CLI 集成测试
cargo test --workspace

# 导出最新 OpenAPI 3.1 与 WebSocket Schema（供客户端 scripts/sync-protocol.ps1 同步）
cargo run -p xtask-schema
```

更多详细说明请参阅 [docs/owbm-gui.md](docs/owbm-gui.md)。
