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


## 配置页三栏界面（2026-12-17）

- 暗色 token：底色 #0B0F14、侧栏 #0F141B、面板 #141A22；accent #38BDF8、success #34D399、warn #FBBF24、danger #F87171。
- 侧栏 214px，分 WORKSPACE / BUILD 两组，线性图标 + 选中左侧 accent 条。
- 配置页三栏布局：Kconfig 列表 + 330px Inspector 详情栏（未选中时显示键帽式快捷键速查）。
- Kconfig 层级按源文件声明顺序（menu / choice / config 混合）；菜单行左对齐，当前 choice 值显示为胶囊，右端 › 箭头；depends/if 条件按当前 .config 求值过滤不可见项。
- 配置行使用自绘圆角 checkbox（tristate 三态方块）、右侧 monospace CONFIG 胶囊；顶部搜索框 + 仅已修改/仅已启用 chips + 主次按钮（保存到存档 / 刷新 / 重新解析 Kconfig）。
