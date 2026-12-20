use anyhow::{Context, Result};
use colored::*;
use dialoguer::{theme::ColorfulTheme, Confirm, Select};
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use owbm_core::build_log;
use owbm_core::config;
use owbm_core::constants::{
    CONFIG_FILE, CONFIG_SRC_KEY, CONFIG_TARGET_KEY, INTERRUPTED, PACKAGES_DIR, SRCS_DIR,
    SourceConfig, TARGETS_DIR,
};
use owbm_core::lock::{acquire_write_lock, now_epoch_secs, LockOwner, WorkspaceLockMeta};
use owbm_core::owrt::{archive_config, archive_packagelist, fmt_utc, scan_owrt_targets, OwrtTarget};
use owbm_core::packages;
use owbm_core::status as core_status;
use owbm_core::targets::{self, SwitchDecision, SwitchOutcome};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crate::StatusFormat;

fn cwd() -> Result<PathBuf> {
    env::current_dir().context("无法获取当前工作目录")
}

fn ask_decision() -> Result<SwitchDecision> {
    let items = ["保存当前配置后继续", "放弃当前修改并继续", "取消"];
    let sel = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("源码 .config 与存档不一致，请选择如何处理当前修改")
        .items(&items)
        .default(0)
        .interact()
        .context("交互式选择失败")?;
    Ok(match sel {
        0 => SwitchDecision::Save,
        1 => SwitchDecision::Discard,
        _ => SwitchDecision::Cancel,
    })
}

fn print_migration_report(report: &config::MigrationReport) {
    if let Some(leg) = &report.legacy_config {
        println!(
            "{}",
            format!("{} 在旧位置未收编，如需使用请手工移至目标存档目录", leg.display()).yellow()
        );
    }
    if let Some(t) = &report.detected {
        println!("{}", format!("已识别当前 OpenWrt target: {}", t.id()).green());
    }
    if report.seeded_packagelist {
        println!("{}", "已把 packagelist.txt 复制到该 target 目录。".green());
    }
    if let Some(bak) = &report.backup {
        println!("{}", format!("迁移前已备份根 .config 到 {}", bak.display()).green());
    }
    if report.stripped > 0 {
        println!(
            "{}",
            format!(
                "已从根 .config 移除 {} 条 CONFIG_PACKAGE_*（包集合已迁移到 per-target packagelist）。",
                report.stripped
            )
            .yellow()
        );
    }
}

pub fn list_targets() -> Result<()> {
    let root = cwd()?;
    let path = root.join(TARGETS_DIR);
    config::ensure_dir_exists(&path)?;
    let targets = config::read_targets(&path)?;
    if targets.is_empty() {
        println!("{}", "没有找到任何目标。".yellow());
    } else {
        let current = config::read_current_target(&root.join(CONFIG_FILE))?;
        println!("{}", "源码目标（用 owbm select 选择）".cyan());
        for target in targets {
            let mark = if current.as_deref() == Some(&target) {
                " [当前]"
            } else {
                ""
            };
            println!("  {}{}", target.green(), mark.cyan());
        }
    }
    Ok(())
}

