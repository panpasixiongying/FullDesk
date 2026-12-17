//! NNDesk 桌面端唯一组合根（`DesktopRuntime`）：
//! 统一装配存储、加密身份、账号云同步、Iroh 传输、mDNS 局域网发现、硬件编解码探针、
//! 被控端宿主服务、主控端单连接多屏会话管理器、文件传输追踪器、端口映射与持久化 PTY 池。
//!
//! @author kongweiguang

#[path = "runtime_bootstrap.rs"]
mod bootstrap;
#[path = "runtime_hw_codec.rs"]
mod hw_codec;
#[path = "runtime_lightweight.rs"]
mod lightweight;
#[path = "runtime_session_address.rs"]
mod session_address;
#[path = "runtime_sessions.rs"]
mod sessions;
#[path = "runtime_types.rs"]
mod types;

pub use types::{
    WindowCommand, map_ui_assist_auth_mode, primary_local_display_spec,
    resolve_launch_auth_strategy, select_auth_method_for_challenge,
};

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64},
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use crossbeam_channel::{Receiver, Sender, unbounded};
use nndesk_application::ports::transport::TransportEndpoint as _;
use nndesk_application::{
    AppError, AssistAuthMode as AppAssistAuthMode, DefaultHostAuthVerifier, DeviceDirectoryService,
    FileTransferService, HostSessionConfig, HostSessionOrchestrator, PortForwardService,
    TokioTaskExecutor,
    ports::{
        audio::AudioEndpointPort,
        media::{DisplayInfo, VirtualDisplayPort},
        storage::{AppSettings, DeviceRepository, SecretVault, SettingsStore},
        system::{HostPowerControlPort, PlatformPermissionPort, WakeOnLanPort},
        terminal::PersistentTerminalPort,
        transport::{LanDiscovery, PeerTransport},
    },
};
use nndesk_domain::{Device, DeviceId, EndpointIdentity};
use nndesk_infrastructure::{
    DataDirLayout, DriverHealthReport, EncryptedSecretVault, LocalSealedKeyFileProvider,
    NodeIdentityStore, SqliteDeviceRepository, SystemClipboardPort, SystemVirtualDisplayPort,
    TomlSettingsStore, UdpWakeOnLanPort, UnattendedPasswordStore, create_audio_endpoint_port,
    create_permission_checker, create_persistent_terminal_port, virtual_display_state_path,
};
use nndesk_media::{CaptureFactory, CodecProbeReport};
use nndesk_transport::{IrohTransportEndpoint, LocalFakeTcpConnectProxy, MdnsLanDiscovery};
use nndesk_ui::{HardwareCodecStatusSnapshot, HostServiceStatusSnapshot, PeripheralDriverSnapshot};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use bootstrap::{
    HostServiceStartParams, ServiceHostBootstrapArgs, build_and_start_host_service,
    build_startup_endpoint_config, connect_service_host_and_select_seed, init_lan_discovery,
    init_transfer_and_port_forward, probe_drivers_and_apply_host_capabilities,
    spawn_temporary_pin_watchdog,
};

use crate::{
    account_sync::{ACCOUNT_SESSION_VAULT_KEY, AccountSyncInit, AccountSyncManager},
    desktop_prefs::DesktopPrefsManager,
    host_service::HostRuntimeService,
    port_forward_runtime::PortForwardRuntime,
    service_host_client::ServiceHostClient,
    shared_peer::{
        current_device_os, display_infos_to_descriptors, generate_pin_entropy,
        resolve_effective_device_name,
    },
    transfer_manager::TransferManager,
    update_manager::UpdateManager,
    viewer_session::LiveViewerSession,
};

pub(crate) const VIEWER_CONNECT_TIMEOUT: Duration = Duration::from_secs(25);
pub(super) const PIN_WATCHDOG_INTERVAL: Duration = Duration::from_secs(10);

/// 加密 Vault 中持久化无人值守挑战响应密钥的命名键。
pub const UNATTENDED_CHALLENGE_SECRET_VAULT_KEY: &str = "nndesk/unattended/challenge-secret/v1";
/// 系统服务委派模式下桌面端作为独立主控端使用的持久化 Ed25519 种子键名（避免与系统服务复用同一 `EndpointId`）。
pub const VIEWER_IDENTITY_SEED_VAULT_KEY: &str = "nndesk/identity/viewer-ed25519-seed/v1";

