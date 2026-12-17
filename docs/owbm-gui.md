# owbm 构建日志与 GUI 使用说明

## 构建日志

- ./owbm build <make 参数> 每次都会自动生成 logs/build/<id>/{build.log,meta.json}，并在终端打印日志路径。
- ./owbm logs [--limit N] [--json] 列出最近的构建日志。
- owd log [行数] 优先显示最近一次 logs/build 的 build.log。
- meta.json 记录 argv、owbm/owrt target、dirty_before、.config sha256、源码 git branch/HEAD/dirty 数、退出码、耗时等调试信息。
- 已有 owbm build 进程时，owbm build 会拒绝再启动一个（避免并发互踩）。

## GUI

    cd /home/ikun/openwrt
    ./owbm gui              # 默认 127.0.0.1:8787
    ./owbm gui --port 8788
    owd gui                 # 等价入口

浏览器打开终端输出的地址（Windows 浏览器可直接访问 localhost）。

功能页签：概览 / Target / 配置 / 构建 / 日志 / 软件包。

- Target：OpenWrt target 列表（当前/有存档标记）、切换（dirty 时询问保存/丢弃/取消）、载入存档、保存存档。
- 配置：搜索 CONFIG_ 项，y/m/n 切换或改值；改动写回 srcs/<owbm>/.config，点「保存到存档」落盘。
- 构建：填 make 参数（默认 -j<nproc> V=s），启动/停止，实时看日志。
- 日志：浏览历史 build.log 与 meta。
- 软件包：查看/编辑当前 target 的 packagelist.txt，执行 sync 检查。