pub fn select_interactive() -> Result<()> {
    let root = cwd()?;
    let targets_path = root.join(TARGETS_DIR);
    config::ensure_dir_exists(&targets_path)?;
    let owbm_targets = config::read_targets(&targets_path)?;
    if owbm_targets.is_empty() {
        anyhow::bail!("没有可用的源码目标，请先运行 owbm target add <名称>。");
    }

    let config_path = root.join(CONFIG_FILE);
    let current_target = config::read_current_target(&config_path)?;
    let default_index = current_target
        .as_ref()
        .and_then(|cur| owbm_targets.iter().position(|t| t == cur))
        .unwrap_or(0);

    let selection = Select::with_theme(&ColorfulTheme::default())
        .with_prompt(format!(
            "请选择源码目标（当前为 {}）",
            current_target.as_deref().unwrap_or("无")
        ))
        .default(default_index)
        .items(&owbm_targets)
        .interact()
        .context("交互式选择目标失败")?;

    let owbm = owbm_targets[selection].clone();
    let owbm_changed = current_target.as_deref() != Some(owbm.as_str());
    config::update_config_at(&root, CONFIG_TARGET_KEY, &owbm)?;
    if owbm_changed && config::clear_owrt_target_in(&config_path)? {
        println!(
            "{}",
            "owbm 目标已变更，已清空 CONFIG_OWRT_TARGET，稍后按新源码树的 .config 重新识别。"
                .yellow()
        );
    }

    let src_dir = root.join(SRCS_DIR).join(&owbm);
    if !src_dir.is_dir() {
        anyhow::bail!("源码目录 {} 不存在，请先运行 owbm target init", src_dir.display());
    }
    let known = scan_owrt_targets(&src_dir)?;
    if known.is_empty() {
        anyhow::bail!("{} 里扫不到任何 OpenWrt target", src_dir.display());
    }

    let report = config::migrate_owrt_state(&root, &owbm, &known)?;
    print_migration_report(&report);

    let current_owrt = config::get_current_owrt_target_at(&root)?;
    let rows = targets::list_rows_at(&targets_path, &owbm, &known, current_owrt.as_ref());
    let labels: Vec<String> = rows
        .iter()
        .map(|(id, archived, cur)| {
            format!(
                "{}{}{}",
                id,
                if *cur { " [当前]" } else { "" },
                if *archived { " [有存档]" } else { " [无存档]" }
            )
        })
        .collect();
    let owrt_index = current_owrt
        .as_ref()
        .and_then(|c| known.iter().position(|t| t == c))
        .unwrap_or(0);
    let sel2 = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("请选择 OpenWrt 硬件平台")
        .default(owrt_index)
        .items(&labels)
        .interact()
        .context("交互式选择 OpenWrt target 失败")?;
    let target = known[sel2].clone();

    let (_, dirty) = targets::eval_switch_state(&root, &owbm, &target)?;
    let decision = if dirty { Some(ask_decision()?) } else { None };
    print_switch_outcome(&target, targets::switch_to_at(&root, &owbm, &target, decision)?);
    Ok(())
}

fn print_switch_outcome(target: &OwrtTarget, outcome: SwitchOutcome) {
    match outcome {
        SwitchOutcome::Switched => {
            println!("{}", format!("已切换到 {} 并载入存档。", target.id()).green())
        }
        SwitchOutcome::BackedUp(p) => println!(
            "{}",
            format!(
                "已切换到 {}；原 .config 备份为 {}，menuconfig 后请执行 owbm target save。",
                target.id(),
                p.display()
            )
            .yellow()
        ),
        SwitchOutcome::NoArchive => println!(
            "{}",
            format!(
                "已切换到 {}；该 target 还没有存档，menuconfig 后请执行 owbm target save。",
                target.id()
            )
            .yellow()
        ),
        SwitchOutcome::Cancelled => println!("{}", "已取消切换。".yellow()),
    }
}

pub fn target_add(name: &str) -> Result<()> {
    let root = cwd()?;
    let target_dir = targets::target_add_at(&root, name, None)?;
    println!("{}", format!("已创建新目标: {}", name.trim()).green());
    println!(
        "{}",
        format!("请编辑 {} 里的 source.json 和 packagelist.txt", target_dir.display()).cyan()
    );
    Ok(())
}

pub fn target_remove(name: &str) -> Result<()> {
    let root = cwd()?;
    println!("{}", format!("正在删除目标 '{}' ...", name.trim()).yellow());
    let cleared = targets::target_remove_at(&root, name, true)?;
    if cleared {
        println!("{}", "当前目标已从 .config 中移除。".yellow());
    }
    println!("{}", format!("已删除目标: {}", name.trim()).green());
    Ok(())
}

pub fn export_targets(output: &str) -> Result<()> {
    let root = cwd()?;
    let (resolved, manifest) = owbm_core::backup::export_backup_at(&root, output)?;
    println!(
        "{}",
        format!(
            "已导出 {} 个源码目标配置到 {}",
            manifest.targets.len(),
            resolved.display()
        )
        .green()
    );
    Ok(())
}