/// 未打开远程桌面窗口时按设备缓存的免视频轻量 Plane 0+3 连接句柄。
pub(crate) struct CachedFileTransport {
    pub(crate) generation: u64,
    pub(crate) device_id: DeviceId,
    pub(crate) transport: Arc<dyn PeerTransport>,
    pub(crate) cancel: CancellationToken,
    pub(crate) catalog: Arc<crate::app_catalog::AppCatalog>,
}

/// 桌面端唯一组合根：持有全部六层真实适配实例、共享执行器与活跃主控会话注册表。
pub struct DesktopRuntime {
    pub layout: DataDirLayout,
    pub runtime_handle: tokio::runtime::Handle,
    pub executor: Arc<TokioTaskExecutor>,
    pub(crate) isolated_env: bool,
    pub(crate) codec_report: RwLock<CodecProbeReport>,
    pub(crate) hardware_codec_status: Mutex<HardwareCodecStatusSnapshot>,
    pub displays: Vec<DisplayInfo>,
    pub device_repo: Arc<SqliteDeviceRepository>,
    pub settings_store: Arc<TomlSettingsStore>,
    pub vault: Arc<EncryptedSecretVault>,
    pub identity_store: NodeIdentityStore,
    pub password_store: UnattendedPasswordStore,
    pub prefs: Arc<DesktopPrefsManager>,
    pub permission_checker: Arc<dyn PlatformPermissionPort>,
    pub power_control: Arc<dyn HostPowerControlPort>,
    pub clipboard: Arc<SystemClipboardPort>,
    pub wol: Arc<UdpWakeOnLanPort>,
    pub virtual_display: Arc<SystemVirtualDisplayPort>,
    pub audio_endpoint: Arc<dyn AudioEndpointPort>,
    pub terminal_port: Arc<dyn PersistentTerminalPort>,
    pub endpoint: Arc<IrohTransportEndpoint>,
    pub lan_discovery: Option<Arc<MdnsLanDiscovery>>,
    pub directory: Arc<DeviceDirectoryService>,
    pub file_transfer: Arc<FileTransferService>,
    pub transfer_manager: Arc<TransferManager>,
    pub port_forward: Arc<PortForwardService>,
    pub port_forward_runtime: Arc<PortForwardRuntime>,
    pub host_orchestrator: Arc<HostSessionOrchestrator>,
    pub host_service: Arc<HostRuntimeService>,
    pub service_host: Option<Arc<ServiceHostClient>>,
    pub account_sync: Arc<AccountSyncManager>,
    pub update_manager: Arc<UpdateManager>,
    allow_file_transfer: Arc<AtomicBool>,
    pub(crate) current_pin: Arc<Mutex<String>>,
    pub(crate) pin_watchdog_cancel: CancellationToken,
    pub(super) cached_settings: Arc<Mutex<AppSettings>>,
    pub(crate) cached_driver_report: Mutex<Option<DriverHealthReport>>,
    pub(crate) cached_peripheral_drivers: Mutex<PeripheralDriverSnapshot>,
    pub(crate) cached_host_service_status: Mutex<HostServiceStatusSnapshot>,
    pub(crate) host_service_status_refreshed_at: Mutex<Instant>,
    pub(crate) cached_devices: RwLock<Vec<Device>>,
    pub(crate) app_edit_lock: tokio::sync::Mutex<()>,
    pub(crate) app_resources: crate::app_catalog::AppResources,
    pub(crate) devices_refreshed_at: Mutex<Instant>,
    pub(crate) port_forward_owners: Mutex<HashMap<Uuid, DeviceId>>,
    pub(crate) active_terminal_devices: Mutex<HashSet<DeviceId>>,
    pub(crate) active_transfer_devices: Mutex<HashSet<DeviceId>>,
    pub(crate) viewer_sessions: Mutex<Vec<Arc<LiveViewerSession>>>,
    pub(crate) standalone_sessions:
        Mutex<HashMap<DeviceId, Arc<crate::standalone_viewer::Session>>>,
    pub(crate) file_transports: Mutex<HashMap<EndpointIdentity, CachedFileTransport>>,
    pub(crate) file_transport_generation: AtomicU64,
    pub(crate) window_cmd_tx: Sender<WindowCommand>,
    pub(super) window_cmd_rx: Mutex<Option<Receiver<WindowCommand>>>,
    pub mcp_human_pause: Arc<nndesk_infrastructure::HumanPauseTracker>,
    pub(crate) mcp_bridge: Mutex<Option<nndesk_infrastructure::McpBridgeServer>>,
    pub carrier_handoff: Arc<nndesk_transport::CarrierHandoffController>,
    /// Fake-TCP 模式下的本机 HTTP CONNECT 代理；供 Iroh 中继客户端把 TLS 中继流量
    /// 经 FTUN 伪装隧道转发到服务端内置 Relay。
    pub(crate) fake_tcp_connect_proxy: Arc<Mutex<Option<LocalFakeTcpConnectProxy>>>,
    pub session_audit: Arc<nndesk_infrastructure::SessionAuditLog>,
    pub tutorial_recorder: Arc<nndesk_infrastructure::TutorialRecorderService>,
    pub tutorial_video_recorder: Mutex<Option<nndesk_media::AutoZoomScreenRecorder>>,
    pub tutorial_video_warning: Mutex<Option<String>>,
    pub ai_agent: Arc<crate::ai_agent_runner::AiAgentService>,
}

