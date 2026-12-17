use anyhow::{Context, Result};
use std::process::Command;

pub fn run() -> Result<()> {
    let root = std::env::current_dir().context("无法获取当前工作目录")?;
    if !root.join(".config").is_file() {
        anyhow::bail!(
            "当前目录 {} 没有 .config，请在 /home/ikun/openwrt 下运行 owbm gui",
            root.display()
        );
    }
    let script = root.join("scripts").join("owbm").join("gui.py");
    if !script.is_file() {
        anyhow::bail!("未找到 GUI 脚本: {}", script.display());
    }
    let status = Command::new("python3")
        .arg(&script)
        .arg(&root)
        .status()
        .context("启动 python3 失败（需要 python3 + PyGObject GTK3）")?;
    if !status.success() {
        anyhow::bail!("GUI 进程退出: {:?}", status);
    }
    Ok(())
}
