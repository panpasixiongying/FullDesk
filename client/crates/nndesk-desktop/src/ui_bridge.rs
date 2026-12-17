//! 主控制台 UI 桥接根实现（`DesktopUiBridge`）：
//! - **彻底清零 `runtime_handle.block_on(...)`**：GPUI 主线程调用一律 0ms 读内存缓存或投递异步任务 + `WindowCommand` 增量刷新；
//! - 后台工作线程（`cx.background_executor()`）或无头单测线程采用 Tokio 安全的有界 `sync_channel` 等待；
//! - 打通免视频流轻量 Plane 0+3 独立文件传输、按 `device_id` 隔离的端口映射与持久化远程终端入口。
//!
//! @author kongweiguang

#[path = "ui_bridge_account_apps.rs"]
mod account_apps;
#[path = "ui_bridge_devices.rs"]
mod devices;
#[path = "ui_bridge_drivers.rs"]
mod drivers;
#[path = "ui_bridge_files_ports.rs"]
mod files_ports;
#[path = "ui_bridge_incoming.rs"]
mod incoming;
#[path = "ui_bridge_ports.rs"]
mod ports;
#[path = "ui_bridge_service.rs"]
mod service;

use std::sync::Arc;

pub use drivers::{
    map_driver_health_to_snapshot, map_driver_health_to_snapshot_with_prefs,
    sync_host_capabilities_from_driver_report, validate_external_driver_url,
};
use nndesk_application::{
    InstalledAppDescriptor, RemotePowerAction,
    ports::{storage::AppSettings, system::PlatformPermissionState, transport::DiscoveredLanPeer},
};
use nndesk_domain::{
    Device, DeviceId, LinkDiagReport, PeerNetEnvSnapshot, QuickAppLaunchMode, QuickLaunchApp,
    QuickLaunchPreset, SessionId, TransferId,
};
use nndesk_ui::{
    AccountSessionSnapshot, ConsoleLinkDiagOutcome, FsDirectoryListing, HostServiceStatusSnapshot,
    IncomingControllerSession, LocalNetProbeSnapshot, LocalNodeStatus, PeripheralDriverSnapshot,
    PortForwardRuleView, ServerProbeResult, SessionLaunchRequest, TransferProgressItem,
    UiAppBridge, UiExtraPreferences, UpdateStatusSnapshot, fork::ForkUiBridge,
};
pub(crate) use service::{await_off_gui, is_isolated_runtime, schedule_self_relaunch_and_quit};
pub use service::{map_host_service_state_to_snapshot, probe_host_service_snapshot};
use uuid::Uuid;

pub(super) use crate::runtime::map_ui_assist_auth_mode;
use crate::{
    file_browser_client::{create_local_dir, list_local_dir, list_local_roots, local_hostname},
    runtime::DesktopRuntime,
};

/// 注入 `MainConsoleView` 与 `FileTransferView` 的生产级 `UiAppBridge` 实现。
pub struct DesktopUiBridge {
    pub(crate) runtime: Arc<DesktopRuntime>,
}

impl DesktopUiBridge {
    /// 绑定桌面端组合根构造 `UiAppBridge` 实例。
    pub fn new(runtime: Arc<DesktopRuntime>) -> Arc<Self> {
        Arc::new(Self { runtime })
    }

    /// 按设备主键查找其 `EndpointIdentity` 字符串表示（零阻塞读内存缓存）。
    pub(crate) fn device_endpoint_str(&self, device_id: DeviceId) -> String {
        self.runtime
            .resolve_device_record(device_id)
            .map(|dev| dev.endpoint_id.as_str().to_owned())
            .unwrap_or_default()
    }
}

impl UiAppBridge for DesktopUiBridge {
    fn local_node_status(&self) -> LocalNodeStatus {
        self.local_node_status_impl()
    }

    fn local_share_ticket(&self) -> String {
        self.local_share_ticket_impl()
    }

    fn local_temporary_pin(&self) -> String {
        self.runtime.temporary_pin()
    }

    fn refresh_temporary_pin(&self) -> Result<String, String> {
        self.refresh_temporary_pin_impl()
    }

    fn copy_to_clipboard(&self, text: &str) -> Result<(), String> {
        self.copy_to_clipboard_impl(text)
    }

    fn devices(&self) -> Vec<Device> {
        self.devices_impl()
    }

    fn discovered_lan_peers(&self) -> Vec<DiscoveredLanPeer> {
        self.discovered_lan_peers_impl()
    }

    fn rescan_lan_peers(&self) {
        if let Some(mdns) = &self.runtime.lan_discovery {
            mdns.trigger_lan_probe();
        }
    }

    fn incoming_controllers(&self) -> Vec<IncomingControllerSession> {
        self.incoming_controllers_impl()
    }

    fn disconnect_incoming_controller(&self, session_id: SessionId) -> Result<(), String> {
        self.disconnect_incoming_controller_impl(session_id)
    }

    fn disconnect_all_incoming_controllers(&self) -> Result<(), String> {
        self.disconnect_all_incoming_controllers_impl()
    }