impl DesktopRuntime {
    /// 启动完整桌面组合根：加载身份、设置、音频端点崩溃自愈、虚拟屏自愈、编解码探针、Iroh、mDNS 与被控服务。
    pub async fn start(
        runtime_handle: tokio::runtime::Handle,
        layout: DataDirLayout,
        loopback_only: bool,
    ) -> Result<Arc<Self>, AppError> {
        let isolated_env = loopback_only
            || std::env::var_os(nndesk_infrastructure::CONFIG_ROOT_ENV_VAR)
                .is_some_and(|v| !v.is_empty());
        Self::start_with_isolation(runtime_handle, layout, loopback_only, isolated_env).await
    }

    /// 显式区分「是否仅绑定环回网卡 (`loopback_only`)」与「是否与宿主机 OS Keyring / Windows 服务 /
    /// 云端账号及更新维护隔离 (`isolated_env`)」，杜绝非环回集成测试挂载并污染开发者真实凭据与后台服务。
    pub async fn start_with_isolation(
        runtime_handle: tokio::runtime::Handle,
        layout: DataDirLayout,
        loopback_only: bool,
        isolated_env: bool,
    ) -> Result<Arc<Self>, AppError> {
        let executor = Arc::new(TokioTaskExecutor::new(runtime_handle.clone()));
        let device_repo = Arc::new(SqliteDeviceRepository::open(layout.devices_db_path())?);
        let settings_store = Arc::new(TomlSettingsStore::from_layout(&layout));
        let mut settings = settings_store.load().await?;
        let effective_name = resolve_effective_device_name(&settings.device_name);
        if settings.revision > 0 && settings.device_name != effective_name {
            let expected_rev = settings.revision;
            settings.device_name = effective_name.clone();
            if let Ok(saved) = settings_store
                .save_if_revision_matches(&settings, expected_rev)
                .await
            {
                settings = saved;
            }
        } else {
            settings.device_name = effective_name;
        }
        let vault = if isolated_env {
            let local_provider = Arc::new(LocalSealedKeyFileProvider::new(
                layout.local_vault_key_path(),
            ));
            Arc::new(EncryptedSecretVault::new(
                layout.vault_path(),
                local_provider,
            ))
        } else {
            Arc::new(EncryptedSecretVault::with_keyring_and_fallback(&layout))
        };
        let vault_port: Arc<dyn SecretVault> = vault.clone();
        let identity_store = NodeIdentityStore::new(Arc::clone(&vault_port));
        let password_store = UnattendedPasswordStore::new(Arc::clone(&vault_port));
        let host_seed = identity_store.load_or_create_seed().await?;
        let prefs = Arc::new(DesktopPrefsManager::load_with_isolation(
            layout.root(),
            isolated_env,
        ));
        let ui_prefs = prefs.ui_preferences();
        let effective_dev_log_sink = nndesk_application::fork::resolve_effective_dev_log_sink(
            &settings.relay_policy,
            &settings.fork,
            (!ui_prefs.server_url.trim().is_empty()).then_some(ui_prefs.server_url.as_str()),
        );
        nndesk_infrastructure::configure_dev_log_stream_with_token(
            settings.fork.dev_log_enabled,
            &effective_dev_log_sink,
            Some(&settings.fork.dev_log_token),
            "desktop",
        );
        let (window_cmd_tx, window_cmd_rx) = unbounded();

        let saved_unattended_secret = vault
            .load_secret(UNATTENDED_CHALLENGE_SECRET_VAULT_KEY)
            .await
            .ok()
            .flatten()
            .map(zeroize::Zeroizing::new)
            .filter(|secret| !secret.is_empty());
        let saved_account_session_json = vault
            .load_secret(ACCOUNT_SESSION_VAULT_KEY)
            .await
            .ok()
            .flatten()
            .and_then(|raw| String::from_utf8(raw).ok())
            .filter(|s| !s.trim().is_empty());
        let startup_relay_hint = if isolated_env {
            nndesk_transport::CustomRelayHint::default()
        } else {
            crate::account_sync::extract_startup_custom_relay_hint(
                saved_account_session_json.as_deref(),
                &settings.relay_policy,
            )
        };

        let (service_host, endpoint_seed) =
            connect_service_host_and_select_seed(ServiceHostBootstrapArgs {
                runtime_handle: &runtime_handle,
                isolated_env,
                vault: &vault,
                host_seed,
                settings: &settings,
                ui_prefs: &ui_prefs,
                saved_unattended_secret: saved_unattended_secret.as_ref(),
                saved_account_session_json,
                window_cmd_tx: &window_cmd_tx,
            })
            .await?;

        let permission_checker = create_permission_checker();
        let (power_control, viewport_fit_controller) =
            crate::host_file_security::create_desktop_power_and_viewport_control(
                layout.root(),
                isolated_env,
            );
        let clipboard = Arc::new(SystemClipboardPort::system());
        let wol = Arc::new(UdpWakeOnLanPort::new());
        let virtual_display = Arc::new(SystemVirtualDisplayPort::with_state_file(
            virtual_display_state_path(layout.root()),
        ));
        virtual_display.set_preferred_driver(ui_prefs.preferred_virtual_display_driver.clone());
        if let Err(err) = virtual_display.startup_self_heal() {
            warn!("启动自检还原历史虚拟显示器状态失败：{err}");
        }
        let audio_endpoint = create_audio_endpoint_port(layout.root());
        if !loopback_only && let Err(err) = audio_endpoint.recover_stale_endpoint_on_startup() {
            warn!("启动自检还原历史默认麦克风端点失败：{err}");
        }
        let terminal_port = create_persistent_terminal_port();

        let probe_root = layout.root().to_path_buf();
        let hw_user_pref = ui_prefs.hardware_codec_enabled;
        let (codec_outcome, displays, use_acceptance_capturer) =
            tokio::task::spawn_blocking(move || {
                let outcome = hw_codec::run_runtime_codec_probe(
                    &probe_root,
                    isolated_env,
                    hw_user_pref,
                    false,
                );
                let raw_displays = CaptureFactory::enumerate_displays().unwrap_or_default();
                let (displays, fallback) =
                    Self::probe_acceptance_host_capture_fallback(raw_displays);
                (outcome, displays, fallback)
            })
            .await
            .map_err(|err| AppError::Internal(format!("后台探测本机媒体能力失败：{err}")))?;
        let codec_report = codec_outcome.report;
        let initial_hw_codec_status = hw_codec::map_guard_state_to_ui_snapshot(
            &codec_outcome.guard_state,
            codec_outcome.freshly_tripped_fault,
        );
        let display_descriptors = display_infos_to_descriptors(&displays);
        info!(
            hw_encoder = codec_report.has_hardware_encoder(),
            hw_decoder = codec_report.has_hardware_decoder(),
            displays = displays.len(),
            "本机编解码器与显示器能力探测完成"
        );

        let fake_tcp_connect_proxy = start_fake_tcp_connect_proxy(&settings).await;
        let mut ep_config = build_startup_endpoint_config(
            loopback_only,
            *endpoint_seed,
            settings.relay_policy.clone(),
            startup_relay_hint,
            service_host.is_some(),
        );
        if let Some(proxy) = fake_tcp_connect_proxy.as_ref() {
            ep_config = ep_config.with_proxy_url(Some(proxy.proxy_url()));
        }
        let endpoint = Arc::new(IrohTransportEndpoint::bind(ep_config).await?);

        let lan_discovery = init_lan_discovery(
            loopback_only || (isolated_env && !settings.enable_lan_discovery),
            settings.enable_lan_discovery,
            service_host.is_some(),
            &settings.device_name,
            &endpoint,
        )
        .await;

        let lan_port: Option<Arc<dyn LanDiscovery>> = lan_discovery
            .as_ref()
            .map(|mdns| Arc::clone(mdns) as Arc<dyn LanDiscovery>);
        let repo_port: Arc<dyn DeviceRepository> = device_repo.clone();
        let wol_port: Option<Arc<dyn WakeOnLanPort>> = Some(wol.clone());
        let directory = Arc::new(DeviceDirectoryService::new(repo_port, lan_port, wol_port));
        let raw_initial_devices = directory.list_merged_devices().await.unwrap_or_default();

        let bootstrap::TransferAndPortForwardServices {
            file_transfer,
            transfer_manager,
            port_forward,
            pf_owners,
            port_forward_runtime,
        } = init_transfer_and_port_forward(&prefs, &window_cmd_tx);

        let host_config = HostSessionConfig {
            host_name: settings.device_name.clone(),
            host_os: current_device_os(),
            capabilities: codec_report.host_capabilities(),
            displays: display_descriptors,
            default_profile: settings.default_profile.clone(),
        };
        let vdisp_port: Arc<dyn VirtualDisplayPort> = virtual_display.clone();
        let host_orchestrator = Arc::new(
            HostSessionOrchestrator::new(
                settings.access_policy.clone(),
                host_config,
                Arc::new(DefaultHostAuthVerifier),
                Some(vdisp_port),
            )?
            .with_interactive_desktop(bootstrap::interactive_app_desktop),
        );
        let (initial_peripheral_drivers, initial_driver_report) =
            probe_drivers_and_apply_host_capabilities(
                &ui_prefs,
                &power_control,
                &permission_checker,
                &host_orchestrator,
            )
            .await;

        let mut has_unattended_secret = false;
        if let Some(secret) = saved_unattended_secret {
            host_orchestrator.set_unattended_secret(Some(secret.to_vec()));
            has_unattended_secret = true;
        }
        let effective_auth_mode = if prefs.has_explicit_ui_preferences() {
            map_ui_assist_auth_mode(ui_prefs.assist_auth_mode)
        } else if settings.access_policy.allow_unattended && has_unattended_secret {
            AppAssistAuthMode::Both
        } else {
            AppAssistAuthMode::TempPinOnly
        };
        host_orchestrator.set_assist_auth_mode(effective_auth_mode);
        host_orchestrator
            .set_keep_virtual_displays_on_disconnect(ui_prefs.keep_virtual_displays_on_disconnect);
        let initial_pin = host_orchestrator
            .rotate_temporary_pin_with_policy(generate_pin_entropy()?, Utc::now())?;

        let allow_file_transfer = Arc::new(AtomicBool::new(ui_prefs.allow_assist_file_transfer));
        let cached_settings = Arc::new(Mutex::new(settings.clone()));
        if let (Some(mdns), Some(svc)) = (&lan_discovery, &service_host) {
            let svc_for_beacon = Arc::clone(svc);
            let settings_for_beacon = Arc::clone(&cached_settings);
            mdns.set_delegated_beacon_source(Some(Arc::new(move || {
                let s = settings_for_beacon
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if !s.enable_lan_discovery {
                    return None;
                }
                let addr = svc_for_beacon.peer_address();
                Some(nndesk_transport::LanBeaconAdvertisement {
                    endpoint_id: addr.endpoint_id,
                    device_name: s.device_name.clone(),
                    os: current_device_os(),
                    direct_addrs: addr.direct_addrs,
                })
            })));
        }
        let host_service = build_and_start_host_service(HostServiceStartParams {
            config_root: layout.root().to_path_buf(),
            virtual_display: Arc::clone(&virtual_display),
            viewport_fit_controller,
            runtime_handle: runtime_handle.clone(),
            loopback_only,
            isolated_env,
            use_acceptance_capturer,
            is_service_delegated: service_host.is_some(),
            preferred_virtual_audio: ui_prefs.preferred_virtual_audio_driver.clone(),
            endpoint: Arc::clone(&endpoint),
            host_orchestrator: Arc::clone(&host_orchestrator),
            file_transfer: Arc::clone(&file_transfer),
            clipboard: Arc::clone(&clipboard),
            power_control: Arc::clone(&power_control),
            audio_endpoint: Arc::clone(&audio_endpoint),
            terminal_port: Arc::clone(&terminal_port),
            prefs: Arc::clone(&prefs),
            vault: Arc::clone(&vault),
            cached_settings: Arc::clone(&cached_settings),
            displays: displays.clone(),
            allow_file_transfer: Arc::clone(&allow_file_transfer),
            window_cmd_tx: window_cmd_tx.clone(),
        });

        let account_sync = AccountSyncManager::new(AccountSyncInit {
            runtime_handle: runtime_handle.clone(),
            vault: Arc::clone(&vault),
            device_repo: Arc::clone(&device_repo),
            settings_store: Arc::clone(&settings_store),
            cached_settings: Arc::clone(&cached_settings),
            endpoint: Arc::clone(&endpoint),
            host_orchestrator: Arc::clone(&host_orchestrator),
            initial_policy: settings.access_policy.clone(),
            allow_same_account: ui_prefs.allow_same_account_control,
            device_name: settings.device_name.clone(),
            service_host: service_host.clone(),
        })
        .map_err(AppError::Internal)?;

        if service_host.is_none() {
            let sync_for_hook = Arc::clone(&account_sync);
            host_service.set_pre_handshake_hook(Arc::new(move |peer_ep| {
                let sync = Arc::clone(&sync_for_hook);
                Box::pin(async move {
                    sync.refresh_trust_for_incoming_peer(&peer_ep).await;
                })
            }));
        }

        // 无论是否处于 `isolated_env`，`self.vault` 均已按当前 `layout` 严格隔离：
        // - 空临时目录中无账号记录时 `restore_saved_session` 立即返回零网络副作用；
        // - 显式登录写入当前 `layout` 加密 Vault 的会话（含测试环回服与自定义 `NNDESK_CONFIG_DIR`）重启后必须正常恢复。
        let sync_restore = Arc::clone(&account_sync);
        runtime_handle.spawn(async move {
            sync_restore.restore_saved_session().await;
        });

        let current_pin = Arc::new(Mutex::new(initial_pin.code().to_owned()));
        let pin_watchdog_cancel = CancellationToken::new();
        if service_host.is_none() {
            spawn_temporary_pin_watchdog(
                &runtime_handle,
                Arc::clone(&host_orchestrator),
                Arc::clone(&current_pin),
                pin_watchdog_cancel.clone(),
            );
        }

        let update_manager = UpdateManager::new(
            layout.root().join("updates"),
            runtime_handle.clone(),
            window_cmd_tx.clone(),
        );
        update_manager.run_startup_maintenance(!isolated_env);

        let initial_host_service_status = if isolated_env {
            HostServiceStatusSnapshot::default()
        } else {
            crate::ui_bridge::probe_host_service_snapshot(service_host.is_some())
        };

        let session_audit = Arc::new(nndesk_infrastructure::SessionAuditLog::open(
            layout.root().join("session_audit.jsonl"),
        ));
        let tutorial_recorder = Arc::new(nndesk_infrastructure::TutorialRecorderService::new(
            layout.root().join("tutorials"),
        ));
        let _ = session_audit.record(
            "desktop-boot",
            "local-user",
            "runtime_started",
            &format!("endpoint={}", endpoint.local_endpoint_id().short_label()),
        );

        let rt = Arc::new(Self {
            layout,
            runtime_handle,
            executor,
            isolated_env,
            codec_report: RwLock::new(codec_report),
            hardware_codec_status: Mutex::new(initial_hw_codec_status),
            displays,
            device_repo,
            settings_store,
            vault,
            identity_store,
            password_store,
            prefs,
            permission_checker,
            power_control,
            clipboard,
            wol,
            virtual_display,
            audio_endpoint,
            terminal_port,
            endpoint,
            lan_discovery,
            directory,
            file_transfer,
            transfer_manager,
            port_forward,
            port_forward_runtime,
            host_orchestrator,
            host_service,
            service_host,
            account_sync,
            update_manager,
            allow_file_transfer,
            current_pin,
            pin_watchdog_cancel,
            cached_settings,
            cached_driver_report: Mutex::new(initial_driver_report),
            cached_peripheral_drivers: Mutex::new(initial_peripheral_drivers),
            cached_host_service_status: Mutex::new(initial_host_service_status),
            host_service_status_refreshed_at: Mutex::new(Instant::now()),
            cached_devices: RwLock::new(Vec::new()),
            app_edit_lock: tokio::sync::Mutex::new(()),
            app_resources: Default::default(),
            devices_refreshed_at: Mutex::new(Instant::now()),
            port_forward_owners: Mutex::new(pf_owners),
            active_terminal_devices: Mutex::new(HashSet::new()),
            active_transfer_devices: Mutex::new(HashSet::new()),
            viewer_sessions: Mutex::new(Vec::new()),
            standalone_sessions: Mutex::new(HashMap::new()),
            file_transports: Mutex::new(HashMap::new()),
            file_transport_generation: AtomicU64::new(1),
            window_cmd_tx,
            window_cmd_rx: Mutex::new(Some(window_cmd_rx)),
            mcp_human_pause: Arc::new(nndesk_infrastructure::HumanPauseTracker::new()),
            mcp_bridge: Mutex::new(None),
            carrier_handoff: Arc::new(nndesk_transport::CarrierHandoffController::new(
                settings.uu_engine.effective_link_mode(),
            )),
            fake_tcp_connect_proxy: Arc::new(Mutex::new(fake_tcp_connect_proxy)),
            session_audit,
            tutorial_recorder,
            tutorial_video_recorder: Mutex::new(None),
            tutorial_video_warning: Mutex::new(None),
            ai_agent: Arc::new(crate::ai_agent_runner::AiAgentService::new()),
        });
        rt.set_cached_devices(raw_initial_devices);
        let mcp_handler = Arc::new(crate::mcp_bridge_server::DesktopMcpBridgeHandler::new(
            Arc::downgrade(&rt),
            Arc::clone(&rt.mcp_human_pause),
        ));
        match nndesk_infrastructure::McpBridgeServer::start(rt.layout.root(), mcp_handler).await {
            Ok(server) => {
                *rt.mcp_bridge.lock().unwrap_or_else(|p| p.into_inner()) = Some(server);
            }
            Err(err) => {
                warn!("启动桌面端 MCP 本地回环认证 IPC 桥失败（已忽略，不影响主功能）：{err}");
            }
        }
        Ok(rt)
    }
}

