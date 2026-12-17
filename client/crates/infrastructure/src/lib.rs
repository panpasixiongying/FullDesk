//! NNDesk 基础设施适配 crate：SQLite 设备簿、乐观并发 TOML 设置、加密 Vault 与节点身份、
//! 跨平台双向防回环剪贴板（含 >4MiB 大图压缩/分块与文件列表）、Wake-on-LAN 魔术包、
//! IddCx 多槽位虚拟显示器、分辨率/DPI 记忆联动、防窥保护幕、虚拟麦克风崩溃安全路由与持久化 PTY 池。
//!
//! @author kongweiguang

#[cfg(feature = "desktop")]
pub mod ai_agent_planner;
pub mod cloud;
pub mod dev_log_stream;
pub mod diagnostics;
pub mod diagnostics_log;
pub mod error;
pub mod faketcp_env;
pub mod gamepad_vigem;
pub mod mcp_ipc;
pub mod paths;
pub mod platform;
pub mod remote_print;
pub mod security;
pub mod storage;
pub mod tutorial_ai_client;
pub mod tutorial_chinese_text;
pub mod tutorial_export;
pub mod tutorial_recorder;
pub mod ui_accessibility;
#[cfg(feature = "desktop")]
pub mod updater;
pub mod whiteboard_overlay;

pub use ai_agent_planner::{
    AiAgentObservation, build_agent_planner_request_body, execute_local_background_window_action,
    execute_local_desktop_action, inspect_local_window_ui_tree, now_unix_ms, poll_double_esc_kill,
    release_local_modifier_keys, sample_local_cursor_pos,
};
#[cfg(feature = "desktop")]
pub use ai_agent_planner::request_agent_plan_with_config;
pub use dev_log_stream::{
    ActionTraceInput, ActionTraceRecord, ActionTraceStatus, DEFAULT_DEV_LOG_HTTP_PORT,
    DEFAULT_DEV_LOG_PORT, DEV_LOG_PING_ACK, DevLogEnvelope, HANDLE_ALERT_ABS_THRESHOLD,
    HANDLE_ALERT_DELTA_60S_THRESHOLD, HANDLE_ALERT_STARTUP_WARMUP, ProcessHealthSnapshot,
    configure_dev_log_stream,
    configure_dev_log_stream_with_token, dev_log_stream_config_snapshot,
    emit_dev_telemetry_snapshot, normalize_dev_log_sink_addr, recent_action_traces,
    record_action_trace, sample_process_health, sample_process_health_with_breakdown,
    test_dev_log_sink, test_dev_log_sink_with_token,
};
pub use diagnostics::{
    DEFAULT_ROLLING_LOG_MAX_BYTES, DisplayMonitorDiag, FirewallRuleDiag, GpuAdapterDiag,
    NetworkInterfaceDiag, RollingLogSink, SystemEnvDiagnostics,
    collect_system_environment_diagnostics, extract_high_signal_log_lines,
    install_diagnostic_panic_hook, is_virtual_interface_name, read_tail_log_lines,
    recent_memory_log_lines, sanitize_diagnostic_json, sanitize_diagnostic_text,
    write_diagnostic_report,
};
pub use error::InfraError;
pub use faketcp_env::{
    FAKETCP_RST_RULE_NAME, FakeTcpEnvSnapshot, apply_windows_rst_guard_rule,
    build_windows_rst_guard_delete_args, build_windows_rst_guard_netsh_args,
    generate_rst_guard_rules, probe_faketcp_environment, remove_windows_rst_guard_rule,
};
pub use gamepad_vigem::{
    UinputInputEvent, ViGemDriverStatus, ViGemInjector, VirtualGamepadHub, VirtualGamepadReport,
    plan_linux_uinput_events, poll_local_xinput_gamepads, probe_vigem_driver_status,
};
pub use mcp_ipc::{HumanPauseTracker, McpBridgeHandler, McpBridgeServer, compute_dhash64_pixels};
pub use nndesk_application::ports::{
    audio::AudioEndpointPort,
    media::{VirtualDisplayHandle, VirtualDisplayPort, VirtualDisplaySpec},
    storage::{AppSettings, DeviceRepository, SecretVault, SettingsStore, ThemePreference},
    system::{
        AutoStartPort, ClipboardPayload, ClipboardPort, HostPlatformCapabilities,
        HostPowerControlPort, PermissionStatus, PlatformPermissionPort, PlatformPermissionState,
        RemotePowerAction, SleepInhibitPort, WakeOnLanPort,
    },
    terminal::{PersistentTerminalPort, TerminalOutputChunk},
};
pub use paths::{CONFIG_ROOT_ENV_VAR, DEV_DATA_DIR_NAME, DataDirLayout, RELEASE_DATA_DIR_NAME};
pub use platform::*;
pub use remote_print::{
    ALLOWED_PRINT_EXTENSIONS, MAX_REMOTE_PRINT_BYTES, StagedPrintJob, dispatch_os_print,
    infer_print_mime_type, pick_local_print_file, sanitize_print_file_name, stage_remote_print_job,
};
#[cfg(feature = "desktop")]
pub use security::SystemKeyringMasterKeyProvider;
pub use security::{
    Argon2Params, EncryptedSecretVault, FileAccessOperation, FileSessionTrust, HostFileAccessGuard,
    HostFileAccessPolicy, HybridMasterKeyProvider, LocalSealedKeyFileProvider,
    MAX_OFFERED_CLIPBOARD_FILES, MasterKeyProvider, MemoryMasterKeyProvider,
    NODE_IDENTITY_SEED_KEY, NodeIdentityStore, PassphraseKeyFileProvider, SessionAuditEntry,
    SessionAuditLog, UNATTENDED_PASSWORD_HASH_KEY, UnattendedPasswordStore, VAULT_SCHEMA_VERSION,
    collect_default_forbidden_roots, hash_password_argon2id, is_path_within_root,
    read_recent_audit_entries, seed_fingerprint, verify_audit_log_chain, verify_password_argon2id,
};
pub use storage::{
    CURRENT_DEVICE_DB_SCHEMA_VERSION, SettingsRecoveryState, SqliteDeviceRepository,
    TomlSettingsStore, supported_settings_schema_version,
};
pub use tutorial_ai_client::{
    TutorialStudioPersistedConfig, build_openai_polish_request_body, load_studio_config,
    resolve_effective_ai_config, save_studio_config, test_openai_ai_connection,
};
pub use tutorial_export::{export_tutorial, sanitize_file_stem};
pub use tutorial_recorder::{
    TutorialRecorderService, annotate_screenshot_click_png, annotate_screenshot_with_overlays_png,
};
#[cfg(feature = "desktop")]
pub use ui_accessibility::encode_pixels_to_thumbnail_png;
pub use ui_accessibility::{
    capture_local_screen_snapshot, classify_unix_a11y_role, classify_win32_control_role,
    encode_bytes_base64, inspect_foreground_ui_tree, parse_unix_ui_tree_lines,
};
#[cfg(feature = "desktop")]
pub use updater::take_last_update_failure_notice;
pub use whiteboard_overlay::{
    HostWhiteboardOverlay, HostWhiteboardStroke, WhiteboardOverlayModel,
    render_whiteboard_svg_snapshot,
};

/// 返回默认应用设置模板，供基础设施层存储首次初始化使用。
pub fn default_app_settings() -> AppSettings {
    AppSettings::default()
}
