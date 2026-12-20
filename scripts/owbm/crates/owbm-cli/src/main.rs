mod cli_ops;

use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use colored::*;
use std::process;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum StatusFormat {
    Human,
    Shell,
    Json,
}

#[derive(Parser, Debug)]
#[command(
    name = "owbm",
    version,
    about = "OpenWrt 构建管理器 · 管理源码、硬件平台、配置存档和构建日志",
    after_help = "在 owbm 项目根目录运行。常用操作\n  owbm status                       查看当前环境\n  owbm target list --archived       查看已存档的平台\n  owbm target use mediatek/filogic  切换平台\n  owbm target config                打开 menuconfig\n  owbm target save                  保存配置\n  owbm logs -n 3                    查看最近三次构建\n\n用 owbm <命令> --help 查看参数和示例。"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 列出 owbm 源码目标，标记当前选择
    List,
    /// 交互选择源码目标和 OpenWrt 平台
    #[command(visible_alias = "change")]
    Select,
    /// 导出目标配置和软件包源设置
    #[command(visible_alias = "backup")]
    Export(ExportArgs),
    /// 从备份目录恢复配置，会覆盖同名目标
    #[command(visible_alias = "restore")]
    Import(ImportArgs),
    /// 管理源码目标、OpenWrt 平台和配置存档
    #[command(
        subcommand,
        after_help = "add/remove 操作源码目标（如 immortal）。\nlist/use/save/load 操作当前源码下的平台（如 mediatek/filogic）。"
    )]
    Target(TargetAction),
    /// 下载、更新软件包源或安装自定义包
    #[command(subcommand)]
    Package(PackageAction),
    /// 检查当前平台的 packagelist.txt 是否缺包，不修改文件
    Sync,
    /// 查看当前目标、配置与存档差异、最新固件
    Status {
        /// 输出格式，脚本可用 shell 或 json
        #[arg(short, long, value_enum, default_value_t = StatusFormat::Human)]
        format: StatusFormat,
    },
    /// 查看最近的构建结果和日志路径
    Logs {
        /// 最多列出多少次构建
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: usize,
        /// 输出完整 JSON 元数据
        #[arg(long)]
        json: bool,
    },
    /// 在当前源码目录运行 make 并记录构建日志
    #[command(after_help = "示例\n  owbm build -j8 V=s\n  owbm build package/example/compile V=s")]
    Build(MakeArgs),
    /// 执行当前源码目标的 custom 脚本
    Custom {
        /// 脚本短名，例如 bash_patch.sh 对应 patch
        name: String,
        /// 原样传给脚本的参数
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "ARG")]
        extra_args: Vec<String>,
    },
    /// 在当前源码目录执行命令
    #[command(
        visible_alias = "exec",
        alias = "command",
        after_help = "示例\n  owbm run git status -sb\n  owbm run 'pwd && git status -sb'"
    )]
    Run {
        /// 程序名，或用引号包裹的一整条 shell 命令
        cmd: String,
        /// 分开传参时直接执行程序，保留每个参数的边界
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "ARG")]
        args: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum TargetAction {
    /// 使用 default 模板创建源码目标
    #[command(visible_alias = "new")]
    Add { name: String },
    /// 删除源码目标及其源码和存档，无法撤销
    #[command(visible_aliases = ["delete", "rm"])]
    Remove { name: String },
    /// 根据 source.json 初始化当前目标的源码
    Init,
    /// 使用 git pull --ff-only 更新当前源码
    Update,
    /// 打开 make menuconfig，修改后用 owbm target save 存档
    Config(MakeArgs),
    /// 更新并安装当前源码树的 OpenWrt feeds
    Feed,
    /// 导出全部目标配置和软件包源设置
    Export(ExportArgs),
    /// 恢复配置并覆盖同名目标
    Import(ImportArgs),
    /// 运行 make download 下载构建依赖
    Download(MakeArgs),
    /// 运行 make clean 清理构建产物
    Clean(MakeArgs),
    /// 运行 make distclean 深度清理，会移除源码树配置
    Distclean(MakeArgs),
    /// 切换 OpenWrt 平台，有存档时自动载入
    #[command(
        after_help = "示例\n  owbm target use mediatek/filogic\n  owbm target use rockchip/armv8 --save\n\n当前配置未保存时默认停止。新平台无存档时会备份原 .config。"
    )]
    Use {
        target: String,
        #[arg(long, conflicts_with = "force")]
        save: bool,
        #[arg(long)]
        force: bool,
    },
    /// 根据源码 .config 识别平台并保存存档
    Save,
    /// 将指定平台的存档载入源码树，默认使用当前平台
    Load { target: Option<String> },
    /// 列出当前源码支持的平台，可按名称筛选
    #[command(after_help = "示例\n  owbm target list mediatek\n  owbm target list -a --plain")]
    List {
        filter: Option<String>,
        #[arg(short, long)]
        archived: bool,
        #[arg(long)]
        plain: bool,
    },
}

