# owbm 构建日志与 WSLg 桌面界面 使用说明

## 构建日志

- ./owbm build <make 参数> 每次都会自动生成 logs/build/<id>/{build.log,meta.json}，并在终端打印日志路径。
- ./owbm logs [--limit N] [--json] 列出最近的构建日志。
- owd log [行数] 优先显示最近一次 logs/build 的 build.log。
- meta.json 记录 argv、owbm/owrt target、dirty_before、.config sha256、源码 git branch/HEAD/dirty 数、退出码、耗时等调试信息。
- 已有 owbm build 进程时，owbm build 会拒绝再启动一个（避免并发互踩）。

## 桌面 GUI（WSLg）

    cd /home/ikun/openwrt
    ./owbm gui        # 打开 WSLg 的 GTK3 原生窗口
    owd gui           # 等价入口

依赖：python3 + PyGObject（python3-gi、gir1.2-gtk-3.0）。本机已通过 apt 安装。
窗口走 WSLg 的 DISPLAY=:0 / WAYLAND_DISPLAY=wayland-0，不需要浏览器、不起 HTTP 服务。

页签：概览 / Target / 配置 / 构建 / 日志 / 软件包。

- 概览：状态卡片（owbm target、OpenWrt target、dirty、固件、git）+ 配置/编译/拉取更新源码/保存存档按钮。
- Target：OpenWrt target 列表（当前/有存档标记）、切换（dirty 时弹保存/丢弃/取消）、切换并载入存档、保存存档。
- 配置：搜索 CONFIG_ 项，y/m/n 切换或改值写回 srcs/<owbm>/.config，再点「保存到存档」。
- 构建：填 make 参数（默认 -j<nproc> V=s），开始/停止，实时看输出。
- 日志：浏览历史 build.log 与 meta。
- 软件包：查看/编辑当前 target 的 packagelist.txt，执行 sync 检查。
