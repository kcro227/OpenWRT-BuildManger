# owbm 命令行、守护服务（owbmd）与 Windows 桌面客户端（owbm-desktop）

`owbm` 现已采用 **C/S（客户端-服务端）架构**：
- **WSL / Linux 服务端**（`/home/ikun/openwrt/scripts/owbm` Rust Workspace）：
  - `owbm`：零服务依赖的原生终端 CLI，直接调用 `owbm-core`，完整保留全部终端子命令与原生 TTY 体验。
  - `owbmd`：轻量 HTTP/JSON REST + WebSocket + PTY 守护服务，供 Windows 客户端或远端客户端连接；已彻底移除旧版 WSLg `eframe`/`egui` 图形依赖。
- **Windows 桌面客户端**（独立仓库 `owbm-desktop`，`.NET 11 + Avalonia UI 12 + FluentAvalonia 3`）：
  - VS Code 经典双栏桌面工作台（48px 活动栏 + 可拖动吸附折叠主侧栏），支持自动经 `wsl.exe` 拉起本机 `owbmd` 或连接远端 Linux 构建机。

## 编译服务端

```bash
cd /home/ikun/openwrt
bash scripts/build.sh release
```

编译产物会安装至 `/home/ikun/openwrt/owbm` 与 `/home/ikun/openwrt/owbmd`。运行 `source scripts/env.sh` 可在当前 Bash 会话中启用 `owbm` 和 Tab 补全。

## 日常终端 CLI 命令（`./owbm`）

```bash
./owbm list                         # 查看源码目标，标记当前目标
./owbm select                       # 交互选择源码和硬件平台
./owbm status                       # 查看配置、存档及固件
./owbm target list mediatek         # 按名称片段筛选平台
./owbm target list -a --plain       # 每行一个已存档平台
./owbm target use mediatek/filogic  # 切换平台，默认保护未保存的修改
./owbm target config                # 在终端运行 menuconfig
./owbm target save                  # 保存源码树中的 .config
./owbm build -j$(nproc)             # 带共享文件锁与自动滚动日志清理（默认保留 3 次）的终端编译
./owbm logs -n 3                    # 最近三次构建
./owbm run git status -sb           # 在当前源码目录直接运行程序
```

- 终端运行 `./owbm build` 时会自动获取 `.owbm/workspace.lock` 独占写锁；若 Windows `owbm-desktop` 在线，`owbmd` 会自动感知“外部构建中”，将界面写操作置为只读保护并实时尾随 CLI 日志推送到底部抽屉。
- CLI 构建日志默认自动清理，仅保留最近 3 次（可通过环境变量 `OWBM_CLI_LOG_KEEP` 调整）。

## 守护服务（`./owbmd`）

### 自动托管模式（本机 WSL 推荐）

打开 Windows 客户端 `owbm-desktop.exe` 时，客户端会自动探测 `127.0.0.1:27410`；若服务未启动，自动通过隐藏的 `wsl.exe` 进程拉起：

```bash
./owbmd --root /home/ikun/openwrt --bind 127.0.0.1 --port 27410 --managed-by-client --idle-timeout 300
```

并自动读取 `0600` 权限的 256-bit 随机 Bearer Token（位于 `~/.config/owbm/tokens/<workspace_hash>.token`），全程免手工配置。客户端断开且无运行中任务/PTY 终端后，托管实例会在空闲超时后自动优雅退出。

### 手动 / 远端 Linux / systemd 常驻模式

```bash
./owbmd --root /home/ikun/openwrt --bind 127.0.0.1 --port 27410
# 或通过 owd daemon
owd daemon
```

- 不带 `--managed-by-client` 启动的 `owbmd` **不会**因客户端断开或空闲而自动退出。
- 连接远端 Linux 构建机时，推荐保持 `--bind 127.0.0.1` 并通过 SSH 端口转发访问：

```powershell
ssh -L 27410:127.0.0.1:27410 user@build-serve
```

- 安全防护：除 `GET /api/v1/health` 外所有 REST/WS 接口强制要求 `Authorization: Bearer <token>`，并校验 `Host` 白名单且拒绝携带浏览器 `Origin` 头的请求以防本机 CSRF / DNS Rebinding。

## 日志零残留策略

- `owbmd` 执行构建、流水线、脚本或包源同步时，仅将日志暂存在 `.owbm/spool/<run_id>/` 用于实时 WS 推送与断线续传。
- Windows 客户端将完整日志永久归档到本地 `%LocalAppData%\owbm-desktop\logs\` 后，自动调用 `POST /api/v1/logs/{run_id}/ack`，服务端收到 ACK 后**立即删除**该临时缓冲目录。
- 未被取走的临时缓冲受严格 FIFO 配额限制（默认最多保留 3 次、总计上限 50 MiB、单次上限 100 MiB），避免 WSL `ext4.vhdx` 磁盘膨胀。

## Windows 桌面客户端核心模块（`owbm-desktop`）

- **工作台概览**：当前源码目标/平台、Git/dirty 状态、五阶段就绪指示、实时 WSL 宿主机资源监控（CPU/RAM/Swap/ZRAM/磁盘）与快捷入口。
- **源码与平台**：`targets/` 全生命周期新建/切换/删除/导出/导入，OpenWrt 硬件平台搜索、脏配置保护切换与存档载入。
- **Kconfig 配置工作室**：服务端托管完整 Rust `KconfigEngine` 会话，三栏原生视图（菜单树 | 选项列表 `-*-`/`-M-`/`(•)` | 符号详情与 `Selected by` 反向依赖一键跳转），支持 `conf --olddefconfig` 规范同步与快捷键（`/` 搜索、`Space` 切换、`Ctrl+S` 存档）。
- **五阶段构建与流水线**：源码/Feeds/配置/Download/编译五阶段操作栏与 PreBuild / PostBuild 钩子；自定义脚本编辑与多步骤可视化流水线编排及模板导入。
- **软件包中心**：自定义包源（`git ls-remote` 查更新/同步/原文编辑）、平台 `packagelist.txt` 可视化与原文双视图 + 缺包检查、源码 `package/custom/` 已安装包过期提示与覆盖重装。
- **日志与固件 + 底部多标签 PTY 终端**：本地历史日志检索/级别筛选/错误行跳转、Explorer 打开 WSL 固件目录与复制到 Windows；底部常驻实时日志抽屉与多标签交互式 PTY 终端（支持 `vim`/`htop`/`make menuconfig`）。
- **路由器 SSH 安全部署**：Windows 客户端直接经 `SSH.NET` + DPAPI 凭据连接局域网路由器 IP，执行机型与 `/tmp` 空间预检、SFTP / SCP / 通用 SSH 管道三层自动回退进度上传、远端 `sha256sum` 强校验（不符自动删远端文件）、`sysupgrade -T` 干跑验证、二次确认刷机及重启恢复自动探活。

## 跨语言协议契约

```bash
cd /home/ikun/openwrt/scripts/owbm
cargo run -p xtask-schema
```

导出 `protocol/openapi.json`（OpenAPI 3.1）与 `protocol/ws-events.schema.json`，供 Windows 端 `scripts/sync-protocol.ps1` 同步校验。
