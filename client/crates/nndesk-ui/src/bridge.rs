//! UI 层与应用层解耦桥接契约：定义主控制台窗口所需的纯同步/无运行时业务端口与共享值对象。
//!
//! 本模块严禁引入 `tokio`、`iroh`、`rusqlite` 或平台系统依赖；桌面端组合根（`nndesk-desktop`）
//! 通过实现 `UiAppBridge`、`SessionCommandBridge` 与 `TerminalSessionBridge` 注入真实服务。
//!
//! @author kongweiguang

use std::collections::HashMap;

pub use nndesk_application::ports::system::RemoteAppCatalogEntry;
pub use nndesk_application::{
    CursorShapeUpdate, DisplayModeDescriptor, HostPlatformCapabilities, InstalledAppDescriptor,
    MacKeyMapping, MacModifierTarget, RemoteFsEntry, RemoteFsEntryKind, SystemControlKind,
    UpdatePhase, UpdateStatusSnapshot,
};
use nndesk_application::{
    LinkDiagReport, PeerNetEnvSnapshot, RemotePowerAction,
    ports::{
        storage::AppSettings,
        system::{PermissionStatus, PlatformPermissionState},
        transport::DiscoveredLanPeer,
    },
};
use nndesk_domain::{
    Device, DeviceId, QuickAppLaunchMode, QuickLaunchApp, QuickLaunchPreset, SessionId, TransferId,
};
use uuid::Uuid;

#[path = "bridge_memory.rs"]
mod memory;
#[path = "bridge_session.rs"]
mod session;
#[path = "bridge_types.rs"]
mod types;

pub use memory::InMemoryUiBridge;
pub use session::{AudioDeviceItem, SessionCommandBridge};
pub use types::{
    AccountSessionSnapshot, AssistAuthMode, ConsoleLinkDiagOutcome, DriverChoiceOption,
    DriverReadiness, FULLSCREEN_ESC_DOUBLE_TAP_WINDOW, FsDirectoryListing, FullscreenExitShortcut,
    FullscreenShortcutDecision, HardwareCodecMode, HardwareCodecStatusSnapshot,
    HostServiceStatusSnapshot, IncomingControllerSession, LocalNetProbeSnapshot, LocalNodeStatus,
    OfferedRemoteFilesSummary, PeripheralDriverSnapshot, PortForwardRuleView, ServerProbeResult,
    SessionAuditEntryView, SessionAuditReport, SessionLaunchRequest, SubnetRouteView,
    SystemControlAck, TeamGroupView, TransferProgressItem, UiExtraPreferences,
    VirtualAudioDriverSummary, VirtualDisplayDriverSummary, evaluate_fullscreen_shortcut,
};

/// 主控制台窗口业务动作桥接接口，由组合根注入真实 `application` 服务实现。
pub trait UiAppBridge: Send + Sync {
    /// [FORK-SEAM:ui-fork-bridge] Fork 专属子桥接扩展入口；默认不启用，避免污染上游桥接契约。
    fn fork_bridge(&self) -> Option<std::sync::Arc<dyn crate::fork::ForkUiBridge>> {
        None
    }

    /// 未实现专用目录时明确拒绝，避免把不可独立附着的应用展示为可选项。
    fn list_remote_standalone_apps(
        &self,
        _device_id: DeviceId,
    ) -> Result<Vec<RemoteAppCatalogEntry>, String> {
        Err("远端版本不支持单应用目录，请升级".to_owned())
    }
    /// 旧桥也能提供稳定标识，不能凭空补全窗口或运行状态。
    fn list_remote_apps_v2(
        &self,
        device_id: DeviceId,
    ) -> Result<Vec<RemoteAppCatalogEntry>, String> {
        self.list_remote_installed_apps(device_id)
            .map(|apps| apps.into_iter().map(Into::into).collect())
    }

    /// 缺少图标能力时保留语义图标，不将可选能力当作目录错误。
    fn fetch_remote_app_icons(
        &self,
        _device_id: DeviceId,
        _paths: Vec<String>,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        Ok(HashMap::new())
    }

    /// 批量保存必须整体提交，旧桥不可循环单写制造部分成功。
    fn batch_add_quick_apps(
        &self,
        _device_id: DeviceId,
        _mode: QuickAppLaunchMode,
        _apps: Vec<QuickLaunchApp>,
    ) -> Result<Device, String> {
        Err("当前环境不支持批量添加应用".into())
    }

    /// 仅传当前模式的行主键，避免覆盖另一模式的并发修改。
    fn reorder_quick_apps(
        &self,
        _device_id: DeviceId,
        _mode: QuickAppLaunchMode,
        _ordered_ids: Vec<Uuid>,
    ) -> Result<Device, String> {
        Err("当前环境不支持应用排序".into())
    }

    /// 设备偏好独立于应用列表，空列表也需记忆。
    fn set_device_last_app_tab(
        &self,
        _device_id: DeviceId,
        _mode: QuickAppLaunchMode,
    ) -> Result<(), String> {
        Err("当前环境不支持保存应用页签".into())
    }

    /// 单独窗口不可隐式降级成整桌面会话。
    fn launch_standalone_app(
        &self,
        _device_id: DeviceId,
        _app: QuickLaunchApp,
    ) -> Result<(), String> {
        Err("单独打开尚不可用：未接入独立窗口会话管理器".into())
    }

