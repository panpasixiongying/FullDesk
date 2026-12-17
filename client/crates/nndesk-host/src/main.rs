//! NNDesk 无头被控端与 Windows Session 0 系统服务可执行入口。
//!
//! @author kongweiguang

use std::process::ExitCode;

use tracing::error;
use tracing_subscriber::EnvFilter;

/// 首行接入跨进程状态自愈看门狗早退入口，随后锁定 Windows `PerMonitorV2` DPI 感知、
/// 支持 `--version`/`-V` 快速版本查询，并执行无头宿主或系统服务生命周期。
fn main() -> ExitCode {
    if let Some(code) = nndesk_infrastructure::maybe_run_state_watchdog_from_args() {
        return code;
    }
    if let Some(code) = nndesk_media::maybe_run_codec_probe_child_from_args() {
        return code;
    }
    nndesk_infrastructure::enable_per_monitor_dpi_awareness();

    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        let info = nndesk_domain::current_product_version_info();
        println!(
            "nndesk-host {} (upstream v{})",
            info.internal_version, info.upstream_version
        );
        return ExitCode::SUCCESS;
    }

    init_tracing();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match nndesk_host::parse_cli_args(args) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("参数解析失败：{err}\n\n{}", nndesk_host::format_usage());
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = nndesk_host::execute_cli(options) {
        error!("nndesk-host 退出：{err}");
        eprintln!("nndesk-host 启动或运行失败：{err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// 初始化默认 `info` 级别（支持 `RUST_LOG` 覆写）的结构化日志订阅器，并同步持久化至滚动 `host.log` 与 Panic 钩子。
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let is_windows_service = std::env::args().any(|arg| arg == "--run-service");
    let layout = if is_windows_service {
        nndesk_infrastructure::DataDirLayout::resolve_windows_service_default()
    } else {
        nndesk_infrastructure::DataDirLayout::resolve_default()
    };
    let log_dir = layout
        .map(|l| l.root().join("logs"))
        .unwrap_or_else(|_| std::env::temp_dir().join("nndesk-host-logs"));
    let sink = nndesk_infrastructure::RollingLogSink::new(
        log_dir,
        "host",
        nndesk_infrastructure::DEFAULT_ROLLING_LOG_MAX_BYTES,
        !is_windows_service,
    );
    nndesk_infrastructure::install_diagnostic_panic_hook(sink.clone());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(move || sink.clone())
        .try_init();
}