pub fn import_targets_ex(
    input: &str,
    targets_filter: &[String],
    skip_feeds: bool,
    merge_feeds: bool,
    conflict: &str,
    dry_run: bool,
) -> Result<()> {
    let root = cwd()?;
    if dry_run {
        let prev = owbm_core::backup::preview_import_from_path(&root, input)?;
        println!(
            "{}",
            format!(
                "备份预览 [{}] {} (manifest v{})",
                prev.source_kind, prev.resolved_path, prev.version
            )
            .cyan()
        );
        println!(
            "  feeds.config: {} 个包源（新增 {} 个，与本地{}）",
            prev.feeds_count,
            prev.new_feeds_count,
            if prev.feeds_differs { "存在差异" } else { "一致" }
        );
        for t in &prev.targets {
            let status = if t.exists_locally { "已存在(冲突)" } else { "新目标" };
            println!(
                "  - {} [{}] | 存档平台: {} | 脚本: {} | 补丁: {}",
                t.name,
                status,
                if t.archived_platforms.is_empty() {
                    "无".to_string()
                } else {
                    t.archived_platforms.join(", ")
                },
                t.custom_scripts.len(),
                t.patch_count
            );
        }
        return Ok(());
    }

    let target_conflict = match conflict.trim().to_ascii_lowercase().as_str() {
        "overwrite" => owbm_core::backup::TargetConflictMode::Overwrite,
        "merge" => owbm_core::backup::TargetConflictMode::Merge,
        "skip" => owbm_core::backup::TargetConflictMode::Skip,
        other => anyhow::bail!("无效的 --conflict 参数 '{}'（可选：overwrite | merge | skip）", other),
    };
    let opts = owbm_core::backup::ImportOptions {
        targets: if targets_filter.is_empty() {
            None
        } else {
            Some(targets_filter.to_vec())
        },
        import_feeds: !skip_feeds,
        feeds_mode: if merge_feeds {
            owbm_core::backup::FeedsConflictMode::Merge
        } else {
            owbm_core::backup::FeedsConflictMode::Overwrite
        },
        target_conflict,
        select_target: None,
    };
    let summary = owbm_core::backup::import_backup_with_options(&root, input, &opts)?;
    println!("{}", summary.message.green());
    Ok(())
}

pub fn target_init() -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;
    println!("{}", format!("当前目标: {}", target).cyan());

    let target_dir = root.join(TARGETS_DIR).join(&target);
    if !target_dir.exists() {
        anyhow::bail!("目标目录 '{}' 不存在", target_dir.display());
    }

    let source_config = match targets::read_source_config_at(&root, &target)? {
        Some(cfg) => cfg,
        None => {
            let tpl = SourceConfig {
                url: "https://github.com/example/repo.git".to_string(),
                revision: "main".to_string(),
            };
            targets::write_source_config_at(&root, &target, &tpl)?;
            println!(
                "{}",
                format!("模板已创建: {}", target_dir.join("source.json").display()).green()
            );
            println!(
                "{}",
                "请编辑该文件，填入正确的 URL 和 revision，然后再次运行 owbm target init".cyan()
            );
            return Ok(());
        }
    };

    let src_value = format!("{};{}", source_config.url, source_config.revision);
    config::update_config_at(&root, CONFIG_SRC_KEY, &src_value)?;

    let src_dir = root.join(SRCS_DIR).join(&target);
    if src_dir.exists() {
        let confirm = Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(format!("目录 '{}' 已存在，是否删除并重新克隆？", src_dir.display()))
            .interact()?;
        if confirm {
            fs::remove_dir_all(&src_dir)?;
        } else {
            println!("{}", "取消下载。".yellow());
            return Ok(());
        }
    }
    if let Some(parent) = src_dir.parent() {
        fs::create_dir_all(parent)?;
    }

    println!(
        "{}",
        format!(
            "正在浅克隆 {} (分支/标签: {}) 到 {}...",
            source_config.url,
            source_config.revision,
            src_dir.display()
        )
        .cyan()
    );
    let st = Command::new("git")
        .args([
            "clone",
            "--depth",
            "1",
            "--branch",
            &source_config.revision,
            &source_config.url,
        ])
        .arg(&src_dir)
        .status()?;
    if !st.success() {
        anyhow::bail!("git clone --branch {} 失败", source_config.revision);
    }
    println!("{}", "源码下载完成。".green());
    if let Some(msg) = owbm_core::build::apply_archive_after_clone(&root, &target)? {
        println!("{}", msg.green());
    }
    Ok(())
}

