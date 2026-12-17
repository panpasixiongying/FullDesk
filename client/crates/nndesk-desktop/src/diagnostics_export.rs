//! 桌面端全链路故障诊断包构建器（同时服务于会话控制中心、连接卡住/失败弹窗与主控制台「设置 → 关于」）：
//! - 汇总系统/显卡/显示器/多网卡/Windows 防火墙环境、脱敏应用配置（中继策略、免密开关、UU 引擎、Fake-TCP）、
//!   Iroh 节点与局域网发现状态、Windows 后台服务 `NNDeskHostService` 版本与健康状态、硬件编解码与驱动状态、
//!   活跃会话的 P2P 打洞/中继/遥测/报错明细，以及 `desktop.log` / `host.log` / `session_audit.jsonl` 最近日志与高信噪比异常摘要；
//! - 输出结构化脱敏 JSON 至 `<data_root>/diagnostics/nndesk-diag-YYYYMMDD-HHMMSS.json`，便于用户直接发给开发者或 AI 1 分钟定位根因。

use std::path::{Path, PathBuf};

use chrono::Utc;
use nndesk_infrastructure::{
    DataDirLayout, collect_system_environment_diagnostics, dev_log_stream_config_snapshot,
    extract_high_signal_log_lines, read_tail_log_lines, recent_action_traces,
    recent_memory_log_lines, write_diagnostic_report,
};
use nndesk_ui::UiAppBridge;
use serde_json::{Value, json};

use crate::{runtime::DesktopRuntime, viewer_session::LiveViewerSession};

const MAX_LOG_LINES_PER_SOURCE: usize = 400;
const MAX_LOG_READ_BYTES: usize = 256 * 1024;
const MAX_HIGH_SIGNAL_LINES: usize = 120;
const MAX_AUDIT_LINES: usize = 60;

/// 导出「会话级 + 全局全链路」诊断包（保留旧版顶层会话字段以 100% 兼容既有 E2E 断言）。
pub(crate) fn export_session_diagnostics(
    session: &LiveViewerSession,
    secondary_display_id: Option<u16>,
    ui_bridge: Option<&dyn UiAppBridge>,
) -> Result<String, String> {
    let data_root = &session.diagnostics_dir;
    let snap = session.snapshot();
    let transport_stats = session.active_transport().map(|t| {
        let s = t.stats();
        json!({
            "path_kind": format!("{:?}", s.path_kind),
            "rtt_ms": s.rtt_ms,
            "packet_loss_pct": s.packet_loss_pct,
            "tx_bitrate_kbps": s.tx_bitrate_kbps,
            "rx_bitrate_kbps": s.rx_bitrate_kbps,
            "remote_addr": s.remote_addr,
            "p2p_upgrade_phase": format!("{:?}", s.p2p_upgrade_phase),
            "p2p_diagnostics": s.p2p_diagnostics,
        })
    });

    let active_session = json!({
        "device_name": session.device_name(),
        "session_id": snap.session_id.to_string(),
        "target_endpoint": snap.target_endpoint.as_str(),
        "secondary_display_id": secondary_display_id,
        "detached_displays": session.detached_display_ids(),
        "generation": snap.generation.0,
        "phase": format!("{:?}", snap.phase),
        "access_mode": format!("{:?}", snap.access_mode),
        "force_relay": snap.force_relay,
        "transport_stats": transport_stats,
        "telemetry": snap.telemetry,
        "displays": snap.displays,
        "last_error": snap.last_error,
    });

    let system_env = collect_system_environment_diagnostics();
    let bridge_sections = ui_bridge.map(collect_ui_bridge_sections);
    let logs_bundle = collect_logs_bundle(data_root);

    let (dev_log_active, dev_log_sink) = dev_log_stream_config_snapshot();
    let action_traces = recent_action_traces(200);

    let mut report = json!({
        "schema_version": 2,
        "export_source": "session",
        "exported_at": Utc::now().to_rfc3339(),
        // 向后兼容旧版顶层会话字段（供既有测试与自动化脚本直读）
        "device_name": session.device_name(),
        "session_id": snap.session_id.to_string(),
        "secondary_display_id": secondary_display_id,
        "detached_displays": session.detached_display_ids(),
        "generation": snap.generation.0,
        "phase": format!("{:?}", snap.phase),
        "access_mode": format!("{:?}", snap.access_mode),
        "force_relay": snap.force_relay,
        "telemetry": snap.telemetry,
        "displays": snap.displays,
        "last_error": snap.last_error,
        // v2 全链路排障段
        "system_env": system_env,
        "app_config_summary": bridge_sections.as_ref().map(|b| b.app_config.clone()),
        "node_and_discovery": bridge_sections.as_ref().map(|b| b.node_and_discovery.clone()),
        "hardware_and_drivers": bridge_sections.as_ref().map(|b| b.hardware_and_drivers.clone()),
        "incoming_controllers": bridge_sections.as_ref().map(|b| b.incoming_controllers.clone()),
        "active_session": active_session,
        "dev_log_stream": {
            "active": dev_log_active,
            "sink_addr": dev_log_sink,
        },
        "action_traces": action_traces,
        "recent_errors_and_warnings": logs_bundle.high_signal,
        "logs": logs_bundle.logs_json,
    });

    let path = write_diagnostic_report(data_root, &mut report)?;
    Ok(format!("诊断日志已导出至 {}", path.display()))
}