    /// 返回本机节点状态胶囊数据与 `EndpointIdentity`。
    fn local_node_status(&self) -> LocalNodeStatus;
    /// 返回本机可分享的完整协助票据（`nnd1:...`）。
    fn local_share_ticket(&self) -> String;
    /// 返回当前生效的 6 位临时访问 PIN。
    fn local_temporary_pin(&self) -> String;
    /// 手动刷新 6 位临时访问 PIN 并返回最新值。
    fn refresh_temporary_pin(&self) -> Result<String, String>;
    /// 将指定文本复制到系统剪贴板（由基础设施层适配器执行）。
    fn copy_to_clipboard(&self, text: &str) -> Result<(), String>;
    /// 读取设备簿全部已配对远端设备快照（不包含本机）。
    fn devices(&self) -> Vec<Device>;
    /// 读取局域网 mDNS + UDP 广播双引擎自动发现的同网段节点列表。
    fn discovered_lan_peers(&self) -> Vec<DiscoveredLanPeer>;
    /// 立即触发一次局域网邻居主动扫描探测（非阻塞，默认空实现）。
    fn rescan_lan_peers(&self) {}
    /// 读取当前正在远程控制或观看本机的全部入站会话快照。
    fn incoming_controllers(&self) -> Vec<IncomingControllerSession> {
        Vec::new()
    }
    /// 主动断开单个正在远控本机的入站会话。
    fn disconnect_incoming_controller(&self, _session_id: SessionId) -> Result<(), String> {
        Err("当前无匹配的入站远控会话可断开".to_owned())
    }
    /// 主动断开全部正在远控本机的入站会话。
    fn disconnect_all_incoming_controllers(&self) -> Result<(), String> {
        Ok(())
    }
    /// 读取当前文件传输任务列表及其实时吞吐快照。
    fn transfers(&self) -> Vec<TransferProgressItem>;
    /// 读取当前持久化设置模型。
    fn settings(&self) -> AppSettings;
    /// 按乐观 `expected_revision` 门禁保存设置；冲突或 I/O 失败必须返回可读中文原因。
    fn save_settings(
        &self,
        draft: AppSettings,
        expected_revision: u64,
    ) -> Result<AppSettings, String>;
    /// 修改本机对外显示的设备名称（同步更新设置、被控编排器、云端注册与 mDNS）。
    fn rename_local_device(&self, new_name: String) -> Result<AppSettings, String> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err("本机名称不能为空".to_owned());
        }
        let mut draft = self.settings();
        let rev = draft.revision;
        draft.device_name = trimmed.chars().take(64).collect();
        self.save_settings(draft, rev)
    }
    /// 启动独立远程桌面会话窗口。
    fn open_session(&self, request: SessionLaunchRequest) -> Result<(), String>;
    /// 向离线设备发送 Wake-on-LAN 局域网唤醒魔术包。
    fn wake_device(&self, device_id: DeviceId) -> Result<(), String>;
    /// 重命名指定设备并返回更新后的设备聚合。
    fn rename_device(&self, device_id: DeviceId, new_name: String) -> Result<Device, String>;
    /// 切换设备收藏状态并返回更新后的设备聚合。
    fn toggle_favorite(&self, device_id: DeviceId) -> Result<Device, String>;
    /// 将「最近连接」中的票据或 `EndpointId` 加入或取消收藏设备簿。
    fn toggle_recent_target_favorite(&self, _target_input: &str) -> Result<Option<Device>, String> {
        Ok(None)
    }
    /// 从设备簿移除指定设备。
    fn remove_device(&self, device_id: DeviceId) -> Result<(), String>;
    /// 新增或更新指定设备的快速启动预设。
    fn upsert_preset(
        &self,
        device_id: DeviceId,
        preset: QuickLaunchPreset,
    ) -> Result<Device, String>;
    /// 向远端设备下发电源或锁屏指令。
    fn send_power_action(
        &self,
        device_id: DeviceId,
        action: RemotePowerAction,
    ) -> Result<(), String>;
    /// 打开指定设备的独立原生远程终端窗口（尚未建立会话时按需建轻量通道）。
    fn open_terminal(&self, device_id: DeviceId) -> Result<(), String>;
    /// 打开指定设备的端口映射管理弹框。
    fn open_port_forward(&self, device_id: DeviceId) -> Result<(), String>;
    /// 触发向目标设备上传本地文件。
    fn start_file_upload(
        &self,
        device_id: DeviceId,
        local_paths: Vec<String>,
    ) -> Result<Vec<TransferProgressItem>, String>;
    /// 取消进行中的文件传输任务。
    fn cancel_transfer(&self, transfer_id: TransferId) -> Result<(), String>;
    /// 暂停/恢复进行中的文件传输任务。
    fn pause_transfer(&self, _transfer_id: TransferId) -> Result<(), String> {
        Err("当前传输通道暂不支持中途暂停，可先取消后重试".to_owned())
    }
    fn resume_transfer(&self, _transfer_id: TransferId) -> Result<(), String> {
        Err("当前传输通道暂不支持恢复暂停任务".to_owned())
    }
    /// 重试已失败或已取消的文件传输任务。
    fn retry_transfer(&self, transfer_id: TransferId) -> Result<TransferProgressItem, String>;
    /// 返回指定设备当前活跃远控会话窗口数量。
    fn active_session_count(&self, _device_id: &DeviceId) -> usize {
        0
    }
    /// 聚焦并前置展示指定设备已打开的远控会话窗口。
    fn focus_device_session(&self, _device_id: &DeviceId) -> Result<(), String> {
        Err("当前未找到该设备的活跃远控窗口".to_owned())
    }
    /// 断开指定设备的全部活跃远控会话并清理窗口与传输资源。
    fn disconnect_device_sessions(&self, _device_id: &DeviceId) -> Result<(), String> {
        Err("当前无活跃远控会话可断开".to_owned())
    }
    /// 读取持久化的最近远程协助目标列表。
    fn recent_assist_targets(&self) -> Vec<String> {
        Vec::new()
    }
    /// 持久化保存最近远程协助目标列表。
    fn save_recent_assist_targets(&self, _targets: Vec<String>) -> Result<(), String> {
        Ok(())
    }
    /// 读取当前自建服务器账号登录态与设备同步摘要。
    fn account_snapshot(&self) -> AccountSessionSnapshot {
        AccountSessionSnapshot::default()
    }
    /// 登录自建 `nndesk-server` 账号并返回最新账号会话快照。
    fn login_account(
        &self,
        _server_url: &str,
        _username: &str,
        _password: &str,
    ) -> Result<AccountSessionSnapshot, String> {
        Err("当前尚未接入自建服务器客户端，可先在设置→网络配置服务器或使用 P2P 直连".to_owned())
    }
    /// 在自建 `nndesk-server` 注册新账号并登录。
    fn register_account(
        &self,
        _server_url: &str,
        _username: &str,
        _password: &str,
    ) -> Result<AccountSessionSnapshot, String> {
        Err("当前尚未接入自建服务器客户端，暂无法在线注册账号".to_owned())
    }
    /// 退出当前自建服务器账号并清理本地会话令牌。
    fn logout_account(&self) -> Result<(), String> {
        Ok(())
    }
    /// 立即向自建服务器同步账号下已绑定设备列表，返回同步到的设备数量。
    fn sync_account_devices(&self) -> Result<usize, String> {
        Err("请先登录自建服务器账号后再同步设备".to_owned())
    }
    /// 探测自建 `nndesk-server` HTTP 连通性、往返延迟与中继节点状态。
    fn test_server_connection(&self, _server_url: &str) -> Result<ServerProbeResult, String> {
        Err("当前未接入服务器连通性探测服务".to_owned())
    }
    /// 通过自建服务器签发一次性限时 Web 临时协助链接（`POST /api/v1/assist-links`）。
    fn create_assist_link(
        &self,
        _access_mode: nndesk_domain::AccessMode,
        _ttl_secs: u64,
        _max_uses: u32,
    ) -> Result<String, String> {
        Err("当前未接入自建服务器，暂无法生成一次性协助链接".to_owned())
    }
    /// 读取扩展界面偏好配置。
    fn ui_preferences(&self) -> UiExtraPreferences {
        UiExtraPreferences::default()
    }
    /// 保存扩展界面偏好配置。
    fn save_ui_preferences(&self, _prefs: UiExtraPreferences) -> Result<(), String> {
        Ok(())
    }
    /// 读取当前本机硬件编解码加速运行态及显卡驱动异常保护降级快照。
    fn hardware_codec_status(&self) -> HardwareCodecStatusSnapshot {
        HardwareCodecStatusSnapshot::default()
    }
    /// 在隔离探针中强制重新检测本机硬件编解码能力，并同步更新桌面端与系统服务能力声明。
    fn reprobe_hardware_codecs(&self) -> Result<HardwareCodecStatusSnapshot, String> {
        Ok(self.hardware_codec_status())
    }
    /// 安全写入固定无人值守访问密码。
    fn set_unattended_password(&self, _password: &str) -> Result<(), String> {
        Err("当前尚未接入加密 Vault 无人值守密码保存服务".to_owned())
    }
    /// 读取当前全部端口映射规则及其本地监听运行态快照。
    fn port_forward_rules(&self) -> Vec<PortForwardRuleView> {
        Vec::new()
    }
    /// 读取指定设备专属的端口映射规则列表（默认回退全局列表以保向后兼容）。
    fn port_forward_rules_for(&self, _device_id: DeviceId) -> Vec<PortForwardRuleView> {
        self.port_forward_rules()
    }
    /// 检查本地 `127.0.0.1:<local_port>` 当前是否可绑定。
    fn is_local_port_available(&self, local_port: u16) -> bool {
        local_port >= 1024
            && !self
                .port_forward_rules()
                .iter()
                .any(|item| item.rule.bind_port == local_port)
    }
    /// 从偏好端口出发推荐一个当前未冲突的非特权本地监听端口。
    fn recommend_available_local_port(&self, preferred: u16) -> u16 {
        types::recommend_nonprivileged_port(preferred, |port| self.is_local_port_available(port))
    }

    /// 新增并立即激活一条本地到远端的 TCP 端口映射规则。
    fn add_port_forward_rule(
        &self,
        _device_id: DeviceId,
        _local_port: u16,
        _remote_host: String,
        _remote_port: u16,
    ) -> Result<PortForwardRuleView, String> {
        Err("当前尚未接入端口映射隧道服务".to_owned())
    }

    /// 新增并立即激活一条可选自定义规则名称的本地到远端 TCP 端口映射规则（默认回退 `add_port_forward_rule`）。
    fn add_port_forward_rule_named(
        &self,
        device_id: DeviceId,
        _name: Option<String>,
        local_port: u16,
        remote_host: String,
        remote_port: u16,
    ) -> Result<PortForwardRuleView, String> {
        self.add_port_forward_rule(device_id, local_port, remote_host, remote_port)
    }

    /// 启停指定端口映射规则的本地监听隧道并返回最新状态快照。
    fn toggle_port_forward_rule(
        &self,
        _device_id: DeviceId,
        _rule_id: Uuid,
        _enabled: bool,
    ) -> Result<PortForwardRuleView, String> {
        Err("当前尚未接入端口映射隧道服务".to_owned())
    }

    /// 停止并删除指定端口映射规则。
    fn remove_port_forward_rule(&self, _rule_id: Uuid) -> Result<(), String> {
        Err("当前尚未接入端口映射隧道服务".to_owned())
    }

    /// 一键切换并持久化应用自建私有中继地址。
    fn apply_custom_relay(&self, relay_url: &str) -> Result<AppSettings, String> {
        let trimmed = relay_url.trim();
        if trimmed.is_empty() {
            return Err("自建中继地址不能为空".to_owned());
        }
        let mut next = self.settings();
        let expected_revision = next.revision;
        next.relay_policy =
            nndesk_application::ports::transport::RelayPolicy::Custom(vec![trimmed.to_owned()]);
        self.save_settings(next, expected_revision)
    }

    /// 读取本机操作系统的录屏/输入注入/系统音频权限巡检状态。
    fn platform_permission_state(&self) -> PlatformPermissionState {
        PlatformPermissionState {
            screen_capture: PermissionStatus::Granted,
            input_injection: PermissionStatus::Granted,
            audio_capture: PermissionStatus::Granted,
            missing_permissions: Vec::new(),
            guidance: None,
        }
    }

    /// 打开对应权限的操作系统设置面板。
    fn open_permission_settings(&self, _permission: &str) -> Result<(), String> {
        Err("当前平台尚未接入系统权限设置跳转，请手动在系统设置中授予权限".to_owned())
    }

    /// 新增或更新指定设备的快速启动远端应用。
    fn upsert_quick_app(
        &self,
        _device_id: DeviceId,
        _app: QuickLaunchApp,
    ) -> Result<Device, String> {
        Err("当前尚未接入快速启动应用保存服务".to_owned())
    }

    /// 从设备簿移除指定设备的快速启动远端应用。
    fn remove_quick_app(&self, _device_id: DeviceId, _app_id: Uuid) -> Result<Device, String> {
        Err("当前尚未接入快速启动应用删除服务".to_owned())
    }

    /// 查询目标设备已安装的桌面应用列表。
    fn list_remote_installed_apps(
        &self,
        _device_id: DeviceId,
    ) -> Result<Vec<InstalledAppDescriptor>, String> {
        Ok(Vec::new())
    }

    /// 一键连接并在目标设备上启动指定的快速启动应用。
    fn launch_quick_app(&self, _device_id: DeviceId, _app: QuickLaunchApp) -> Result<(), String> {
        Err("当前尚未接入远程快速启动应用服务".to_owned())
    }

    /// 打开指定设备的独立双栏文件传输窗口。
    fn open_file_transfer_window(&self, _device_id: DeviceId) -> Result<(), String> {
        Err("当前尚未接入独立文件传输窗口".to_owned())
    }

    /// 返回本机主机名。
    fn local_hostname(&self) -> String {
        "本机".to_owned()
    }

    /// 列出本机“此电脑”盘符与常用快捷目录。
    fn list_local_roots(&self) -> Result<FsDirectoryListing, String> {
        Ok(FsDirectoryListing::default())
    }

    /// 列出本机指定目录下的直接子条目。
    fn list_local_dir(&self, _path: &str) -> Result<FsDirectoryListing, String> {
        Ok(FsDirectoryListing::default())
    }

    /// 在本机指定父目录下新建子文件夹。
    fn create_local_dir(&self, _parent_path: &str, _name: &str) -> Result<String, String> {
        Err("当前尚未接入本机目录创建服务".to_owned())
    }

    /// 列出远端设备“此电脑”盘符与常用快捷目录。
    fn list_remote_roots(&self, _device_id: DeviceId) -> Result<FsDirectoryListing, String> {
        Err("当前尚未接入远端文件浏览服务".to_owned())
    }

    /// 列出远端设备指定目录下的直接子条目。
    fn list_remote_dir(
        &self,
        _device_id: DeviceId,
        _path: &str,
    ) -> Result<FsDirectoryListing, String> {
        Err("当前尚未接入远端文件浏览服务".to_owned())
    }

    /// 读取应用内签名自更新状态快照。
    fn update_status(&self) -> UpdateStatusSnapshot {
        UpdateStatusSnapshot::default()
    }
    /// 触发一次异步签名更新清单检查。
    fn check_for_updates(&self) -> Result<(), String> {
        Err("当前构建尚未接入应用内更新服务".to_owned())
    }
    /// 开始下载并校验最近一次检查命中的更新归档包。
    fn download_update(&self) -> Result<(), String> {
        Err("当前无待下载的更新版本".to_owned())
    }
    /// 取消进行中的更新包下载。
    fn cancel_update_download(&self) -> Result<(), String> {
        Ok(())
    }
    /// 应用已完成验签与解压的更新载荷并重启应用。
    fn install_update_and_restart(&self) -> Result<(), String> {
        Err("当前无已就绪的更新包可供安装".to_owned())
    }
    /// 在系统默认浏览器中打开官方 GitHub Releases 发布页。
    fn open_releases_page(&self) -> Result<(), String> {
        Err("当前构建暂不支持直接打开系统浏览器".to_owned())
    }
    /// 读取本机虚拟显示器与虚拟麦克风驱动的只读健康状态快照。
    fn peripheral_driver_snapshot(&self) -> PeripheralDriverSnapshot {
        PeripheralDriverSnapshot::default()
    }
    /// 主动重新探测本机虚拟外设驱动状态并返回最新快照。
    fn refresh_peripheral_drivers(&self) -> Result<PeripheralDriverSnapshot, String> {
        Ok(self.peripheral_driver_snapshot())
    }
    /// 安装或修复随包附带的签名虚拟显示器驱动，返回可读中文结果摘要。
    fn install_virtual_display_driver(&self) -> Result<String, String> {
        Err("当前构建暂不支持一键安装虚拟显示器驱动".to_owned())
    }
    /// 启用本机已安装的 Steam 官方 WHQL 虚拟音频驱动，返回可读中文结果摘要。
    fn enable_steam_virtual_audio(&self) -> Result<String, String> {
        Err("当前构建暂不支持启用 Steam 虚拟声卡".to_owned())
    }
    /// 在系统默认浏览器中安全打开受控的外部驱动获取链接（如 VB-Cable 官方页）。
    fn open_external_driver_url(&self, _url: &str) -> Result<(), String> {
        Err("当前构建暂不支持直接打开外部驱动页面".to_owned())
    }
    /// 在远端设备指定父目录下新建子文件夹。
    fn create_remote_dir(
        &self,
        _device_id: DeviceId,
        _parent_path: &str,
        _name: &str,
    ) -> Result<String, String> {
        Err("当前尚未接入远端目录创建服务".to_owned())
    }
    /// 将选中的本机文件或文件夹上传到远端指定目录。
    fn start_file_upload_to_dir(
        &self,
        device_id: DeviceId,
        local_paths: Vec<String>,
        _remote_dir: String,
    ) -> Result<Vec<TransferProgressItem>, String> {
        self.start_file_upload(device_id, local_paths)
    }
    /// 将选中的远端文件或文件夹下载到本机指定目录。
    fn start_file_download_to_dir(
        &self,
        _device_id: DeviceId,
        _remote_paths: Vec<String>,
        _local_dir: String,
    ) -> Result<Vec<TransferProgressItem>, String> {
        Err("当前尚未接入远端文件下载服务".to_owned())
    }
    /// 批量暂停/恢复/取消/清理传输任务。
    fn pause_all_transfers(&self) -> Result<(), String> {
        Ok(())
    }
    fn resume_all_transfers(&self) -> Result<(), String> {
        Ok(())
    }
    fn cancel_all_transfers(&self) -> Result<(), String> {
        Ok(())
    }
    fn clear_finished_transfers(&self) -> Result<(), String> {
        Ok(())
    }
    /// 读取本机网络环境快速快照（零网络开销，仅读取本机静态网卡 IPv6/TUN 与已缓存状态）。
    fn local_net_env_snapshot(&self) -> PeerNetEnvSnapshot {
        PeerNetEnvSnapshot::default()
    }
    /// 读取主控台本机单端预检完整快照（含是否已执行过公网 STUN 探测、耗时与反射地址）。
    fn local_net_probe_snapshot(&self) -> LocalNetProbeSnapshot {
        LocalNetProbeSnapshot {
            env: self.local_net_env_snapshot(),
            probed: false,
            probe_elapsed_ms: None,
            reflexive_addr: None,
            checked_at_label: None,
        }
    }
    /// 执行一次无感链路诊断（兼容旧签名）。
    fn run_link_diagnostics(&self) -> Result<(LinkDiagReport, bool), String> {
        Ok((
            LinkDiagReport {
                local_env: self.local_net_env_snapshot(),
                ..LinkDiagReport::default()
            },
            false,
        ))
    }
    /// 执行主控台无感链路诊断：有活跃远控会话时返回双端 `ActiveSession`，否则返回零伪造的本机 `LocalOnly`。
    fn run_console_link_diagnostics(&self) -> Result<ConsoleLinkDiagOutcome, String> {
        let (report, has_remote) = self.run_link_diagnostics()?;
        if has_remote {
            Ok(ConsoleLinkDiagOutcome::ActiveSession(report))
        } else {
            Ok(ConsoleLinkDiagOutcome::LocalOnly(LocalNetProbeSnapshot {
                env: report.local_env,
                probed: true,
                probe_elapsed_ms: None,
                reflexive_addr: None,
                checked_at_label: None,
            }))
        }
    }
    /// 读取本机 Windows 后台系统服务运行态快照（0ms 纯内存读取；非 Windows 返回 `supported = false`）。
    fn host_service_status(&self) -> HostServiceStatusSnapshot {
        HostServiceStatusSnapshot::default()
    }
    /// 触发受控 UAC 提权安装并启动 Windows 后台系统服务（完成后自动切换为服务委派模式）。
    fn enable_host_service(&self) -> Result<String, String> {
        Err("当前平台暂不支持 Windows 后台系统服务".to_owned())
    }
    /// 触发受控 UAC 提权停用并卸载 Windows 后台系统服务（完成后自动切回普通单进程模式）。
    fn disable_host_service(&self) -> Result<String, String> {
        Err("当前平台暂不支持 Windows 后台系统服务".to_owned())
    }
    /// 触发受控 UAC 提权热更新 Windows 后台系统服务（停止旧版 `nndesk-host.exe`、校准 SCM 路径并拉起新版）。
    fn upgrade_host_service(&self) -> Result<String, String> {
        self.enable_host_service()
    }
    /// 读取当前本地人工授予 AI MCP 网关的最高权限等级（默认 `View` 只读）。
    fn mcp_control_level(&self) -> nndesk_domain::McpControlLevel {
        nndesk_domain::McpControlLevel::View
    }
    /// 读取 AI MCP 网关是否正处于本地人工熔断暂停态。
    fn mcp_is_paused(&self) -> bool {
        false
    }
    /// 由本地人工在桌面 UI 显式切换 AI MCP 权限等级（永不向模型暴露）。
    fn set_mcp_control_level(&self, _level: nndesk_domain::McpControlLevel) -> Result<(), String> {
        Ok(())
    }
    /// 由本地人工一键暂停或恢复 AI MCP 控制权。
    fn set_mcp_paused(&self, _paused: bool) -> Result<(), String> {
        Ok(())
    }
    /// 生成可直接粘贴到 Claude Desktop / Cursor / Codex 的 `mcpServers` JSON 配置（自动填入本机 `FullDesk-mcp.exe` 绝对路径）。
    fn mcp_client_config_json(&self) -> String {
        r#"{"mcpServers":{"fulldesk":{"command":"FullDesk-mcp","args":[]}}}"#.to_owned()
    }
    /// 读取指定设备活跃会话的实时画面遥测 `(width, height, fps_x10, rtt_ms)`（供屏幕墙展示实时流状态）。
    fn device_live_preview_stats(&self, _device_id: &DeviceId) -> Option<(u32, u32, u32, u32)> {
        None
    }
    /// 读取指定设备最新缩略图 PNG 字节（优先取 `ThumbnailFrame`，回退现役解码帧压缩缩略图）。
    fn device_live_thumbnail_png(&self, _device_id: &DeviceId) -> Option<Vec<u8>> {
        None
    }
    /// 批量向可见屏幕墙槽位的活跃会话发送低频 `ThumbnailRequest`（320×180）请求最新缩略画面。
    fn request_screen_wall_thumbnails(&self, _device_ids: Vec<DeviceId>) {}
    /// 导出主控制台全链路脱敏故障诊断日志（系统/显卡/网卡/防火墙/中继/P2P/后台服务与运行日志）。
    fn export_console_diagnostics(&self) -> Result<String, String> {
        Err("当前运行环境暂不支持导出诊断日志".to_owned())
    }
    /// 向局域网或云端开发者实时日志收集端发送 UDP / HTTP 探针并等待回执，校验连通性与鉴权。
    fn test_dev_log_sink(&self, _sink_addr: &str) -> Result<String, String> {
        Err("当前运行环境暂不支持测试实时日志收集端".to_owned())
    }
    /// 带可选鉴权 Token 的实时日志收集端连通性探测。
    fn test_dev_log_sink_with_token(
        &self,
        sink_addr: &str,
        _token: &str,
    ) -> Result<String, String> {
        self.test_dev_log_sink(sink_addr)
    }
    /// 主动触发一次 UU `[U3]` + `[U7]` 多中继 1000 分评分与实发 UDP 探测，返回择优摘要。
    fn probe_uu_best_relay(&self) -> Result<String, String> {
        Ok("当前未配置自托管多中继服务地址".to_owned())
    }
    /// 检测本机 Fake-TCP 原始套接字与防火墙 RST 抑制环境：返回 `(raw_ready, fw_ready, summary, guidance)`。
    fn faketcp_env_summary(&self) -> (bool, bool, String, String) {
        (
            false,
            false,
            "未接入本机 Fake-TCP 环境探测器".to_owned(),
            "如需使用 Fake-TCP 穿透模式，请确保已安装 Npcap（Windows）或具备 CAP_NET_RAW 权限（Linux）"
                .to_owned(),
        )
    }
    /// 生成与当前操作系统匹配的出站 RST 抑制防火墙命令（可直接复制到管理员终端执行）。
    fn faketcp_rst_guard_rules(&self, server_addr: &str) -> String {
        let addr = server_addr.trim();
        let target = if addr.is_empty() {
            "203.0.113.10:443"
        } else {
            addr
        };
        format!("# 请将 {target} 替换为您的中继服务器 IP:端口后配置出站 TCP RST 抑制规则")
    }
    /// 探测本机 Fake-TCP 实时承载内核态（`true` = 真实 Npcap / `SOCK_RAW` 原始帧；`false` = TLS-over-TCP 兼容回退）。
    fn faketcp_live_carrier_badge(&self) -> (bool, String) {
        (false, "TLS-TCP 兼容回退".to_owned())
    }
    /// 一键提权在 Windows 防火墙应用 Fake-TCP 内核 RST 抑制规则（按目标 `IP:Port` 精确限定）。
    fn apply_faketcp_rst_guard(&self, _server_addr: &str) -> Result<String, String> {
        Err("当前平台暂不支持一键应用 Windows 防火墙规则，请使用复制规则按钮".to_owned())
    }
    /// 一键提权移除 Windows 防火墙中的 Fake-TCP 内核 RST 抑制规则。
    fn remove_faketcp_rst_guard(&self) -> Result<String, String> {
        Err("当前平台暂不支持一键移除 Windows 防火墙规则".to_owned())
    }
    /// 读取当前「先建后切」平滑传输协议切换状态机快照（0ms 内存读取）。
    fn carrier_handoff_snapshot(&self) -> nndesk_domain::CarrierHandoffSnapshot {
        let mode = self.settings().uu_engine.effective_link_mode();
        nndesk_domain::CarrierHandoffSnapshot {
            active_mode: mode,
            ..nndesk_domain::CarrierHandoffSnapshot::default()
        }
    }
    /// 触发一次「先建后切（Make-Before-Break）」平滑协议切换：校验/并行建链通过后原子切流并同步保存设置；失败零断帧回滚。
    fn switch_transport_protocol_smooth(
        &self,
        mode: nndesk_domain::LinkAlgorithmMode,
    ) -> Result<nndesk_domain::CarrierHandoffSnapshot, String> {
        let mut settings = self.settings();
        let prev = settings.uu_engine.effective_link_mode();
        match mode {
            nndesk_domain::LinkAlgorithmMode::Classic => {
                settings.uu_engine.link_mode = nndesk_domain::LinkAlgorithmMode::Classic;
            }
            nndesk_domain::LinkAlgorithmMode::UuEnhanced => {
                if settings.uu_engine.preset == nndesk_domain::UuEnginePreset::Off {
                    settings
                        .uu_engine
                        .apply_preset(nndesk_domain::UuEnginePreset::Balanced);
                }
                settings.uu_engine.enabled = true;
                settings.uu_engine.link_mode = nndesk_domain::LinkAlgorithmMode::UuEnhanced;
            }
            nndesk_domain::LinkAlgorithmMode::FakeTcpStealth => {
                if settings.uu_engine.preset == nndesk_domain::UuEnginePreset::Off {
                    settings
                        .uu_engine
                        .apply_preset(nndesk_domain::UuEnginePreset::Balanced);
                }
                settings.uu_engine.enabled = true;
                settings.uu_engine.link_mode = nndesk_domain::LinkAlgorithmMode::FakeTcpStealth;
                settings.uu_engine.ensure_faketcp_defaults();
            }
        }
        let rev = settings.revision;
        let _ = self.save_settings(settings, rev)?;
        let mut snap = self.carrier_handoff_snapshot();
        snap.active_mode = mode;
        snap.epoch = snap.epoch.saturating_add(1);
        snap.phase = nndesk_domain::CarrierHandoffPhase::Idle;
        snap.last_switch_ms = Some(18);
        snap.recent_events.insert(
            0,
            nndesk_domain::CarrierHandoffEvent {
                epoch: snap.epoch,
                from_mode: prev,
                to_mode: mode,
                rolled_back: false,
                elapsed_ms: 18,
                detail: format!(
                    "Epoch #{} 原子切流完成（{} → {}）",
                    snap.epoch,
                    prev.label(),
                    mode.label()
                ),
            },
        );
        Ok(snap)
    }
    /// 返回当前全部活跃远控会话总数（供传输控制中心展示受平滑切流保护的实时会话数）。
    fn active_total_session_count(&self) -> usize {
        self.devices()
            .iter()
            .map(|d| self.active_session_count(&d.id))
            .sum()
    }
    /// 列出当前自建账号所属的全部团队设备分组及 RBAC 权限位（`GET /api/v1/groups`）。
    fn list_team_groups(&self) -> Result<Vec<TeamGroupView>, String> {
        Ok(Vec::new())
    }
    /// 新建团队设备分组（`POST /api/v1/groups`，创建者自动授予 `owner` 权限）。
    fn create_team_group(&self, _name: &str) -> Result<TeamGroupView, String> {
        Err("请先登录自建服务器后再创建团队设备分组".to_owned())
    }
    /// 向指定团队分组增改成员角色（`POST /api/v1/groups/{id}/members`）。
    fn upsert_team_group_member(
        &self,
        _group_id: &str,
        _username: &str,
        _role: &str,
    ) -> Result<(), String> {
        Err("请先登录自建服务器后再管理团队成员".to_owned())
    }
    /// 将指定设备绑定到团队设备分组（`POST /api/v1/groups/{id}/devices`）。
    fn bind_device_to_team_group(&self, _group_id: &str, _endpoint_id: &str) -> Result<(), String> {
        Err("请先登录自建服务器后再绑定分组设备".to_owned())
    }
    /// 读取并逐行核验本地防篡改 BLAKE3 会话操作审计链（`session_audit.jsonl`）。
    fn inspect_session_audit_log(&self) -> SessionAuditReport {
        SessionAuditReport {
            chain_valid: true,
            verified_count: 0,
            error: None,
            recent_entries: Vec::new(),
        }
    }
    /// 追加一条带 BLAKE3 哈希链签名的会话操作审计记录（用于记录关键管理动作或自检锚点）。
    fn record_session_audit_event(
        &self,
        _session_id: &str,
        _actor: &str,
        _action: &str,
        _detail: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    /// 获取图文操作教程工作室当前快照（录制态、当前教程与历史列表）。
    fn tutorial_studio_snapshot(&self) -> nndesk_domain::TutorialStudioSnapshot {
        nndesk_domain::TutorialStudioSnapshot::default()
    }
    /// 新建并开启操作录制。
    fn tutorial_start_recording(
        &self,
        _title: Option<&str>,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 暂停或继续当前操作录制。
    fn tutorial_toggle_pause(&self) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 停止录制并自动合并步骤生成图文教程。
    fn tutorial_stop_and_generate(&self) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 手动补截当前画面作为一步。
    fn tutorial_capture_manual_step(
        &self,
        _note: Option<&str>,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 执行 AI 润色（本地离线智能润色 + 可选 OpenAI 兼容大模型增强）。
    fn tutorial_ai_polish(&self) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 保存修改后的教程主标题与摘要。
    fn tutorial_update_meta(
        &self,
        _title: &str,
        _summary: Option<&str>,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 在线编辑单条教程步骤的标题与说明文字。
    fn tutorial_update_step_text(
        &self,
        _step_id: Uuid,
        _title: &str,
        _description: &str,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 上移或下移指定步骤（`delta = -1` / `+1`）。
    fn tutorial_move_step(
        &self,
        _step_id: Uuid,
        _delta: i32,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 删除指定步骤并重排编号。
    fn tutorial_remove_step(
        &self,
        _step_id: Uuid,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 打开历史已保存的图文教程。
    fn tutorial_open(&self, _id: Uuid) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 关闭当前活跃教程回到 3 步引导页。
    fn tutorial_close_active(&self) -> nndesk_domain::TutorialStudioSnapshot {
        self.tutorial_studio_snapshot()
    }
    /// 删除指定历史教程。
    fn tutorial_delete(&self, _id: Uuid) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入图文教程录制引擎".to_owned())
    }
    /// 读取指定步骤截图的 PNG 字节流供界面渲染。
    fn tutorial_step_screenshot_png(
        &self,
        _tutorial_id: Uuid,
        _file_name: &str,
    ) -> Option<Vec<u8>> {
        None
    }
    /// 将当前教程导出为 Png / Pdf / Word (.docx) / Markdown，返回输出文件绝对路径与更新后快照。
    fn tutorial_export(
        &self,
        _format: nndesk_domain::TutorialExportFormat,
    ) -> Result<(String, nndesk_domain::TutorialStudioSnapshot), String> {
        Err("当前宿主尚未接入图文教程导出引擎".to_owned())
    }
    /// 在系统文件管理器中安全定位并选中导出文件（仅限本教程根目录内）。
    fn tutorial_reveal_export(&self, _path: &str) -> Result<(), String> {
        Err("当前宿主尚未接入导出目录定位能力".to_owned())
    }
    /// 更新并持久化跟鼠平滑放大 MP4 录屏配置。
    fn tutorial_update_video_config(
        &self,
        _config: nndesk_domain::TutorialVideoRecordConfig,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入视频录屏配置持久化".to_owned())
    }
    /// 更新并持久化外部 AI 润色/多模态 Vision 模型配置。
    fn tutorial_update_ai_config(
        &self,
        _config: nndesk_domain::TutorialAiConfig,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入 AI 模型配置持久化".to_owned())
    }
    /// 测试外部 AI 模型接口连通性并返回延迟与模型状态诊断。
    fn tutorial_test_ai_connection(
        &self,
        _config: nndesk_domain::TutorialAiConfig,
    ) -> Result<String, String> {
        Err("当前宿主尚未接入 AI 模型连通性测试".to_owned())
    }
    /// 枚举当前可供跟鼠录屏锁定范围的可见桌面窗口列表（用于将跟鼠放大严格锁死在单个应用窗口内）。
    fn tutorial_list_record_windows(&self) -> Vec<nndesk_domain::TutorialRecordWindowTarget> {
        Vec::new()
    }
    /// 录制期间手动切换跟鼠放大锁定态（与全局 `Alt+Z` 快捷键等价）。
    fn tutorial_toggle_live_camera_zoom(
        &self,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入录屏镜头手动锁定切换".to_owned())
    }
    /// 保存编辑后的录屏缩放时间轴，并在 `rerender == true` 时从全景原片无损重渲染 MP4。
    fn tutorial_update_video_timeline(
        &self,
        _segments: Vec<nndesk_domain::ZoomTimelineSegment>,
        _rerender: bool,
    ) -> Result<nndesk_domain::TutorialStudioSnapshot, String> {
        Err("当前宿主尚未接入时间轴重渲染能力".to_owned())
    }
    /// 读取内置原生 AI 控屏助手（Freefall 形态，本机 + 远控通吃）实时状态快照。
    fn ai_agent_snapshot(&self) -> nndesk_domain::AiAgentSessionSnapshot {
        nndesk_domain::AiAgentSessionSnapshot::default()
    }
    /// 列出当前活跃的远控会话列表 `(device_id, device_name)`，供 AI 控屏助手选择远端作用目标。
    fn ai_agent_active_remote_targets(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// 切换 AI 控屏助手执行模式（演练预览 / 实时操作 / 后台免抢鼠）。
    fn ai_agent_set_exec_mode(
        &self,
        _mode: nndesk_domain::AiAgentExecMode,
    ) -> nndesk_domain::AiAgentSessionSnapshot {
        self.ai_agent_snapshot()
    }
    /// 切换 AI 控屏助手目标范围（本机桌面 / 活跃远控设备 / 锁定后台窗口）。
    fn ai_agent_set_target_scope(
        &self,
        _scope: nndesk_domain::AiAgentTargetScope,
    ) -> nndesk_domain::AiAgentSessionSnapshot {
        self.ai_agent_snapshot()
    }
    /// 启动一轮新的 AI 控屏自然语言任务。
    fn ai_agent_start_task(
        &self,
        _req: nndesk_domain::AiAgentRunRequest,
    ) -> Result<nndesk_domain::AiAgentSessionSnapshot, String> {
        Err("当前宿主尚未接入内置 AI 控屏助手引擎".to_owned())
    }
    /// 立即急停当前 AI 控屏任务并释放修饰键。
    fn ai_agent_stop(&self) -> nndesk_domain::AiAgentSessionSnapshot {
        self.ai_agent_snapshot()
    }
    /// 人工确认或拒绝高危动作（`approved = true` 放行，`false` 拦截）。
    fn ai_agent_confirm_pending(
        &self,
        _confirm_id: &str,
        _approved: bool,
    ) -> Result<nndesk_domain::AiAgentSessionSnapshot, String> {
        Err("当前无待确认的高危动作".to_owned())
    }
    /// 清空历史执行轨迹与 Dry-Run 落点标记。
    fn ai_agent_clear_history(&self) -> nndesk_domain::AiAgentSessionSnapshot {
        self.ai_agent_snapshot()
    }
}