pub fn target_update() -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;
    let src_dir = root.join(SRCS_DIR).join(&target);
    if !src_dir.exists() {
        anyhow::bail!("源码目录 '{}' 不存在，请先运行 owbm target init", src_dir.display());
    }
    println!("{}", format!("正在更新 {} 的源码...", target).cyan());
    let output = Command::new("git")
        .arg("-C")
        .arg(&src_dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .context("获取 git 当前分支名失败")?;
    let current_branch = String::from_utf8_lossy(&output.stdout).trim().to_string();

    let status = Command::new("git")
        .arg("-C")
        .arg(&src_dir)
        .args(["pull", "--ff-only"])
        .status()
        .context("执行 git pull 失败")?;
    if status.success() {
        println!("{}", "源码更新完成。".green());
        return Ok(());
    }

    println!("{}", "git pull 失败，可能因为本地有未提交的更改或存在冲突。".yellow());
    let items = [
        "储藏本地更改后重试 (git stash + pull)",
        "强制拉取并丢弃本地更改 (git reset --hard)",
        "取消更新",
    ];
    let selection = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("请选择处理方式")
        .items(&items)
        .default(0)
        .interact()
        .context("交互式选择失败")?;
    match selection {
        0 => {
            if !Command::new("git").arg("-C").arg(&src_dir).arg("stash").status()?.success() {
                anyhow::bail!("git stash 失败");
            }
            if !Command::new("git")
                .arg("-C")
                .arg(&src_dir)
                .args(["pull", "--ff-only"])
                .status()?
                .success()
            {
                anyhow::bail!("储藏后 git pull 仍然失败");
            }
            if Confirm::with_theme(&ColorfulTheme::default())
                .with_prompt("拉取成功。是否恢复之前储藏的本地更改？")
                .default(true)
                .interact()?
            {
                let _ = Command::new("git")
                    .arg("-C")
                    .arg(&src_dir)
                    .args(["stash", "pop"])
                    .status();
            }
            println!("{}", "源码更新完成。".green());
        }
        1 => {
            if !Command::new("git")
                .arg("-C")
                .arg(&src_dir)
                .args(["fetch", "origin"])
                .status()?
                .success()
            {
                anyhow::bail!("git fetch origin 失败");
            }
            if !Command::new("git")
                .arg("-C")
                .arg(&src_dir)
                .args(["reset", "--hard", &format!("origin/{current_branch}")])
                .status()?
                .success()
            {
                anyhow::bail!("git reset --hard 失败");
            }
            println!("{}", "强制拉取完成。".green());
        }
        _ => println!("{}", "已取消更新。".yellow()),
    }
    Ok(())
}

pub fn target_make(goal: &str, mut extra_args: Vec<String>) -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;
    extra_args.insert(0, goal.to_owned());
    let src_dir = root.join(SRCS_DIR).join(&target);
    if !src_dir.exists() {
        anyhow::bail!("源码目录 '{}' 不存在，请先运行 owbm target init", src_dir.display());
    }
    let mut cmd = Command::new("make");
    owbm_core::shell_env::apply_sanitized_current_path(&mut cmd, Some(&root));
    cmd.arg("-C").arg(&src_dir).args(&extra_args);
    println!("{}", format!("执行命令: {:?}", cmd).cyan());
    let mut child = cmd.spawn().context("启动 make 子进程失败")?;
    let pid = child.id() as i32;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    anyhow::bail!("make 命令执行失败");
                }
                return Ok(());
            }
            Ok(None) => {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    println!("{}", "收到中断信号，正在终止 make...".yellow());
                    let _ = kill(Pid::from_raw(pid), Signal::SIGINT);
                    let _ = child.wait();
                    anyhow::bail!("make 命令被中断");
                }
                thread::sleep(Duration::from_millis(100));
            }
            Err(e) => anyhow::bail!("等待子进程失败: {e}"),
        }
    }
}

pub fn target_feed() -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;
    let src_dir = root.join(SRCS_DIR).join(&target);
    if !src_dir.join("scripts").exists() {
        anyhow::bail!("源码或 scripts 目录不存在，请先运行 owbm target init");
    }
    println!("{}", "正在更新 feeds...".cyan());
    let mut feed_upd = Command::new("./scripts/feeds");
    owbm_core::shell_env::apply_sanitized_current_path(&mut feed_upd, Some(&root));
    if !feed_upd
        .args(["update", "-a"])
        .current_dir(&src_dir)
        .status()?
        .success()
    {
        anyhow::bail!("feeds update 失败");
    }
    println!("{}", "正在安装 feeds...".cyan());
    let mut feed_inst = Command::new("./scripts/feeds");
    owbm_core::shell_env::apply_sanitized_current_path(&mut feed_inst, Some(&root));
    if !feed_inst
        .args(["install", "-a"])
        .current_dir(&src_dir)
        .status()?
        .success()
    {
        anyhow::bail!("feeds install 失败");
    }
    println!("{}", "feeds 更新完成。".green());
    Ok(())
}