    fn transfers(&self) -> Vec<TransferProgressItem> {
        self.runtime.transfer_manager.list_progress_items()
    }

    fn settings(&self) -> AppSettings {
        self.runtime.cached_settings()
    }

    fn save_settings(
        &self,
        draft: AppSettings,
        expected_revision: u64,
    ) -> Result<AppSettings, String> {
        self.save_settings_impl(draft, expected_revision)
    }

    fn open_session(&self, request: SessionLaunchRequest) -> Result<(), String> {
        self.runtime
            .launch_viewer_session(request)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    fn wake_device(&self, device_id: DeviceId) -> Result<(), String> {
        self.wake_device_impl(device_id)
    }

    fn rename_device(&self, device_id: DeviceId, new_name: String) -> Result<Device, String> {
        self.rename_device_impl(device_id, new_name)
    }

    fn toggle_favorite(&self, device_id: DeviceId) -> Result<Device, String> {
        self.toggle_favorite_impl(device_id)
    }

    fn toggle_recent_target_favorite(&self, target_input: &str) -> Result<Option<Device>, String> {
        self.toggle_recent_target_favorite_impl(target_input)
    }

    fn remove_device(&self, device_id: DeviceId) -> Result<(), String> {
        self.remove_device_impl(device_id)
    }

    fn upsert_preset(
        &self,
        device_id: DeviceId,
        preset: QuickLaunchPreset,
    ) -> Result<Device, String> {
        self.upsert_preset_impl(device_id, preset)
    }

    fn send_power_action(
        &self,
        device_id: DeviceId,
        action: RemotePowerAction,
    ) -> Result<(), String> {
        self.send_power_action_impl(device_id, action)
    }

    fn open_terminal(&self, device_id: DeviceId) -> Result<(), String> {
        self.open_terminal_impl(device_id)
    }

    fn open_port_forward(&self, device_id: DeviceId) -> Result<(), String> {
        self.open_port_forward_impl(device_id)
    }

    fn start_file_upload(
        &self,
        device_id: DeviceId,
        local_paths: Vec<String>,
    ) -> Result<Vec<TransferProgressItem>, String> {
        self.start_file_upload_to_dir_impl(device_id, local_paths, "/incoming".to_owned())
    }

    fn cancel_transfer(&self, transfer_id: TransferId) -> Result<(), String> {
        self.runtime.transfer_manager.cancel_transfer(transfer_id)
    }

    fn pause_transfer(&self, transfer_id: TransferId) -> Result<(), String> {
        self.runtime.transfer_manager.pause_transfer(transfer_id)
    }

    fn resume_transfer(&self, transfer_id: TransferId) -> Result<(), String> {
        self.runtime.transfer_manager.resume_transfer(transfer_id)
    }

    fn retry_transfer(&self, transfer_id: TransferId) -> Result<TransferProgressItem, String> {
        self.retry_transfer_impl(transfer_id)
    }

    fn active_session_count(&self, device_id: &DeviceId) -> usize {
        let target_ep = self.device_endpoint_str(*device_id);
        self.runtime
            .active_sessions_for_device(*device_id, &target_ep)
            .len()
    }

    fn focus_device_session(&self, device_id: &DeviceId) -> Result<(), String> {
        self.focus_device_session_impl(*device_id)
    }

    fn disconnect_device_sessions(&self, device_id: &DeviceId) -> Result<(), String> {
        self.disconnect_device_sessions_impl(*device_id)
    }

    fn recent_assist_targets(&self) -> Vec<String> {
        self.runtime.prefs.recent_assist_targets()
    }

    fn save_recent_assist_targets(&self, targets: Vec<String>) -> Result<(), String> {
        self.runtime.prefs.save_recent_assist_targets(targets)
    }

    fn account_snapshot(&self) -> AccountSessionSnapshot {
        self.runtime.account_sync.snapshot()
    }

    fn login_account(
        &self,
        server_url: &str,
        username: &str,
        password: &str,
    ) -> Result<AccountSessionSnapshot, String> {
        self.login_account_impl(server_url, username, password)
    }

    fn register_account(
        &self,
        server_url: &str,
        username: &str,
        password: &str,
    ) -> Result<AccountSessionSnapshot, String> {
        self.register_account_impl(server_url, username, password)
    }

    fn logout_account(&self) -> Result<(), String> {
        self.logout_account_impl()
    }

    fn sync_account_devices(&self) -> Result<usize, String> {
        self.sync_account_devices_impl()
    }

    fn test_server_connection(&self, server_url: &str) -> Result<ServerProbeResult, String> {
        self.test_server_connection_impl(server_url)
    }

    fn create_assist_link(
        &self,
        access_mode: nndesk_domain::AccessMode,
        ttl_secs: u64,
        max_uses: u32,
    ) -> Result<String, String> {
        let ticket = self.local_share_ticket_impl();
        let sync = Arc::clone(&self.runtime.account_sync);
        await_off_gui(
            &self.runtime.runtime_handle,
            std::time::Duration::from_secs(8),
            async move {
                sync.create_assist_link(ticket, access_mode, ttl_secs, max_uses)
                    .await
            },
        )
    }

    fn ui_preferences(&self) -> UiExtraPreferences {
        self.runtime.prefs.ui_preferences()
    }

    fn save_ui_preferences(&self, prefs: UiExtraPreferences) -> Result<(), String> {
        self.save_ui_preferences_impl(prefs)
    }

    fn hardware_codec_status(&self) -> nndesk_ui::HardwareCodecStatusSnapshot {
        self.runtime.hardware_codec_status()
    }

    fn reprobe_hardware_codecs(&self) -> Result<nndesk_ui::HardwareCodecStatusSnapshot, String> {
        Ok(self.runtime.reprobe_hardware_codecs(true))
    }

    fn set_unattended_password(&self, password: &str) -> Result<(), String> {
        self.set_unattended_password_impl(password)
    }

    fn port_forward_rules(&self) -> Vec<PortForwardRuleView> {
        self.port_forward_rules_impl()
    }

    fn port_forward_rules_for(&self, device_id: DeviceId) -> Vec<PortForwardRuleView> {
        self.port_forward_rules_for_impl(device_id)
    }

    fn is_local_port_available(&self, local_port: u16) -> bool {
        self.is_local_port_available_impl(local_port)
    }

    fn add_port_forward_rule(
        &self,
        device_id: DeviceId,
        local_port: u16,
        remote_host: String,
        remote_port: u16,
    ) -> Result<PortForwardRuleView, String> {
        self.add_port_forward_rule_impl(device_id, local_port, remote_host, remote_port)
    }

    fn add_port_forward_rule_named(
        &self,
        device_id: DeviceId,
        name: Option<String>,
        local_port: u16,
        remote_host: String,
        remote_port: u16,
    ) -> Result<PortForwardRuleView, String> {
        self.add_port_forward_rule_named_impl(device_id, name, local_port, remote_host, remote_port)
    }

    fn toggle_port_forward_rule(
        &self,
        device_id: DeviceId,
        rule_id: Uuid,
        enabled: bool,
    ) -> Result<PortForwardRuleView, String> {
        self.toggle_port_forward_rule_impl(device_id, rule_id, enabled)
    }

    fn remove_port_forward_rule(&self, rule_id: Uuid) -> Result<(), String> {
        self.remove_port_forward_rule_impl(rule_id)
    }

    fn apply_custom_relay(&self, relay_url: &str) -> Result<AppSettings, String> {
        self.apply_custom_relay_impl(relay_url)
    }

    fn platform_permission_state(&self) -> PlatformPermissionState {
        self.runtime.permission_checker.check_permissions()
    }

    fn open_permission_settings(&self, permission: &str) -> Result<(), String> {
        let _ = self
            .runtime
            .permission_checker
            .request_missing_permissions();
        self.runtime
            .permission_checker
            .open_permission_settings(permission)
            .map_err(|err| err.to_string())
    }

    /// 直接转交完整目录，避免旧描述符丢失检索字段。
    fn list_remote_apps_v2(
        &self,
        device_id: DeviceId,
    ) -> Result<Vec<nndesk_application::ports::system::RemoteAppCatalogEntry>, String> {
        DesktopUiBridge::list_remote_apps_v2(self, device_id)
    }

    /// 独立模式使用专用目录，保持与宿主可附着目标一致。
    fn list_remote_standalone_apps(
        &self,
        device_id: DeviceId,
    ) -> Result<Vec<nndesk_application::ports::system::RemoteAppCatalogEntry>, String> {
        DesktopUiBridge::list_remote_standalone_apps(self, device_id)
    }

    /// 图标与目录独立，图标失败不阻塞勾选。
    fn fetch_remote_app_icons(
        &self,
        device_id: DeviceId,
        paths: Vec<String>,
    ) -> Result<std::collections::HashMap<String, Vec<u8>>, String> {
        DesktopUiBridge::fetch_remote_app_icons(self, device_id, paths)
    }

    /// 委托单笔事务，失败时选择器仍持有原始选择。
    fn batch_add_quick_apps(
        &self,
        device_id: DeviceId,
        mode: QuickAppLaunchMode,
        apps: Vec<QuickLaunchApp>,
    ) -> Result<Device, String> {
        DesktopUiBridge::batch_add_quick_apps(self, device_id, mode, apps)
    }

    /// 仅改动目标模式，禁止回写整份设备快照。
    fn reorder_quick_apps(
        &self,
        device_id: DeviceId,
        mode: QuickAppLaunchMode,
        ordered_ids: Vec<Uuid>,
    ) -> Result<Device, String> {
        DesktopUiBridge::reorder_quick_apps(self, device_id, mode, ordered_ids)
    }

    /// 以持久化成功作为页签切换的确认。
    fn set_device_last_app_tab(
        &self,
        device_id: DeviceId,
        mode: QuickAppLaunchMode,
    ) -> Result<(), String> {
        DesktopUiBridge::set_device_last_app_tab(self, device_id, mode)
    }

    /// 独立会话拥有独立入口，不隐式复用桌面启动。
    fn launch_standalone_app(
        &self,
        device_id: DeviceId,
        app: QuickLaunchApp,
    ) -> Result<(), String> {
        DesktopUiBridge::launch_standalone_app(self, device_id, app)
    }

    fn upsert_quick_app(&self, device_id: DeviceId, app: QuickLaunchApp) -> Result<Device, String> {
        self.upsert_quick_app_impl(device_id, app)
    }

    fn remove_quick_app(&self, device_id: DeviceId, app_id: Uuid) -> Result<Device, String> {
        self.remove_quick_app_impl(device_id, app_id)
    }

    fn list_remote_installed_apps(
        &self,
        device_id: DeviceId,
    ) -> Result<Vec<InstalledAppDescriptor>, String> {
        self.list_remote_installed_apps_impl(device_id)
    }

    fn launch_quick_app(&self, device_id: DeviceId, app: QuickLaunchApp) -> Result<(), String> {
        self.launch_quick_app_impl(device_id, app)
    }

    fn open_file_transfer_window(&self, device_id: DeviceId) -> Result<(), String> {
        self.open_file_transfer_window_impl(device_id)
    }

    fn local_hostname(&self) -> String {
        local_hostname()
    }

    fn list_local_roots(&self) -> Result<FsDirectoryListing, String> {
        list_local_roots()
    }

    fn list_local_dir(&self, path: &str) -> Result<FsDirectoryListing, String> {
        list_local_dir(path)
    }

    fn create_local_dir(&self, parent_path: &str, name: &str) -> Result<String, String> {
        create_local_dir(parent_path, name)
    }

    fn list_remote_roots(&self, device_id: DeviceId) -> Result<FsDirectoryListing, String> {
        self.list_remote_roots_impl(device_id)
    }

    fn list_remote_dir(
        &self,
        device_id: DeviceId,
        path: &str,
    ) -> Result<FsDirectoryListing, String> {
        self.list_remote_dir_impl(device_id, path)
    }

    fn create_remote_dir(
        &self,
        device_id: DeviceId,
        parent_path: &str,
        name: &str,
    ) -> Result<String, String> {
        self.create_remote_dir_impl(device_id, parent_path, name)
    }

    fn start_file_upload_to_dir(
        &self,
        device_id: DeviceId,
        local_paths: Vec<String>,
        remote_dir: String,
    ) -> Result<Vec<TransferProgressItem>, String> {
        self.start_file_upload_to_dir_impl(device_id, local_paths, remote_dir)
    }

    fn start_file_download_to_dir(
        &self,
        device_id: DeviceId,
        remote_paths: Vec<String>,
        local_dir: String,
    ) -> Result<Vec<TransferProgressItem>, String> {
        self.start_file_download_to_dir_impl(device_id, remote_paths, local_dir)
    }

    fn pause_all_transfers(&self) -> Result<(), String> {
        self.runtime.transfer_manager.pause_all()
    }
    fn resume_all_transfers(&self) -> Result<(), String> {
        self.runtime.transfer_manager.resume_all()
    }
    fn cancel_all_transfers(&self) -> Result<(), String> {
        self.runtime.transfer_manager.cancel_all()
    }
    fn clear_finished_transfers(&self) -> Result<(), String> {
        self.runtime.transfer_manager.clear_finished()
    }
    fn update_status(&self) -> UpdateStatusSnapshot {
        self.runtime.update_manager.status_snapshot()
    }
    fn check_for_updates(&self) -> Result<(), String> {
        self.runtime.update_manager.check_for_updates()
    }
    fn download_update(&self) -> Result<(), String> {
        self.runtime.update_manager.download_update()
    }
    fn cancel_update_download(&self) -> Result<(), String> {
        self.runtime.update_manager.cancel_download()
    }
    fn install_update_and_restart(&self) -> Result<(), String> {
        self.runtime.update_manager.install_and_restart()
    }
    fn open_releases_page(&self) -> Result<(), String> {
        self.runtime.update_manager.open_releases_page()
    }
    fn peripheral_driver_snapshot(&self) -> PeripheralDriverSnapshot {
        self.peripheral_driver_snapshot_impl()
    }
    fn refresh_peripheral_drivers(&self) -> Result<PeripheralDriverSnapshot, String> {
        self.refresh_peripheral_drivers_impl()
    }
    fn install_virtual_display_driver(&self) -> Result<String, String> {
        self.install_virtual_display_driver_impl()
    }
    fn enable_steam_virtual_audio(&self) -> Result<String, String> {
        self.enable_steam_virtual_audio_impl()
    }
    fn open_external_driver_url(&self, url: &str) -> Result<(), String> {
        self.open_external_driver_url_impl(url)
    }
    fn host_service_status(&self) -> HostServiceStatusSnapshot {
        self.host_service_status_impl()
    }
    fn enable_host_service(&self) -> Result<String, String> {
        self.enable_host_service_impl()
    }
    fn disable_host_service(&self) -> Result<String, String> {
        self.disable_host_service_impl()
    }
    fn upgrade_host_service(&self) -> Result<String, String> {
        self.upgrade_host_service_impl()
    }
    fn local_net_env_snapshot(&self) -> PeerNetEnvSnapshot {
        self.local_net_env_snapshot_impl()
    }
    fn local_net_probe_snapshot(&self) -> LocalNetProbeSnapshot {
        self.local_net_probe_snapshot_impl()
    }
    fn run_link_diagnostics(&self) -> Result<(LinkDiagReport, bool), String> {
        self.run_link_diagnostics_impl()
    }
    fn run_console_link_diagnostics(&self) -> Result<ConsoleLinkDiagOutcome, String> {
        self.run_console_link_diagnostics_impl()
    }
    fn mcp_control_level(&self) -> nndesk_domain::McpControlLevel {
        self.runtime.mcp_human_pause.authorized_mode()
    }
    fn mcp_is_paused(&self) -> bool {
        self.runtime.mcp_human_pause.is_paused()
    }
    fn set_mcp_control_level(&self, level: nndesk_domain::McpControlLevel) -> Result<(), String> {
        self.runtime.mcp_human_pause.set_authorized_mode(level);
        Ok(())
    }
    fn set_mcp_paused(&self, paused: bool) -> Result<(), String> {
        if paused {
            self.runtime.mcp_human_pause.mark_human_input();
        } else {
            self.runtime.mcp_human_pause.human_resume();
        }
        Ok(())
    }
    fn mcp_client_config_json(&self) -> String {
        let (primary, legacy) = if cfg!(windows) {
            ("FullDesk-mcp.exe", "nndesk-mcp.exe")
        } else {
            ("FullDesk-mcp", "nndesk-mcp")
        };
        let mcp_exe = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                let dir = exe.parent()?;
                let p_new = dir.join(primary);
                if p_new.is_file() {
                    return Some(p_new);
                }
                let p_old = dir.join(legacy);
                if p_old.is_file() {
                    return Some(p_old);
                }
                Some(p_new)
            })
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| primary.to_owned());
        serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": {
                "fulldesk": {
                    "command": mcp_exe,
                    "args": []
                }
            }
        }))
        .unwrap_or_default()
    }
    fn device_live_preview_stats(&self, device_id: &DeviceId) -> Option<(u32, u32, u32, u32)> {
        let sessions = self
            .runtime
            .viewer_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let session = sessions
            .iter()
            .find(|s| s.device_id() == Some(*device_id))?;
        let snap = session.snapshot();
        let (w, h) = session
            .last_frame_snapshot()
            .map(|f| (f.width, f.height))
            .unwrap_or((1920, 1080));
        let fps_x10 = (snap.telemetry.fps.max(0.0) * 10.0).round() as u32;
        Some((w, h, fps_x10, snap.telemetry.rtt_ms))
    }
    fn device_live_thumbnail_png(&self, device_id: &DeviceId) -> Option<Vec<u8>> {
        let session = {
            let sessions = self
                .runtime
                .viewer_sessions
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            sessions
                .iter()
                .find(|s| s.device_id() == Some(*device_id))
                .cloned()?
        };
        let now_ms = nndesk_infrastructure::now_unix_ms();
        let cached = session.latest_thumbnail_png();
        let stale_or_missing = cached
            .as_ref()
            .is_none_or(|(_, _, png, ts)| png.is_empty() || now_ms.saturating_sub(*ts) >= 2_500);
        // 严禁在 UI 线程同步拷贝整帧或做 PNG 编码：缓存缺失或过期时仅异步触发后台单飞编码，本次直接返回已有缓存。
        if stale_or_missing && session.try_begin_local_thumbnail_encode(now_ms, 2_500) {
            let session_bg = Arc::clone(&session);
            self.runtime.runtime_handle.spawn_blocking(move || {
                if let Some(frame) = session_bg.last_frame_snapshot() {
                    let is_bgra = matches!(
                        frame.pixel_format,
                        nndesk_application::ports::media::PixelFormat::Bgra8
                    );
                    if let Ok((w, h, png)) = nndesk_infrastructure::encode_pixels_to_thumbnail_png(
                        &frame.data,
                        frame.width,
                        frame.height,
                        is_bgra,
                        320,
                    ) {
                        session_bg.store_thumbnail_frame(
                            w as u16,
                            h as u16,
                            png,
                            nndesk_infrastructure::now_unix_ms(),
                        );
                    }
                }
                session_bg.finish_local_thumbnail_encode();
            });
        }
        cached.and_then(|(_, _, png, _)| (!png.is_empty()).then_some(png))
    }
    fn request_screen_wall_thumbnails(&self, device_ids: Vec<DeviceId>) {
        let sessions: Vec<_> = {
            let guard = self
                .runtime
                .viewer_sessions
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard
                .iter()
                .filter(|s| s.device_id().is_some_and(|id| device_ids.contains(&id)))
                .cloned()
                .collect()
        };
        for session in sessions {
            if let Some(transport) = session.active_transport() {
                let legacy_request = nndesk_application::ControlMessage::ThumbnailRequest {
                    width: 320,
                    height: 180,
                    quality: 72,
                };
                let fork_frame = session
                    .orchestrator
                    .remote_capabilities_ext()
                    .and_then(|ext| {
                        nndesk_protocol::ForkMessage::frame_for_peer(
                            &legacy_request,
                            ext.feature_bits,
                        )
                    });
                self.runtime.runtime_handle.spawn(async move {
                    let result = if let Some(frame) = fork_frame.as_ref() {
                        transport.send_fork_stream_frame(frame).await
                    } else {
                        transport.send_control(&legacy_request).await
                    };
                    let _ = result;
                });
            }
        }
    }
    fn probe_uu_best_relay(&self) -> Result<String, String> {
        let (uu_cfg, stealth_knock_token) = {
            let settings = self
                .runtime
                .cached_settings
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            (
                settings.uu_engine.clone(),
                settings.stealth_knock_token.clone(),
            )
        };
        let server_url = self.runtime.prefs.ui_preferences().server_url;
        let server_url = server_url.trim().to_owned();
        if server_url.is_empty() {
            return Err("请先在账号/网络设置中填写自托管服务器地址".to_owned());
        }
        let outcome =
            self.runtime
                .runtime_handle
                .block_on(nndesk_transport::discover_and_select_best_relay(
                    &server_url,
                    &uu_cfg,
                    128,
                    stealth_knock_token.as_deref(),
                ));
        match outcome {
            nndesk_transport::RelayDiscoveryOutcome::ClassicPassthrough => {
                Ok("当前处于「经典原生」链路模式，已跳过 NN 多中继评分".to_owned())
            }
            nndesk_transport::RelayDiscoveryOutcome::Unavailable => Err(format!(
                "未能从 `{server_url}/api/v1/relays` 获取可用中继节点"
            )),
            nndesk_transport::RelayDiscoveryOutcome::Selected {
                url,
                score,
                total_rtt_ms,
                best_qos_port,
                ..
            } => {
                let port_note = best_qos_port
                    .map(|p| format!(" · 优选 QoS 端口 :{p}"))
                    .unwrap_or_default();
                Ok(format!(
                    "已择优中继 {url}（{score} 分 · {total_rtt_ms}ms{port_note}）"
                ))
            }
        }
    }
    fn faketcp_env_summary(&self) -> (bool, bool, String, String) {
        let env = nndesk_infrastructure::probe_faketcp_environment();
        (
            env.raw_capture_ready,
            env.firewall_rst_guard_ready,
            env.summary,
            env.guidance,
        )
    }
    fn faketcp_rst_guard_rules(&self, server_addr: &str) -> String {
        let (ip, port) = parse_faketcp_host_port(server_addr);
        nndesk_infrastructure::generate_rst_guard_rules(cfg!(windows), &ip, port)
    }
    fn faketcp_live_carrier_badge(&self) -> (bool, String) {
        match nndesk_transport::probe_raw_faketcp_runtime() {
            Ok(kind) => (true, format!("{} 就绪", kind.label())),
            Err(reason) => (false, format!("TLS-TCP 回退 · {reason}")),
        }
    }
    fn apply_faketcp_rst_guard(&self, server_addr: &str) -> Result<String, String> {
        let (ip, port) = parse_faketcp_host_port(server_addr);
        nndesk_infrastructure::apply_windows_rst_guard_rule(&ip, port)
    }
    fn remove_faketcp_rst_guard(&self) -> Result<String, String> {
        nndesk_infrastructure::remove_windows_rst_guard_rule()
    }
    fn carrier_handoff_snapshot(&self) -> nndesk_domain::CarrierHandoffSnapshot {
        self.runtime.carrier_handoff.snapshot()
    }
    fn switch_transport_protocol_smooth(
        &self,
        mode: nndesk_domain::LinkAlgorithmMode,
    ) -> Result<nndesk_domain::CarrierHandoffSnapshot, String> {
        let rt = Arc::clone(&self.runtime);
        let res = await_off_gui(
            &self.runtime.runtime_handle,
            std::time::Duration::from_secs(18),
            async move { rt.switch_transport_protocol_smooth(mode).await },
        );
        if let Ok(ref snap) = res {
            let _ = self.runtime.session_audit.record(
                "console-transport",
                "local-user",
                "switch_transport_protocol",
                &format!("mode={} epoch={}", mode.label(), snap.epoch),
            );
        }
        res
    }
    fn active_total_session_count(&self) -> usize {
        self.runtime
            .viewer_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }
    fn list_team_groups(&self) -> Result<Vec<nndesk_ui::TeamGroupView>, String> {
        let sync = Arc::clone(&self.runtime.account_sync);
        await_off_gui(
            &self.runtime.runtime_handle,
            std::time::Duration::from_secs(8),
            async move { sync.list_team_groups().await },
        )
    }
    fn create_team_group(&self, name: &str) -> Result<nndesk_ui::TeamGroupView, String> {
        let sync = Arc::clone(&self.runtime.account_sync);
        let owned = name.to_owned();
        let res = await_off_gui(
            &self.runtime.runtime_handle,
            std::time::Duration::from_secs(8),
            async move { sync.create_team_group(&owned).await },
        );
        if let Ok(ref g) = res {
            let _ = self.runtime.session_audit.record(
                "team-rbac",
                "local-user",
                "create_team_group",
                &format!("group={} role={}", g.name, g.my_role),
            );
        }
        res
    }
    fn upsert_team_group_member(
        &self,
        group_id: &str,
        username: &str,
        role: &str,
    ) -> Result<(), String> {
        let sync = Arc::clone(&self.runtime.account_sync);
        let gid = group_id.to_owned();
        let user = username.to_owned();
        let r = role.to_owned();
        let res = await_off_gui(
            &self.runtime.runtime_handle,
            std::time::Duration::from_secs(8),
            async move { sync.upsert_team_group_member(&gid, &user, &r).await },
        );
        if res.is_ok() {
            let _ = self.runtime.session_audit.record(
                "team-rbac",
                "local-user",
                "upsert_team_member",
                &format!("group_id={group_id} user={username} role={role}"),
            );
        }
        res
    }
    fn bind_device_to_team_group(&self, group_id: &str, endpoint_id: &str) -> Result<(), String> {
        let sync = Arc::clone(&self.runtime.account_sync);
        let gid = group_id.to_owned();
        let ep = endpoint_id.to_owned();
        let res = await_off_gui(
            &self.runtime.runtime_handle,
            std::time::Duration::from_secs(8),
            async move { sync.bind_device_to_team_group(&gid, &ep).await },
        );
        if res.is_ok() {
            let _ = self.runtime.session_audit.record(
                "team-rbac",
                "local-user",
                "bind_group_device",
                &format!("group_id={group_id} endpoint={endpoint_id}"),
            );
        }
        res
    }
    fn inspect_session_audit_log(&self) -> nndesk_ui::SessionAuditReport {
        let path = self.runtime.session_audit.path();
        if !path.exists() {
            return nndesk_ui::SessionAuditReport {
                chain_valid: true,
                verified_count: 0,
                error: None,
                recent_entries: Vec::new(),
            };
        }
        let (chain_valid, verified_count, error) =
            match nndesk_infrastructure::verify_audit_log_chain(path) {
                Ok(count) => (true, count, None),
                Err(err) => (false, 0, Some(err)),
            };
        let recent_entries = nndesk_infrastructure::read_recent_audit_entries(path, 12)
            .into_iter()
            .map(|e| nndesk_ui::SessionAuditEntryView {
                seq: e.seq,
                ts_ms: e.ts_ms,
                session_id: e.session_id,
                actor: e.actor,
                action: e.action,
                detail: e.detail,
                hash_prefix: e.entry_hash.chars().take(12).collect(),
            })
            .collect();
        nndesk_ui::SessionAuditReport {
            chain_valid,
            verified_count,
            error,
            recent_entries,
        }
    }
    fn record_session_audit_event(
        &self,
        session_id: &str,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<(), String> {
        self.runtime
            .session_audit
            .record(session_id, actor, action, detail)
            .map(|_| ())
    }
    fn tutorial_studio_snapshot(&self) -> nndesk_domain::TutorialStudioSnapshot {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_studio_snapshot()
    }
    fn tutorial_start_recording(
        &self,
        title: Option<&str>,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_start_recording(title)
    }
    fn tutorial_toggle_pause(&self) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_toggle_pause()
    }
    fn tutorial_stop_and_generate(&self) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_stop_and_generate()
    }
    fn tutorial_capture_manual_step(
        &self,
        note: Option<&str>,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_capture_manual_step(note)
    }
    fn tutorial_ai_polish(&self) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_ai_polish()
    }
    fn tutorial_update_meta(
        &self,
        title: &str,
        summary: Option<&str>,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_update_meta(title, summary)
    }
    fn tutorial_update_step_text(
        &self,
        step_id: Uuid,
        title: &str,
        description: &str,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_update_step_text(step_id, title, description)
    }
    fn tutorial_move_step(
        &self,
        step_id: Uuid,
        delta: i32,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_move_step(step_id, delta)
    }
    fn tutorial_remove_step(
        &self,
        step_id: Uuid,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_remove_step(step_id)
    }
    fn tutorial_open(&self, id: Uuid) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_open(id)
    }
    fn tutorial_close_active(&self) -> nndesk_domain::TutorialStudioSnapshot {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_close_active()
    }
    fn tutorial_delete(&self, id: Uuid) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_delete(id)
    }
    fn tutorial_step_screenshot_png(&self, tutorial_id: Uuid, file_name: &str) -> Option<Vec<u8>> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_step_screenshot_png(tutorial_id, file_name)
    }
    fn tutorial_export(
        &self,
        format: nndesk_domain::TutorialExportFormat,
    ) -> Result<(String, nndesk_domain::TutorialStudioSnapshot), String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime)).tutorial_export(format)
    }
    fn tutorial_reveal_export(&self, path: &str) -> Result<(), String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_reveal_export(path)
    }
    fn tutorial_update_video_config(
        &self,
        config: nndesk_domain::TutorialVideoRecordConfig,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_update_video_config(config)
    }
    fn tutorial_update_ai_config(
        &self,
        config: nndesk_domain::TutorialAiConfig,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_update_ai_config(config)
    }
    fn tutorial_test_ai_connection(
        &self,
        config: nndesk_domain::TutorialAiConfig,
    ) -> Result<String, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_test_ai_connection(config)
    }
    fn tutorial_list_record_windows(&self) -> Vec<nndesk_domain::TutorialRecordWindowTarget> {
        crate::fork::enumerate_visible_record_windows()
    }
    fn tutorial_toggle_live_camera_zoom(
        &self,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_toggle_live_camera_zoom()
    }
    fn tutorial_update_video_timeline(
        &self,
        segments: Vec<nndesk_domain::ZoomTimelineSegment>,
        rerender: bool,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        crate::fork::DesktopForkUiBridge::new(Arc::clone(&self.runtime))
            .tutorial_update_video_timeline(segments, rerender)
    }
    fn ai_agent_snapshot(&self) -> nndesk_domain::AiAgentSessionSnapshot {
        self.runtime.ai_agent.snapshot(&self.runtime)
    }
    fn ai_agent_active_remote_targets(&self) -> Vec<(String, String)> {
        let sessions = self
            .runtime
            .viewer_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        sessions
            .iter()
            .rev()
            .filter(|s| !s.snapshot().phase.is_terminal())
            .map(|s| {
                let id = s
                    .device_id()
                    .map(|d| d.0.to_string())
                    .unwrap_or_else(|| s.effective_device_id().0.to_string());
                (id, s.device_name())
            })
            .collect()
    }
    fn ai_agent_set_exec_mode(
        &self,
        mode: nndesk_domain::AiAgentExecMode,
    ) -> nndesk_domain::AiAgentSessionSnapshot {
        self.runtime.ai_agent.set_exec_mode(mode, &self.runtime)
    }
    fn ai_agent_set_target_scope(
        &self,
        scope: nndesk_domain::AiAgentTargetScope,
    ) -> nndesk_domain::AiAgentSessionSnapshot {
        self.runtime.ai_agent.set_target_scope(scope, &self.runtime)
    }
    fn ai_agent_start_task(
        &self,
        req: nndesk_domain::AiAgentRunRequest,
    ) -> Result<nndesk_domain::AiAgentSessionSnapshot, String> {
        self.runtime
            .ai_agent
            .start_task(Arc::clone(&self.runtime), req)
    }
    fn ai_agent_stop(&self) -> nndesk_domain::AiAgentSessionSnapshot {
        self.runtime
            .ai_agent
            .stop(&self.runtime, Some("已人工中止 AI 控屏任务"))
    }
    fn ai_agent_confirm_pending(
        &self,
        confirm_id: &str,
        approved: bool,
    ) -> Result<nndesk_domain::AiAgentSessionSnapshot, String> {
        self.runtime
            .ai_agent
            .confirm_pending(confirm_id, approved, &self.runtime)
    }
    fn ai_agent_clear_history(&self) -> nndesk_domain::AiAgentSessionSnapshot {
        self.runtime.ai_agent.clear_history(&self.runtime)
    }
    fn export_console_diagnostics(&self) -> Result<String, String> {
        crate::diagnostics_export::export_console_diagnostics(&self.runtime, self)
    }
    fn test_dev_log_sink(&self, sink_addr: &str) -> Result<String, String> {
        let token = self.runtime.cached_settings().fork.dev_log_token;
        nndesk_infrastructure::test_dev_log_sink_with_token(
            sink_addr,
            (!token.trim().is_empty()).then_some(token.as_str()),
            "desktop",
        )
    }
    fn test_dev_log_sink_with_token(
        &self,
        sink_addr: &str,
        token: &str,
    ) -> Result<String, String> {
        nndesk_infrastructure::test_dev_log_sink_with_token(
            sink_addr,
            (!token.trim().is_empty()).then_some(token),
            "desktop",
        )
    }
    // [FORK-SEAM:ui-fork-bridge] 返回 Fork 扩展子桥接实例
    fn fork_bridge(&self) -> Option<Arc<dyn ForkUiBridge>> {
        Some(Arc::new(crate::fork::DesktopForkUiBridge::new(Arc::clone(
            &self.runtime,
        ))))
    }
}

/// 解析 Fake-TCP 服务端 `IP:Port` 字符串（缺失端口时回退 `443`）。
fn parse_faketcp_host_port(server_addr: &str) -> (String, u16) {
    let trimmed = server_addr.trim();
    if let Ok(sock) = trimmed.parse::<std::net::SocketAddr>() {
        (sock.ip().to_string(), sock.port())
    } else if let Some((h, p)) = trimmed.rsplit_once(':') {
        (
            h.trim_matches(['[', ']']).to_owned(),
            p.parse::<u16>().unwrap_or(443),
        )
    } else if !trimmed.is_empty() {
        (trimmed.to_owned(), 443)
    } else {
        ("203.0.113.10".to_owned(), 443)
    }
}
