# owbm 构建日志与 WSLg 桌面界面 使用说明

## 构建日志

- ./owbm build <make 参数> 每次都会自动生成 logs/build/<id>/{build.log,meta.json}，并在终端打印日志路径。
- ./owbm logs [--limit N] [--json] 列出最近的构建日志。
- owd log [行数] 优先显示最近一次 logs/build 的 build.log。
- meta.json 记录 argv、owbm/owrt target、dirty_before、.config sha256、源码 git branch/HEAD/dirty 数、退出码、耗时等调试信息。
- 已有 owbm build 进程时，owbm build 会拒绝再启动一个（避免并发互踩）。

## 桌面 GUI（WSLg，Rust eframe/egui）

    cd /home/ikun/openwrt
    ./owbm gui        # 打开 WSLg 的 egui 原生窗口
    owd gui           # 等价入口

GUI 由 Rust 的 eframe 0.32 + egui 0.32 实现（glow/OpenGL 渲染），编进 owbm 二进制，不需要 python3。
启动时自动去掉 WAYLAND_DISPLAY 走 WSLg 的 X11（WSLg Wayland 下 glutin 找不到 GL config）。
中文字体用 /usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf。

页签（左侧导航）：概览 / Target / 配置 / 构建 / 日志 / 软件包。

- 概览：卡片式状态（owbm target、OpenWrt target、dirty、固件、git、源码目录）+ 配置/编译/拉取更新源码/保存存档按钮。
- Target：OpenWrt target 列表（当前/有存档标记）、切换（dirty 时弹保存/丢弃/取消）、载入存档、保存存档。
- 配置：menuconfig 风格。按 Kconfig 菜单层级（根目录/上一级/面包屑/子菜单）浏览条目；bool 勾选、tristate 循环 n→m→y、string/int 在详情区编辑；可跨菜单搜索 prompt 或符号；详情区显示 symbol/type/default/depends/help。
- 构建：填 make 参数（默认 -j<nproc> V=s），开始/停止，实时看输出。
- 日志：浏览历史 build.log 与 meta。
- 软件包：查看/编辑当前 target 的 packagelist.txt，执行 sync 检查。

自检：OWBM_GUI_SELFTEST=1 ./owbm gui 会在 1.2 秒后自动关闭窗口，退出码 0。


## 界面布局改版（2026-12-17）

现代设置类布局：顶部状态栏（目标面包屑 + 已保存/构建中 + 刷新）、左侧 190px 导航、卡片化内容区、底部状态栏。
配置页为 menuconfig 式单列表：面包屑 + 子菜单 + 带状态标识的条目（[x]/[ ]、<*>/<M>/< >、字符串值）+ 下方详情/help 面板，铺满可用高度。