pub fn target_use(input: &str, save: bool, force: bool) -> Result<()> {
    if save && force {
        anyhow::bail!("--save 与 --force 不能同时使用");
    }
    let root = cwd()?;
    let owbm = config::get_current_target_at(&root)?;
    let src_dir = root.join(SRCS_DIR).join(&owbm);
    if !src_dir.is_dir() {
        anyhow::bail!("源码目录 {} 不存在，请先 owbm target init", src_dir.display());
    }
    let known = scan_owrt_targets(&src_dir)?;
    let target = OwrtTarget::resolve(input, &known)?;
    let report = config::migrate_owrt_state(&root, &owbm, &known)?;
    print_migration_report(&report);
    let decision = if save {
        Some(SwitchDecision::Save)
    } else if force {
        Some(SwitchDecision::Discard)
    } else {
        None
    };
    print_switch_outcome(&target, targets::switch_to_at(&root, &owbm, &target, decision)?);
    Ok(())
}

pub fn target_save() -> Result<()> {
    let root = cwd()?;
    let owbm = config::get_current_target_at(&root)?;
    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm))?;
    let state = config::get_current_owrt_target_at(&root)?;
    let saved = targets::save_archive_at(&root, &owbm, &known)?;
    if let Some(st) = &state {
        if st != &saved {
            println!(
                "{}",
                format!(
                    "注意：状态里是 {}，但 .config 内容其实是 {}；已按内容存到该 target 并把状态更新为它。",
                    st.id(),
                    saved.id()
                )
                .yellow()
            );
        }
    }
    let arc = archive_config(&root.join(TARGETS_DIR), &owbm, &saved);
    println!("{}", format!("已保存存档: {}", arc.display()).green());
    Ok(())
}

pub fn target_load(input: Option<&str>) -> Result<()> {
    let root = cwd()?;
    let owbm = config::get_current_target_at(&root)?;
    let known = scan_owrt_targets(&root.join(SRCS_DIR).join(&owbm))?;
    let target = match input {
        Some(s) => OwrtTarget::resolve(s, &known)?,
        None => config::get_current_owrt_target_at(&root)?.ok_or_else(|| {
            anyhow::anyhow!("还没有选过 OpenWrt target，请先 owbm target use <target>")
        })?,
    };
    let (_, dirty) = targets::eval_switch_state(&root, &owbm, &target)?;
    let decision = if dirty { Some(ask_decision()?) } else { None };
    if targets::load_archive_at(&root, &owbm, &target, decision)? {
        let src_cfg = root.join(SRCS_DIR).join(&owbm).join(CONFIG_FILE);
        println!(
            "{}",
            format!("已把 {} 的存档载入 {}", target.id(), src_cfg.display()).green()
        );
    } else {
        println!("{}", "已取消载入。".yellow());
    }
    Ok(())
}

pub fn target_list(filter: Option<&str>, archived_only: bool, plain: bool) -> Result<()> {
    let root = cwd()?;
    let owbm = config::get_current_target_at(&root)?;
    let src_dir = root.join(SRCS_DIR).join(&owbm);
    if !src_dir.is_dir() {
        anyhow::bail!("源码目录 {} 不存在，请先 owbm target init", src_dir.display());
    }
    let known = scan_owrt_targets(&src_dir)?;
    if known.is_empty() {
        anyhow::bail!("{} 里扫不到任何 OpenWrt target", src_dir.display());
    }
    let current = config::get_current_owrt_target_at(&root)?;
    let query = filter.unwrap_or_default().trim().to_ascii_lowercase();
    let mut rows = targets::list_rows_at(&root.join(TARGETS_DIR), &owbm, &known, current.as_ref());
    rows.retain(|(id, archived, _)| targets::matches_target(id, *archived, &query, archived_only));
    if plain {
        for (id, _, _) in rows {
            println!("{}", id);
        }
        return Ok(());
    }
    if rows.is_empty() {
        println!("没有符合条件的平台。用 owbm target list 查看全部平台。");
        return Ok(());
    }
    println!(
        "{}",
        format!("{} · OpenWrt 平台（{} / {}）", owbm, rows.len(), known.len()).cyan()
    );
    for (id, archived, cur) in rows {
        let mark = if cur { " [当前]" } else { "" };
        let arch = if archived { " [有存档]" } else { " [无存档]" };
        println!("  {}{}{}", id.green(), mark.cyan(), arch.yellow());
    }
    Ok(())
}