/// 当用户保存了 Fake-TCP 服务端地址与 PSK 时启动本机 HTTP CONNECT 代理：
/// Iroh 中继客户端通过 `proxy_url` 把中继 TLS 流量交给本机代理，
/// `FakeTcpStealth` 激活时由代理经 FTUN 伪装隧道送到服务端内置 Relay，
/// 其他模式则由代理直接透传中继连接。
pub(crate) async fn start_fake_tcp_connect_proxy(
    settings: &AppSettings,
) -> Option<LocalFakeTcpConnectProxy> {
    let conf = &settings.uu_engine.fake_tcp;
    let raw_addr = conf
        .server_addr
        .trim()
        .strip_prefix("tcp://")
        .unwrap_or(conf.server_addr.trim());
    if raw_addr.is_empty() || conf.psk.trim().is_empty() {
        return None;
    }
    let remote = match raw_addr.parse::<std::net::SocketAddr>() {
        Ok(addr) => addr,
        Err(_) => match tokio::net::lookup_host(raw_addr).await {
            Ok(mut addrs) => match addrs.next() {
                Some(addr) => addr,
                None => {
                    warn!(%raw_addr, "Fake-TCP 服务端地址解析为空，跳过本机 CONNECT 代理");
                    return None;
                }
            },
            Err(err) => {
                warn!(%raw_addr, %err, "解析 Fake-TCP 服务端地址失败，跳过本机 CONNECT 代理");
                return None;
            }
        },
    };
    let active = settings.uu_engine.effective_link_mode()
        == nndesk_domain::LinkAlgorithmMode::FakeTcpStealth;
    match LocalFakeTcpConnectProxy::start(
        remote,
        conf.psk.clone(),
        conf.sni.clone(),
        conf.fingerprint,
        conf.mtu,
        active,
    )
    .await
    {
        Ok(proxy) => {
            info!(
                %remote,
                proxy_url = %proxy.proxy_url(),
                fake_tcp_active = active,
                "Fake-TCP 本机 HTTP CONNECT 代理已启动"
            );
            Some(proxy)
        }
        Err(err) => {
            warn!(%remote, %err, "启动 Fake-TCP 本机 HTTP CONNECT 代理失败");
            None
        }
    }
}