/// 导出主控制台全局全链路诊断包（连不上对端或未打开会话窗口时也可在「设置 → 关于」一键导出）。
pub(crate) fn export_console_diagnostics(
    runtime: &DesktopRuntime,
    ui_bridge: &dyn UiAppBridge,
) -> Result<String, String> {
    let data_root = runtime.layout.root();
    let system_env = collect_system_environment_diagnostics();
    let bridge_sections = collect_ui_bridge_sections(ui_bridge);
    let logs_bundle = collect_logs_bundle(data_root);

    let sessions: Vec<Value> = {
        let guard = runtime
            .viewer_sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard
            .iter()
            .map(|session| {
                let snap = session.snapshot();
                let transport_stats = session.active_transport().map(|t| {
                    let s = t.stats();
                    json!({
                        "path_kind": format!("{:?}", s.path_kind),
                        "rtt_ms": s.rtt_ms,
                        "packet_loss_pct": s.packet_loss_pct,
                        "remote_addr": s.remote_addr,
                        "p2p_upgrade_phase": format!("{:?}", s.p2p_upgrade_phase),
                        "p2p_diagnostics": s.p2p_diagnostics,
                    })
                });
                json!({
                    "session_id": snap.session_id.to_string(),
                    "device_name": session.device_name(),
                    "target_endpoint": snap.target_endpoint.as_str(),
                    "phase": format!("{:?}", snap.phase),
                    "access_mode": format!("{:?}", snap.access_mode),
                    "force_relay": snap.force_relay,
                    "transport_stats": transport_stats,
                    "last_error": snap.last_error,
                })
            })
            .collect()
    };

    let (dev_log_active, dev_log_sink) = dev_log_stream_config_snapshot();
    let action_traces = recent_action_traces(200);

    let mut report = json!({
        "schema_version": 2,
        "export_source": "console",
        "exported_at": Utc::now().to_rfc3339(),
        "data_root": data_root.display().to_string(),
        "system_env": system_env,
        "app_config_summary": bridge_sections.app_config,
        "node_and_discovery": bridge_sections.node_and_discovery,
        "hardware_and_drivers": bridge_sections.hardware_and_drivers,
        "incoming_controllers": bridge_sections.incoming_controllers,
        "all_active_sessions": sessions,
        "dev_log_stream": {
            "active": dev_log_active,
            "sink_addr": dev_log_sink,
        },
        "action_traces": action_traces,
        "recent_errors_and_warnings": logs_bundle.high_signal,
        "logs": logs_bundle.logs_json,
    });

    let path = write_diagnostic_report(data_root, &mut report)?;
    Ok(format!("诊断日志已导出至 {}", path.display()))
}

struct BridgeDiagSections {
    app_config: Value,
    node_and_discovery: Value,
    hardware_and_drivers: Value,
    incoming_controllers: Value,
}