pub fn package_feed(names: &[String]) -> Result<()> {
    let root = cwd()?;
    let _ = packages::ensure_feed_config_file_at(&root)?;
    let entries = packages::parse_feed_entries_at(&root)?;
    let selected: Vec<_> = if names.is_empty() {
        entries
    } else {
        entries
            .into_iter()
            .filter(|e| names.iter().any(|n| n == &e.feed_name))
            .collect()
    };
    for e in selected {
        println!("{}", format!("同步 feed: {}", e.feed_name).cyan());
        let mut log = String::new();
        packages::sync_single_feed_at(&root, &e, &mut |line: &str| {
            println!("  {line}");
            log.push_str(line);
        })?;
    }
    Ok(())
}

pub fn package_update(names: &[String]) -> Result<()> {
    package_feed(names)
}

pub fn package_install(names: &[String]) -> Result<()> {
    let root = cwd()?;
    let owbm = config::get_current_target_at(&root)?;
    let owrt = config::get_current_owrt_target_at(&root)?
        .ok_or_else(|| anyhow::anyhow!("还没有选过 OpenWrt target，请先 owbm target use <target>"))?;
    let pl_path = archive_packagelist(&root.join(TARGETS_DIR), &owbm, &owrt);
    let requested = packages::parse_requested_packages(names);
    let pkgs = if requested.is_empty() {
        packages::read_packagelist(&pl_path)?
    } else {
        let _ = packages::append_packagelist(&pl_path, &requested)?;
        requested
    };
    if pkgs.is_empty() {
        println!("{}", "packagelist.txt 中没有需要安装的自定义包。".yellow());
        return Ok(());
    }
    for pkg in &pkgs {
        match packages::install_package_to_custom(&root, &owbm, pkg) {
            Ok(msg) => println!("{}", msg.green()),
            Err(e) => eprintln!("{}", format!("警告: 安装 {} 失败: {:#}", pkg, e).yellow()),
        }
    }
    Ok(())
}

pub fn sync() -> Result<()> {
    let root = cwd()?;
    let owbm = config::get_current_target_at(&root)?;
    let owrt = config::get_current_owrt_target_at(&root)?
        .ok_or_else(|| anyhow::anyhow!("还没有选过 OpenWrt target，请先 owbm target use <target>"))?;
    let packagelist = archive_packagelist(&root.join(TARGETS_DIR), &owbm, &owrt);
    if !packagelist.is_file() {
        anyhow::bail!(
            "{} 不存在，请先 owbm target use 选择 OpenWrt target 并维护 packagelist.txt",
            packagelist.display()
        );
    }
    let missing = packages::sync_check(&root, &packagelist)?;
    if missing.is_empty() {
        println!(
            "{}",
            format!(
                "{} 里的包都能在 {}/ 或源码树里找到。",
                packagelist.display(),
                PACKAGES_DIR
            )
            .green()
        );
        return Ok(());
    }
    println!("{}", format!("{} 个包找不到：", missing.len()).yellow());
    for m in &missing {
        println!("  - {}", m);
    }
    process::exit(1);
}