#[derive(Subcommand, Debug)]
enum PackageAction {
    /// 按 feeds.config 下载包源，省略名称时处理全部
    Feed { feeds: Vec<String> },
    /// 更新已下载的包源，Git 源会重置到远端版本
    Update { feeds: Vec<String> },
    /// 将软件包复制到源码的 package/custom 目录
    Install { packages: Vec<String> },
}

#[derive(Args, Debug)]
struct ExportArgs {
    /// 导出目录或压缩包路径（支持 .zip / .tar.gz / Windows 路径）
    #[arg(default_value = "backup/owbm-export")]
    output: String,
}

#[derive(Args, Debug)]
struct ImportArgs {
    /// 导入目录、manifest.json 或压缩包路径（支持 .zip / .tar.gz / Windows 路径）
    input: String,
    /// 仅导入指定源码目标（可逗号分隔或重复传入）
    #[arg(long = "targets", value_delimiter = ',')]
    targets: Vec<String>,
    /// 跳过导入 packages/feeds.config
    #[arg(long)]
    skip_feeds: bool,
    /// 合并模式导入 feeds.config（保留现有包源，仅追加新增项）
    #[arg(long)]
    merge_feeds: bool,
    /// 目标已存在时的冲突策略：overwrite | merge | skip
    #[arg(long, default_value = "overwrite")]
    conflict: String,
    /// 仅预览备份内容，不写入任何文件
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args, Debug)]
struct MakeArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "MAKE_ARG")]
    extra_args: Vec<String>,
}

fn dispatch(command: Command) -> Result<()> {
    match command {
        Command::List => cli_ops::list_targets(),
        Command::Select => cli_ops::select_interactive(),
        Command::Export(args) => cli_ops::export_targets(&args.output),
        Command::Import(args) => cli_ops::import_targets_ex(
            &args.input,
            &args.targets,
            args.skip_feeds,
            args.merge_feeds,
            &args.conflict,
            args.dry_run,
        ),
        Command::Target(action) => match action {
            TargetAction::Add { name } => cli_ops::target_add(&name),
            TargetAction::Remove { name } => cli_ops::target_remove(&name),
            TargetAction::Init => cli_ops::target_init(),
            TargetAction::Update => cli_ops::target_update(),
            TargetAction::Config(args) => cli_ops::target_make("menuconfig", args.extra_args),
            TargetAction::Feed => cli_ops::target_feed(),
            TargetAction::Download(args) => cli_ops::target_make("download", args.extra_args),
            TargetAction::Clean(args) => cli_ops::target_make("clean", args.extra_args),
            TargetAction::Distclean(args) => cli_ops::target_make("distclean", args.extra_args),
            TargetAction::Use { target, save, force } => cli_ops::target_use(&target, save, force),
            TargetAction::Save => cli_ops::target_save(),
            TargetAction::Load { target } => cli_ops::target_load(target.as_deref()),
            TargetAction::List { filter, archived, plain } => {
                cli_ops::target_list(filter.as_deref(), archived, plain)
            }
            TargetAction::Export(args) => cli_ops::export_targets(&args.output),
            TargetAction::Import(args) => cli_ops::import_targets_ex(
                &args.input,
                &args.targets,
                args.skip_feeds,
                args.merge_feeds,
                &args.conflict,
                args.dry_run,
            ),
        },
        Command::Package(action) => match action {
            PackageAction::Feed { feeds } => cli_ops::package_feed(&feeds),
            PackageAction::Update { feeds } => cli_ops::package_update(&feeds),
            PackageAction::Install { packages } => cli_ops::package_install(&packages),
        },
        Command::Sync => cli_ops::sync(),
        Command::Status { format } => cli_ops::status(format),
        Command::Logs { limit, json } => cli_ops::print_logs(limit, json),
        Command::Build(args) => cli_ops::build(&args.extra_args),
        Command::Custom { name, extra_args } => cli_ops::run_custom_script(&name, &extra_args),
        Command::Run { cmd, args } => cli_ops::run_command(&cmd, &args),
    }
}

fn main() {
    if std::env::args_os().len() == 1 {
        Cli::command().print_help().unwrap_or_else(|err| {
            eprintln!("无法显示帮助：{err}");
            process::exit(1);
        });
        return;
    }
    let cli = Cli::parse();
    ctrlc::set_handler(|| {
        owbm_core::constants::INTERRUPTED.store(true, std::sync::atomic::Ordering::SeqCst);
    })
    .expect("设置 Ctrl+C 处理函数失败");

    if let Err(err) = dispatch(cli.command) {
        eprintln!("{}", format!("错误：{err:#}").red());
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_cli() {
        Cli::command().debug_assert();
    }

    #[test]
    fn forward_make_arguments_once() {
        let parsed = Cli::try_parse_from(["owbm", "build", "-j8", "V=s", "A=b c"]).unwrap();
        let Command::Build(args) = parsed.command else { panic!() };
        assert_eq!(args.extra_args, ["-j8", "V=s", "A=b c"]);
        let parsed = Cli::try_parse_from(["owbm", "target", "download", "--", "-j4"]).unwrap();
        let Command::Target(TargetAction::Download(args)) = parsed.command else { panic!() };
        assert_eq!(args.extra_args, ["-j4"]);
    }
}