fn collect_ui_bridge_sections(bridge: &dyn UiAppBridge) -> BridgeDiagSections {
    let settings = bridge.settings();
    let node = bridge.local_node_status();
    let lan_peers = bridge.discovered_lan_peers();
    let host_service = bridge.host_service_status();
    let hw_codec = bridge.hardware_codec_status();
    let drivers = bridge.peripheral_driver_snapshot();
    let incoming = bridge.incoming_controllers();
    let faketcp_env = bridge.faketcp_env_summary();
    let faketcp_carrier = bridge.faketcp_live_carrier_badge();

    let app_config = json!({
        "revision": settings.revision,
        "device_name": settings.device_name,
        "relay_policy": format!("{:?}", settings.relay_policy),
        "allow_incoming": settings.access_policy.allow_incoming,
        "allow_unattended": settings.access_policy.allow_unattended,
        "allow_lan_passwordless": settings.access_policy.allow_lan_passwordless,
        "require_confirmation_for_untrusted": settings.access_policy.require_confirmation_for_untrusted,
        "default_access_mode": format!("{:?}", settings.access_policy.default_access_mode),
        "trusted_peer_count": settings.access_policy.trusted_peers.len(),
        "effective_link_mode": format!("{:?}", settings.uu_engine.effective_link_mode()),
        "uu_engine": settings.uu_engine,
        "default_profile": settings.default_profile,
        "theme": format!("{:?}", settings.theme),
    });

    let lan_peer_rows: Vec<Value> = lan_peers
        .iter()
        .map(|p| {
            json!({
                "device_name": p.device_name,
                "endpoint_id": p.endpoint_id.as_str(),
                "os": format!("{:?}", p.os),
                "addresses": p.addresses,
                "discovered_at": p.discovered_at.to_rfc3339(),
            })
        })
        .collect();

    let node_and_discovery = json!({
        "local_node": {
            "ready": node.ready,
            "endpoint_id": node.endpoint_id.as_str(),
            "path_summary": node.path_summary,
            "detail_tooltip": node.detail_tooltip,
        },
        "host_service": {
            "supported": host_service.supported,
            "installed": host_service.installed,
            "running": host_service.running,
            "delegated_active": host_service.delegated_active,
            "needs_upgrade": host_service.needs_upgrade,
            "upgrade_reason": host_service.upgrade_reason,
            "running_version": host_service.running_version,
        },
        "lan_discovery": {
            "peer_count": lan_peer_rows.len(),
            "peers": lan_peer_rows,
        },
        "saved_device_count": bridge.devices().len(),
    });

    let hardware_and_drivers = json!({
        "hardware_codec": {
            "mode": format!("{:?}", hw_codec.mode),
            "hw_encoder": hw_codec.hw_encoder,
            "hw_decoder": hw_codec.hw_decoder,
            "fault_code_hex": hw_codec.fault_code_hex,
            "fault_reason": hw_codec.fault_reason,
        },
        "peripheral_drivers": {
            "virtual_display": format!("{:?}", drivers.virtual_display),
            "virtual_audio": format!("{:?}", drivers.virtual_audio),
            "last_error": drivers.last_error,
        },
        "faketcp": {
            "raw_ready": faketcp_env.0,
            "fw_ready": faketcp_env.1,
            "summary": faketcp_env.2,
            "live_raw_carrier": faketcp_carrier.0,
            "live_carrier_label": faketcp_carrier.1,
        },
    });

    let incoming_rows: Vec<Value> = incoming
        .iter()
        .map(|c| {
            json!({
                "session_id": c.session_id.to_string(),
                "peer_endpoint": c.peer_endpoint.as_str(),
                "client_name": c.client_name,
                "client_os": format!("{:?}", c.client_os),
                "access_mode": format!("{:?}", c.access_mode),
                "connected_secs": c.connected_secs,
                "same_account": c.same_account,
            })
        })
        .collect();

    BridgeDiagSections {
        app_config,
        node_and_discovery,
        hardware_and_drivers,
        incoming_controllers: Value::Array(incoming_rows),
    }
}

struct LogsBundle {
    high_signal: Vec<String>,
    logs_json: Value,
}

fn collect_logs_bundle(data_root: &Path) -> LogsBundle {
    let desktop_log_path = data_root.join("logs").join("desktop.log");
    let mut desktop_lines =
        read_tail_log_lines(&desktop_log_path, MAX_LOG_LINES_PER_SOURCE, MAX_LOG_READ_BYTES);
    if desktop_lines.is_empty() {
        desktop_lines = recent_memory_log_lines(MAX_LOG_LINES_PER_SOURCE);
    }

    let mut host_candidates: Vec<PathBuf> = vec![data_root.join("logs").join("host.log")];
    if let Ok(service_layout) = DataDirLayout::resolve_windows_service_default() {
        let svc_log = service_layout.root().join("logs").join("host.log");
        if !host_candidates.contains(&svc_log) {
            host_candidates.push(svc_log);
        }
    }

    let mut host_lines = Vec::new();
    let mut active_host_log_paths = Vec::new();
    for path in &host_candidates {
        let lines = read_tail_log_lines(path, MAX_LOG_LINES_PER_SOURCE, MAX_LOG_READ_BYTES);
        if !lines.is_empty() {
            active_host_log_paths.push(path.display().to_string());
            host_lines.extend(lines);
        }
    }
    if host_lines.len() > MAX_LOG_LINES_PER_SOURCE {
        let skip = host_lines.len() - MAX_LOG_LINES_PER_SOURCE;
        host_lines.drain(..skip);
    }

    let audit_path = data_root.join("session_audit.jsonl");
    let audit_lines = read_tail_log_lines(&audit_path, MAX_AUDIT_LINES, 64 * 1024);

    let high_signal = extract_high_signal_log_lines(
        &[("desktop", &desktop_lines), ("host", &host_lines)],
        MAX_HIGH_SIGNAL_LINES,
    );

    let logs_json = json!({
        "desktop_log_path": desktop_log_path.display().to_string(),
        "host_log_paths": active_host_log_paths,
        "desktop_recent_count": desktop_lines.len(),
        "host_recent_count": host_lines.len(),
        "desktop_recent": desktop_lines,
        "host_recent": host_lines,
        "audit_recent": audit_lines,
    });

    LogsBundle {
        high_signal,
        logs_json,
    }
}