pub fn status(fmt: StatusFormat) -> Result<()> {
    let root = cwd()?;
    let fields = core_status::status_fields_at(&root)?;
    match fmt {
        StatusFormat::Shell => {
            for (k, v) in &fields {
                println!("{}={}", k, v);
            }
        }
        StatusFormat::Json => {
            let mut map = serde_json::Map::new();
            for (k, v) in &fields {
                map.insert(k.to_lowercase(), serde_json::Value::String(v.clone()));
            }
            println!("{}", serde_json::Value::Object(map));
        }
        StatusFormat::Human => {
            let get = |key: &str| {
                fields
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.as_str())
                    .unwrap_or_default()
            };
            let state = if get("OWBM_TARGET").is_empty() {
                "未选择源码目标，请运行 owbm select".yellow()
            } else if !Path::new(get("SRC_DIR")).is_dir() {
                "源码尚未初始化，请运行 owbm target init".yellow()
            } else if get("OWRT_TARGET").is_empty() {
                "未选择平台，请用 owbm target list 查看，再用 owbm target use <平台> 切换".yellow()
            } else if !Path::new(get("SRC_CONFIG")).is_file() {
                if Path::new(get("ARCHIVE_CONFIG")).is_file() {
                    "源码配置缺失，可用 owbm target load 载入存档".yellow()
                } else {
                    "尚无配置，请运行 owbm target config".yellow()
                }
            } else if get("DIRTY") == "true" {
                "与存档不一致或尚无存档，可用 owbm target save 保存".yellow()
            } else {
                "与存档一致".green()
            };
            for (label, key) in [("源码目标", "OWBM_TARGET"), ("硬件平台", "OWRT_TARGET")] {
                let value = get(key);
                println!(
                    "{}  {}",
                    label.cyan(),
                    if value.is_empty() { "未选择" } else { value }
                );
            }
            println!("{}  {}", "配置状态".cyan(), state);
            if !get("OWBM_TARGET").is_empty() {
                for (label, key) in [
                    ("源码目录", "SRC_DIR"),
                    ("源码配置", "SRC_CONFIG"),
                    ("配置存档", "ARCHIVE_CONFIG"),
                    ("最新固件", "FIRMWARE"),
                ] {
                    let value = get(key);
                    if !value.is_empty() {
                        println!("{}  {}", label.cyan(), value);
                    } else if key == "FIRMWARE" {
                        println!("{}  未找到", label.cyan());
                    }
                }
                if let Ok(secs) = get("FIRMWARE_TIME").parse::<u64>() {
                    println!("{}  {} UTC", "固件时间".cyan(), fmt_utc(secs));
                }
            }
        }
    }
    Ok(())
}

pub fn print_logs(limit: usize, json: bool) -> Result<()> {
    let root = cwd()?;
    let runs = build_log::list_runs(&root, limit);
    if json {
        println!("{}", serde_json::to_string_pretty(&runs)?);
        return Ok(());
    }
    if runs.is_empty() {
        println!("还没有构建日志（logs/build/）");
        return Ok(());
    }
    for m in runs {
        let state = if m.ended_epoch == 0 {
            "未结束"
        } else if m.success {
            "成功"
        } else if m.interrupted {
            "中断"
        } else {
            "失败"
        };
        let extra: Vec<&str> = m.argv.iter().skip(2).map(|s| s.as_str()).collect();
        let code = match m.exit_code {
            Some(c) => c.to_string(),
            None => "-".to_string(),
        };
        println!(
            "{}  {}  {}ms  exit={}  {}",
            m.id,
            state,
            m.duration_ms,
            code,
            extra.join(" ")
        );
        println!("    {}", m.log_file);
    }
    Ok(())
}

