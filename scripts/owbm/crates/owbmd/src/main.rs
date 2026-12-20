use anyhow::{Context, Result};
use clap::Parser;
use owbm_core::shell_env::{hydrate_process_env_from_login_shell, shell_env_disabled_by_env};
use owbm_protocol::{DEFAULT_BIND_ADDR, DEFAULT_PORT, PROTOCOL_VERSION};
use owbmd::auth::load_or_create_token;
use owbmd::background::spawn_background_workers;
use owbmd::build_router;
use owbmd::state::AppState;
use std::net::SocketAddr;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(
    name = "owbmd",
    version,
    about = "owbm 守护服务 · 提供 HTTP REST + WebSocket 日志/PTY 接口"
)]
struct Args {
    /// OpenWrt owbm 工作区根目录（默认当前目录）
    #[arg(long)]
    root: Option<PathBuf>,

    /// 监听地址（默认仅本机 127.0.0.1）
    #[arg(long, default_value = DEFAULT_BIND_ADDR)]
    bind: String,

    /// 监听端口
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// 标记由桌面客户端自动拉起（启用断开空闲超时与关闭后退出策略）
    #[arg(long)]
    managed_by_client: bool,

    /// 仅在 --managed-by-client 下生效的空闲自动退出秒数（0 表示禁用）
    #[arg(long, default_value_t = 300)]
    idle_timeout: u64,

    /// 自定义 Token 文件路径
    #[arg(long)]
    token_file: Option<PathBuf>,

    /// 允许访问的额外 Host 名（逗号分隔，用于远端 SSH 隧道或局域网访问）
    #[arg(long)]
    allow_hosts: Option<String>,

    /// 仅打印该工作区对应的 Token 文件路径后退出（供客户端自动化读取）
    #[arg(long)]
    print_token_path: bool,

    /// 禁用启动时自动从登录/交互式 Shell (~/.bashrc) 同步环境变量
    #[arg(long)]
    no_shell_env: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let root = match args.root.clone() {
        Some(p) => p,
        None => std::env::current_dir().context("无法获取当前目录")?,
    };
    let root = std::fs::canonicalize(&root).unwrap_or(root);

    let (token, token_path) = load_or_create_token(&root, args.token_file.as_deref())?;
    if args.print_token_path {
        println!("{}", token_path.display());
        return Ok(());
    }

    // Load user's ~/.profile + ~/.bashrc while process is strictly single-threaded
    // (before Tokio spawns worker threads), so non-interactive launches (e.g. wsl.exe --exec /bin/sh
    // or systemd) inherit the exact interactive shell environment.
    let shell_env_note = if args.no_shell_env || shell_env_disabled_by_env() {
        std::env::set_var("OWBM_NO_SHELL_ENV", "1");
        "已通过 --no-shell-env 禁用登录 Shell 环境同步".to_string()
    } else {
        match hydrate_process_env_from_login_shell(Some(&root)) {
            Ok((sh, count)) => format!("已从登录/交互 Shell ({sh}) 同步 {count} 个环境变量"),
            Err(e) => format!("同步登录 Shell 环境失败（将沿用当前进程环境）：{e:#}"),
        }
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    tracing::info!("{shell_env_note}");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("初始化 Tokio 异步运行时失败")?;

    runtime.block_on(run_server(args, root, token, token_path))
}

async fn run_server(args: Args, root: PathBuf, token: String, token_path: PathBuf) -> Result<()> {
    let mut allowed_hosts = vec![
        "127.0.0.1".to_string(),
        "localhost".to_string(),
        "::1".to_string(),
    ];
    if args.bind != "127.0.0.1" && args.bind != "localhost" && args.bind != "::1" {
        tracing::warn!(
            "owbmd 正在监听非回环地址 {}:{}，强烈建议优先使用本机 127.0.0.1 配合 SSH 端口转发访问！",
            args.bind,
            args.port
        );
        allowed_hosts.push(args.bind.clone());
    }
    if let Some(extra) = args.allow_hosts {
        for h in extra.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            allowed_hosts.push(h.to_string());
        }
    }

    let state = AppState::new(
        root.clone(),
        args.managed_by_client,
        args.idle_timeout,
        token,
        token_path.clone(),
        allowed_hosts,
    );
    spawn_background_workers(state.clone());

    let app = build_router(state.clone());
    let addr: SocketAddr = format!("{}:{}", args.bind, args.port)
        .parse()
        .with_context(|| format!("无效监听地址 {}:{}", args.bind, args.port))?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("绑定监听地址 {} 失败", addr))?;

    tracing::info!(
        "owbmd v{} (protocol {}) 已启动：http://{} | root={} | managed={} | token={}",
        env!("CARGO_PKG_VERSION"),
        PROTOCOL_VERSION,
        addr,
        root.display(),
        args.managed_by_client,
        token_path.display()
    );

    let notify = state.shutdown_notify.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let ctrl_c = async {
                let _ = tokio::signal::ctrl_c().await;
            };
            #[cfg(unix)]
            let terminate = async {
                if let Ok(mut sig) =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                {
                    sig.recv().await;
                }
            };
            #[cfg(not(unix))]
            let terminate = std::future::pending::<()>();

            tokio::select! {
                _ = ctrl_c => tracing::info!("收到 SIGINT，准备优雅关闭 owbmd"),
                _ = terminate => tracing::info!("收到 SIGTERM，准备优雅关闭 owbmd"),
                _ = notify.notified() => tracing::info!("收到内部生命周期关机信号，准备优雅关闭 owbmd"),
            }
        })
        .await
        .context("owbmd HTTP 服务异常退出")?;

    tracing::info!("owbmd 已退出");
    Ok(())
}