pub fn build(extra_args: &[String]) -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;

    let argv: Vec<String> = env::args().collect();
    let owrt = config::get_current_owrt_target_at(&root)?;
    let owrt_id = owrt.as_ref().map(|t| t.id()).unwrap_or_default();

    // Pre-check legacy active builds & acquire unified flock shared with owbmd
    if let Some(active) = build_log::find_active_build(&root, process::id() as i32) {
        anyhow::bail!("已有构建在运行（pid {}）：{}", active.pid, active.cmdline);
    }
    let mut run = build_log::start_build_run(&root, &target, &owrt_id, argv.clone())?;
    let _lock = acquire_write_lock(
        &root,
        WorkspaceLockMeta {
            pid: process::id() as i32,
            owner: LockOwner::Cli,
            kind: "build".into(),
            task_id: Some(run.id.clone()),
            started_epoch: now_epoch_secs(),
            log_path: Some(run.log_path.display().to_string()),
            cmdline: argv.join(" "),
        },
    )?;

    println!("{}", format!("构建日志: {}", run.log_path.display()).cyan());

    if let Some(t) = owrt.filter(|_| run.meta.dirty_before) {
        let msg = format!(
            "警告：当前 .config 与 {} 的存档不一致，将按源码树配置构建。可用 owbm target save 存档。",
            t.id()
        );
        eprintln!("{}", msg.yellow());
        build_log::append_log_line(&run.log_path, &format!("# {}", msg));
    }

    let mut cmd = Command::new("make");
    owbm_core::shell_env::apply_sanitized_current_path(&mut cmd, Some(&root));
    cmd.arg("-C").arg(root.join(SRCS_DIR).join(&target)).args(extra_args);
    println!("{}", format!("执行命令: {:?}", cmd).cyan());

    let outcome = build_log::run_logged_command(&mut cmd, &run.log_path);
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            build_log::finish_build_run(&mut run, None);
            let _ = build_log::prune_cli_build_logs(&root, build_log::cli_log_keep_limit());
            return Err(e.context(format!("构建启动失败，日志: {}", run.log_path.display())));
        }
    };
    let meta = build_log::finish_build_run(&mut run, Some(&outcome));
    let _ = build_log::prune_cli_build_logs(&root, build_log::cli_log_keep_limit());
    println!("{}", format!("构建日志: {}", run.log_path.display()).cyan());

    if !meta.success {
        if meta.interrupted {
            anyhow::bail!("make 命令被中断（日志: {}）", run.log_path.display());
        }
        anyhow::bail!(
            "make 命令执行失败（退出码 {}，日志: {}）",
            meta.exit_code
                .map(|n| n.to_string())
                .unwrap_or_else(|| "未知".into()),
            run.log_path.display()
        );
    }
    Ok(())
}

pub fn run_custom_script(name: &str, extra_args: &[String]) -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;
    let cus_dir = root.join(TARGETS_DIR).join(&target).join("custom");
    if !cus_dir.exists() {
        anyhow::bail!("自定义脚本目录不存在: {}", cus_dir.display());
    }
    for msg in owbm_core::pipeline::heal_stale_wsl_drvfs_mounts() {
        eprintln!("{}", msg.yellow());
    }
    let Some(script) = owbm_core::pipeline::find_custom_script(&root, &target, name) else {
        anyhow::bail!("未找到脚本 '{}' 在目录 {}", name, cus_dir.display());
    };
    owbm_core::pipeline::ensure_script_executable(&script.path);
    if let Ok(content) = fs::read_to_string(&script.path) {
        if content.contains('\r') {
            let clean = owbm_core::pipeline::normalize_script_newlines(&content);
            if fs::write(&script.path, clean).is_ok() {
                eprintln!(
                    "{}",
                    format!("[fix] 检测到脚本 {} 包含 Windows CRLF 换行符，已自动转换为 LF", script.file_name).yellow()
                );
            }
        }
    }
    println!(
        "{}",
        format!(
            "执行自定义脚本: {} (解释器: {})",
            script.file_name, script.interpreter
        )
        .cyan()
    );
    let mut cmd = Command::new(&script.interpreter);
    cmd.arg(&script.path).args(extra_args);
    owbm_core::shell_env::apply_sanitized_current_path(&mut cmd, Some(&root));
    let status = cmd.status().context("执行脚本失败")?;
    if !status.success() {
        anyhow::bail!("脚本 '{}' 执行失败", script.file_name);
    }
    Ok(())
}

pub fn run_command(cmd: &str, args: &[String]) -> Result<()> {
    let root = cwd()?;
    let target = config::get_current_target_at(&root)?;
    let src_dir = root.join(SRCS_DIR).join(&target);
    if !src_dir.is_dir() {
        anyhow::bail!("源码目录 '{}' 不存在，请先运行 owbm target init", src_dir.display());
    }
    let mut command = if args.is_empty() {
        let mut shell = Command::new("sh");
        shell.arg("-c").arg(cmd);
        shell
    } else {
        let mut program = Command::new(cmd);
        program.args(args);
        program
    };
    eprintln!("{}", format!("执行目录：{}", src_dir.display()).cyan());
    let status = command
        .current_dir(&src_dir)
        .status()
        .with_context(|| format!("无法在 {} 执行 {cmd}", src_dir.display()))?;
    if !status.success() {
        anyhow::bail!("命令 {cmd} 失败（{status}）");
    }
    Ok(())
}
