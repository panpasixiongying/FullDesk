//! 自建服务器账号与设备同步管理器（`AccountSyncManager`）：
//! 负责加密保存/恢复 Bearer Token（经 `EncryptedSecretVault`）、登录后自动绑定本机与 30s 心跳、
//! 云端设备在线态与直连地址同步、同账号免 PIN 信任白名单注入及退出注销清理。
//!
//! @author kongweiguang

#[path = "account_sync_relay.rs"]
mod relay;
#[path = "account_sync_tasks.rs"]
mod tasks;
pub use relay::extract_startup_custom_relay_hint;
#[path = "account_sync_trust.rs"]
mod trust;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nndesk_application::{
    HostSessionOrchestrator,
    ports::{
        storage::{AppSettings, SecretVault},
        transport::{PeerAddress, TransportEndpoint},
    },
};
use nndesk_domain::{AccessPolicy, EndpointIdentity};
use nndesk_infrastructure::{EncryptedSecretVault, SqliteDeviceRepository, TomlSettingsStore};
use nndesk_transport::IrohTransportEndpoint;
use nndesk_ui::{AccountSessionSnapshot, ServerProbeResult};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::{
    server_client::{PatchDeviceRequest, ServerApiClient},
    service_host_client::ServiceHostClient,
    shared_peer::resolve_effective_device_name,
};

pub(crate) const ACCOUNT_SESSION_VAULT_KEY: &str = "nndesk/account/session/v1";
pub(crate) const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// 加密存储在 `EncryptedSecretVault` 中的持久化账号会话凭据（新增字段使用 `serde(default)` 兼容旧版本）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct StoredAccountSession {
    pub(crate) server_url: String,
    pub(crate) username: String,
    pub(crate) token: String,
    pub(crate) relay_url: Option<String>,
    #[serde(default)]
    pub(crate) relay_quic_port: Option<u16>,
    #[serde(default)]
    pub(crate) relay_stun_ports: Option<[u16; 2]>,
    #[serde(default)]
    pub(crate) relay_quic_cert_pem: Option<String>,
    #[serde(default)]
    pub(crate) nat_discovery: Option<nndesk_infrastructure::cloud::server_client::NatDiscovery>,
}

/// 最近一次从 `/api/v1/health` 发现的自建中继元信息（含 QAD UDP 端口与证书固定 PEM）。
#[derive(Clone, Debug, Default)]
pub(crate) struct DiscoveredRelayInfo {
    pub(crate) relay_url: Option<String>,
    pub(crate) relay_stun_ports: Option<[u16; 2]>,
    pub(crate) relay_quic_port: Option<u16>,
    pub(crate) relay_quic_cert_pem: Option<String>,
    pub(crate) nat_discovery: Option<nndesk_infrastructure::cloud::server_client::NatDiscovery>,
}

/// 账号同步运行时共享内存状态。
#[derive(Default)]
pub(crate) struct AccountRuntimeState {
    pub(crate) session: Option<StoredAccountSession>,
    pub(crate) discovered_relay: DiscoveredRelayInfo,
    pub(crate) last_synced_at: Option<String>,
    pub(crate) last_synced_instant: Option<Instant>,
    pub(crate) last_sync_count: usize,
    pub(crate) peer_hints: HashMap<String, PeerAddress>,
    pub(crate) synced_endpoints: Vec<EndpointIdentity>,
    pub(crate) controller_endpoints: Vec<EndpointIdentity>,
}

/// 桌面端自建服务器账号、30s 心跳与同账号免 PIN 信任协调器。
pub struct AccountSyncManager {
    pub(crate) api: ServerApiClient,
    pub(crate) runtime_handle: tokio::runtime::Handle,
    pub(crate) vault: Arc<EncryptedSecretVault>,
    pub(crate) device_repo: Arc<SqliteDeviceRepository>,
    pub(crate) settings_store: Arc<TomlSettingsStore>,
    pub(crate) cached_settings: Arc<Mutex<AppSettings>>,
    pub(crate) endpoint: Arc<IrohTransportEndpoint>,
    pub(crate) host_orchestrator: Arc<HostSessionOrchestrator>,
    pub(crate) service_host: Option<Arc<ServiceHostClient>>,
    pub(crate) state: Mutex<AccountRuntimeState>,
    pub(crate) base_policy: Mutex<AccessPolicy>,
    pub(crate) allow_same_account: Mutex<bool>,
    pub(crate) device_name: Mutex<String>,
    pub(crate) sync_lock: AsyncMutex<()>,
    pub(crate) heartbeat_cancel: AsyncMutex<Option<CancellationToken>>,
    pub(crate) web_assist_cancel: Mutex<Option<CancellationToken>>,
}

/// 构造 `AccountSyncManager` 的结构化初始化参数，保持装配清晰无位置歧义。
pub struct AccountSyncInit {
    pub runtime_handle: tokio::runtime::Handle,
    pub vault: Arc<EncryptedSecretVault>,
    pub device_repo: Arc<SqliteDeviceRepository>,
    pub settings_store: Arc<TomlSettingsStore>,
    pub cached_settings: Arc<Mutex<AppSettings>>,
    pub endpoint: Arc<IrohTransportEndpoint>,
    pub host_orchestrator: Arc<HostSessionOrchestrator>,
    pub initial_policy: AccessPolicy,
    pub allow_same_account: bool,
    pub device_name: String,
    pub service_host: Option<Arc<ServiceHostClient>>,
}

impl AccountSyncManager {
    /// 构造账号同步管理器（尚未发起网络请求，随后通过 `restore_saved_session` 按需恢复登录态）。
    pub fn new(init: AccountSyncInit) -> Result<Arc<Self>, String> {
        let clean_name = resolve_effective_device_name(&init.device_name);
        init.host_orchestrator.update_host_name(&clean_name);
        let api = ServerApiClient::new()?;
        if let Some(knock) = init
            .cached_settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stealth_knock_token
            .clone()
        {
            api.set_stealth_knock_token(Some(knock));
        }
        Ok(Arc::new(Self {
            api,
            runtime_handle: init.runtime_handle,
            vault: init.vault,
            device_repo: init.device_repo,
            settings_store: init.settings_store,
            cached_settings: init.cached_settings,
            endpoint: init.endpoint,
            host_orchestrator: init.host_orchestrator,
            service_host: init.service_host,
            state: Mutex::new(AccountRuntimeState::default()),
            base_policy: Mutex::new(init.initial_policy),
            allow_same_account: Mutex::new(init.allow_same_account),
            device_name: Mutex::new(clean_name),
            sync_lock: AsyncMutex::new(()),
            heartbeat_cancel: AsyncMutex::new(None),
            web_assist_cancel: Mutex::new(None),
        }))
    }

    /// 生成一次性限时临时协助 Web 链接（`POST /api/v1/assist-links`），返回完整可分享 URL。
    pub async fn create_assist_link(
        &self,
        ticket: String,
        access_mode: nndesk_domain::AccessMode,
        ttl_secs: u64,
        max_uses: u32,
    ) -> Result<String, String> {
        let session = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
            .ok_or_else(|| "请先在「账号」页登录自建服务器后再生成一次性临时协助链接".to_owned())?;
        let device_name = self
            .device_name
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mode_str = match access_mode {
            nndesk_domain::AccessMode::ViewOnly => "view_only",
            nndesk_domain::AccessMode::FullControl => "full_control",
        };
        let req = crate::server_client::CreateAssistLinkRequest {
            device_name,
            ticket,
            access_mode: mode_str.to_owned(),
            ttl_secs,
            max_uses,
        };
        let resp = self
            .api
            .create_assist_link(&session.server_url, &session.token, &req)
            .await?;
        let base = ServerApiClient::normalize_base_url(&session.server_url)?;
        let knock = self
            .cached_settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stealth_knock_token
            .clone();
        let next_cancel = CancellationToken::new();
        {
            let mut slot = self
                .web_assist_cancel
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some(prev) = slot.replace(next_cancel.clone()) {
                prev.cancel();
            }
        }
        let allow_control = access_mode == nndesk_domain::AccessMode::FullControl;
        let room_code = resp.code.clone();
        let cfg = nndesk_transport::webrtc_assist_answerer::WebAssistAnswererConfig {
            server_url: base.clone(),
            room_code: room_code.clone(),
            stealth_knock_token: knock.clone(),
            signal_token: resp.host_signal_token.clone(),
            enable_stun: true,
            ttl: Duration::from_secs(ttl_secs.clamp(60, 3600)),
            screen_frame_source: Some(Arc::new(|| {
                nndesk_infrastructure::capture_local_screen_snapshot(640)
                    .ok()
                    .and_then(|(_, _, _, png)| png)
            })),
        };
        let injector = Arc::new(Mutex::new(WebAssistInjector::default()));
        let injector_cb = Arc::clone(&injector);
        let on_cmd = Arc::new(
            move |cmd: nndesk_transport::webrtc_assist_answerer::WebAssistCtrlCommand| {
                if !allow_control {
                    debug!(?cmd, "Web 协助只读模式拦截写操作指令");
                    return;
                }
                apply_web_assist_command(cmd, &injector_cb);
            },
        );
        self.runtime_handle.spawn(async move {
            let _ = nndesk_transport::webrtc_assist_answerer::spawn_web_assist_answerer(
                cfg,
                on_cmd,
                next_cancel,
            )
            .await;
        });
        let mut url = format!("{base}{}", resp.share_path);
        if let Some(token) = knock.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            url.push(if resp.share_path.contains('?') {
                '&'
            } else {
                '?'
            });
            url.push_str("knock=");
            url.push_str(&encode_query_component(token));
        }
        Ok(url)
    }

    /// 列出当前已登录账号所属的全部团队设备分组及 RBAC 权限位（`GET /api/v1/groups`）。
    pub async fn list_team_groups(&self) -> Result<Vec<nndesk_ui::TeamGroupView>, String> {
        let Some(session) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
        else {
            return Ok(Vec::new());
        };
        let rows = self
            .api
            .list_team_groups(&session.server_url, &session.token)
            .await?;
        Ok(rows
            .into_iter()
            .map(|g| nndesk_ui::TeamGroupView {
                id: g.id,
                name: g.name,
                my_role: g.my_role,
                can_manage: g.can_manage,
                can_control: g.can_control,
                can_view: g.can_view,
                created_at: g.created_at,
            })
            .collect())
    }

    /// 新建团队设备分组（`POST /api/v1/groups`）。
    pub async fn create_team_group(&self, name: &str) -> Result<nndesk_ui::TeamGroupView, String> {
        let session = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
            .ok_or_else(|| "请先在「账号」页登录自建服务器后再创建团队设备分组".to_owned())?;
        let g = self
            .api
            .create_team_group(&session.server_url, &session.token, name)
            .await?;
        Ok(nndesk_ui::TeamGroupView {
            id: g.id,
            name: g.name,
            my_role: g.my_role,
            can_manage: g.can_manage,
            can_control: g.can_control,
            can_view: g.can_view,
            created_at: g.created_at,
        })
    }

    /// 向指定团队设备分组添加成员或变更角色（`POST /api/v1/groups/{id}/members`）。
    pub async fn upsert_team_group_member(
        &self,
        group_id: &str,
        username: &str,
        role: &str,
    ) -> Result<(), String> {
        let session = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
            .ok_or_else(|| "请先在「账号」页登录自建服务器后再管理团队成员".to_owned())?;
        self.api
            .upsert_team_group_member(
                &session.server_url,
                &session.token,
                group_id,
                username,
                role,
            )
            .await
    }

    /// 将设备绑定到指定团队设备分组（`POST /api/v1/groups/{id}/devices`）。
    pub async fn bind_device_to_team_group(
        &self,
        group_id: &str,
        endpoint_id: &str,
    ) -> Result<(), String> {
        let session = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
            .ok_or_else(|| "请先在「账号」页登录自建服务器后再绑定分组设备".to_owned())?;
        self.api
            .bind_device_to_team_group(&session.server_url, &session.token, group_id, endpoint_id)
            .await
    }

    /// 启动时从 `EncryptedSecretVault` 静默恢复已保存的账号会话，刷新健康检查 QAD 提示并启动 30s 心跳。
    pub async fn restore_saved_session(self: &Arc<Self>) {
        let Ok(Some(raw)) = self.vault.load_secret(ACCOUNT_SESSION_VAULT_KEY).await else {
            return;
        };
        let Ok(stored) = serde_json::from_slice::<StoredAccountSession>(&raw) else {
            warn!("加密 Vault 中的账号会话 JSON 已损坏，已忽略并保持离线模式");
            return;
        };
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.discovered_relay = DiscoveredRelayInfo {
                relay_url: stored.relay_url.clone(),
                relay_quic_port: stored.relay_quic_port,
                relay_stun_ports: stored.relay_stun_ports,
                relay_quic_cert_pem: stored.relay_quic_cert_pem.clone(),
                nat_discovery: stored.nat_discovery.clone(),
            };
            guard.session = Some(stored.clone());
        }
        match self.api.me(&stored.server_url, &stored.token).await {
            Ok(me) => {
                info!(username = %me.username, "已自动恢复自建服务器账号登录态");
                if let Ok((health, _)) = self.api.health(&stored.server_url).await {
                    self.record_discovered_health(&health);
                    self.update_session_relay_metadata_and_persist(&health)
                        .await;
                    // 纯 STUN 服务器恢复时同样要把自建 STUN 站点推给端点（审计 P0-02）。
                    self.apply_health_hint(&health).await;
                }
                self.push_current_session_to_service_host();
                self.reapply_matching_custom_relay_hint().await;
                let _ = self.register_local_and_sync().await;
                self.restart_heartbeat_task().await;
            }
            Err(err) if err.contains("unauthorized") => {
                warn!("已保存的账号令牌已失效，自动切回未登录状态：{err}");
                let _ = self.clear_local_session().await;
            }
            Err(err) => {
                warn!("恢复账号态时暂未连通服务器，保留会话并在后台按心跳重试：{err}");
                self.reapply_matching_custom_relay_hint().await;
                self.restart_heartbeat_task().await;
            }
        }
    }

    /// 返回当前面向 UI 的只读账号会话快照（含自建服务器通告的中继地址与 QAD 端口）。
    pub fn snapshot(&self) -> AccountSessionSnapshot {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        match &guard.session {
            Some(sess) => {
                let sync_summary = if guard.controller_endpoints.is_empty() {
                    format!("已同步 {} 台账号设备 · 30s 在线心跳", guard.last_sync_count)
                } else {
                    format!(
                        "已同步 {} 台账号设备（含 {} 台免密主控端）· 30s 在线心跳",
                        guard.last_sync_count,
                        guard.controller_endpoints.len()
                    )
                };
                let advertised_relay_url = sess
                    .relay_url
                    .clone()
                    .or_else(|| guard.discovered_relay.relay_url.clone());
                let qad_port = advertised_relay_url.as_deref().and_then(|url| {
                    sess.nat_discovery
                        .as_ref()
                        .and_then(|discovery| discovery.qad_for_relay(url))
                        .map(|entry| entry.port)
                        .or_else(|| {
                            guard
                                .discovered_relay
                                .nat_discovery
                                .as_ref()
                                .and_then(|discovery| discovery.qad_for_relay(url))
                                .map(|entry| entry.port)
                        })
                });
                AccountSessionSnapshot {
                    signed_in: true,
                    username: Some(sess.username.clone()),
                    server_url: sess.server_url.clone(),
                    sync_summary,
                    last_synced_at: guard.last_synced_at.clone(),
                    advertised_relay_url,
                    relay_quic_port: qad_port
                        .or(sess.relay_quic_port)
                        .or(guard.discovered_relay.relay_quic_port),
                }
            }
            None => AccountSessionSnapshot::default(),
        }
    }

    /// 按对端 `EndpointId` 查询云端最新同步的直连地址与中继 URL 提示，辅助 P2P 一键建链。
    pub fn peer_address_hint(&self, endpoint_id: &str) -> Option<PeerAddress> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .peer_hints
            .get(endpoint_id)
            .cloned()
    }

    /// 返回当前已同步缓存的同账号移动端主控节点（`controller_endpoint_ids`）只读列表。
    pub fn controller_endpoints(&self) -> Vec<EndpointIdentity> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .controller_endpoints
            .clone()
    }

    /// 同步用户核心设置变更（设备名与基础 `AccessPolicy`），更新被控编排器主机名并在已登录时后台同步云端。
    pub fn update_base_policy_and_name(
        self: &Arc<Self>,
        policy: AccessPolicy,
        device_name: String,
    ) -> Result<(), String> {
        self.update_base_policy_and_name_with_service_sync(policy, device_name, true)
    }

    /// 供完整设置保存路径调用：由外层统一合并发送单次 `UpdateConfig` 时跳过重复异步推送，避免乱序覆盖。
    pub(crate) fn update_base_policy_and_name_with_service_sync(
        self: &Arc<Self>,
        policy: AccessPolicy,
        device_name: String,
        push_to_service: bool,
    ) -> Result<(), String> {
        let effective = resolve_effective_device_name(&device_name);
        *self.base_policy.lock().unwrap_or_else(|p| p.into_inner()) = policy.clone();
        *self.device_name.lock().unwrap_or_else(|p| p.into_inner()) = effective.clone();
        self.host_orchestrator.update_host_name(&effective);
        self.apply_effective_access_policy()?;
        if push_to_service && let Some(ref svc) = self.service_host {
            svc.push_config_async(nndesk_infrastructure::HostServiceConfigPatch {
                device_name: Some(effective),
                access_policy: Some(policy),
                ..nndesk_infrastructure::HostServiceConfigPatch::default()
            });
        }
        let signed_in = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .is_some();
        if signed_in {
            let mgr = Arc::clone(self);
            self.runtime_handle.spawn(async move {
                let _ = mgr.register_local_and_sync().await;
            });
        }
        Ok(())
    }

    /// 动态开关「允许同账号设备免密直接控制本机」，实时增删被控端信任白名单。
    pub fn set_allow_same_account_control(&self, allow: bool) -> Result<(), String> {
        *self
            .allow_same_account
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = allow;
        if let Some(ref svc) = self.service_host {
            svc.push_config_async(nndesk_infrastructure::HostServiceConfigPatch {
                allow_same_account: Some(allow),
                ..nndesk_infrastructure::HostServiceConfigPatch::default()
            });
        }
        self.apply_effective_access_policy()
    }

    /// 探测自建服务器三段真实连通性（HTTP `/api/v1/health` + `/relay` WebSocket Upgrade + UDP QAD），
    /// 缓存 QAD 端口与证书固定信息并返回实测延迟与完整诊断摘要。
    pub async fn test_server_connection(
        &self,
        server_url: &str,
    ) -> Result<ServerProbeResult, String> {
        let probe = self.api.probe_connectivity(server_url).await?;
        let health = probe.health;
        let latency_ms = probe.http_latency_ms;
        self.record_discovered_health(&health);
        let effective_qad_port =
            health.effective_qad_port_for(health.relay_url.as_deref().unwrap_or_default());
        let version_badge = match health.upstream_version.as_deref() {
            Some(up) if !up.trim().is_empty() => format!("v{}（上游 v{up}）", health.version),
            _ => format!("v{}", health.version),
        };
        let relay_status = match (&health.relay_url, effective_qad_port) {
            (Some(url), Some(_)) => format!(
                "{url} · {} · {} · 注册：{} · {}",
                probe.ws_relay_detail,
                probe.udp_qad_detail,
                health.registration_mode,
                version_badge
            ),
            (Some(url), None) => format!(
                "{url} · {} · 注册：{} · {}",
                probe.ws_relay_detail, health.registration_mode, version_badge
            ),
            (None, _) => format!(
                "纯目录/直连模式，未通告内置中继 · 注册：{} · {}",
                health.registration_mode, version_badge
            ),
        };
        Ok(ServerProbeResult {
            latency_ms,
            relay_status,
            relay_url: health.relay_url,
            relay_quic_port: effective_qad_port,
        })
    }

    /// 登录自建服务器账号：加密落盘 Token、同步中继地址、绑定本机设备并拉取账号设备清单。
    pub async fn login(
        self: &Arc<Self>,
        server_url: &str,
        username: &str,
        password: &str,
    ) -> Result<AccountSessionSnapshot, String> {
        let normalized_url = ServerApiClient::normalize_base_url(server_url)?;
        let auth = self.api.login(&normalized_url, username, password).await?;
        self.finish_auth_session(normalized_url, auth.user.username, auth.token)
            .await
    }

    /// 在自建服务器注册新账号并直接完成登录、设备注册与同步。
    pub async fn register(
        self: &Arc<Self>,
        server_url: &str,
        username: &str,
        password: &str,
    ) -> Result<AccountSessionSnapshot, String> {
        let normalized_url = ServerApiClient::normalize_base_url(server_url)?;
        let auth = self
            .api
            .register(&normalized_url, username, password, None)
            .await?;
        self.finish_auth_session(normalized_url, auth.user.username, auth.token)
            .await
    }

    /// 退出登录（服务委派安全时序）：
    /// 0. 先停止桌面端 30s 心跳，杜绝心跳在 `DELETE` 与 `logout` 窗口内触发 `not_found` 自动重注册；
    /// 1. 委派模式下先趁 Bearer 有效 `DELETE /api/v1/devices/{viewer_id}` 清理纯主控记录；
    /// 2. 再经命名管道通知系统服务立即停止 30s 心跳并清空服务侧云端会话；
    /// 3. 最后由桌面端统一调用一次 `/api/v1/auth/logout` 吊销令牌并清空本地 Vault 与白名单。
    pub async fn logout(&self) -> Result<(), String> {
        self.shutdown().await;
        let active = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone();
        if let Some(sess) = active {
            if let Some(ref svc) = self.service_host {
                let viewer_id = self.endpoint.local_endpoint_id();
                if let Err(err) = self
                    .api
                    .delete_device(&sess.server_url, &sess.token, viewer_id.as_str())
                    .await
                {
                    debug!("退出登录清理桌面纯主控节点记录失败（继续注销）：{err}");
                }
                if let Err(err) = svc.clear_cloud_session().await {
                    debug!("通知系统服务清理云端会话失败（继续注销）：{err}");
                }
            }
            if let Err(err) = self.api.logout(&sess.server_url, &sess.token).await {
                debug!("退出登录通知服务端吊销令牌失败（仍继续本地清理）：{err}");
            }
        }
        self.clear_local_session().await
    }

    /// 判断目标 `EndpointIdentity` 是否归属本机自身（桌面 `V` 或委派系统服务 `H`）。
    pub(crate) fn is_self_endpoint(&self, ep: &EndpointIdentity) -> bool {
        *ep == self.endpoint.local_endpoint_id()
            || self
                .service_host
                .as_ref()
                .is_some_and(|svc| svc.endpoint_id() == *ep)
    }

    /// 若当前处于服务委派模式，将最新账号会话 JSON 非阻塞同步到系统服务。
    pub(crate) fn push_current_session_to_service_host(&self) {
        let Some(ref svc) = self.service_host else {
            return;
        };
        let sess_json = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .as_ref()
            .and_then(|s| serde_json::to_string(s).ok());
        svc.push_account_session_async(sess_json);
    }

    /// 立即向服务端上报本机心跳并拉取同步账号设备列表，返回同步到的设备总数。
    pub async fn sync_devices(&self) -> Result<usize, String> {
        self.register_local_and_sync().await
    }

    /// 若当前处于登录态，将本地重命名/收藏变更异步同步到服务端（不阻断本地操作）。
    ///
    /// 安全约束：自动过滤占位设备名（如 `NNDesk-Host`、`Windows 设备`、`16552b…2ae7`），
    /// 绝不将未命名的本地占位名反向 `PATCH` 覆写云端已有的真实主机名。
    pub fn sync_device_patch_best_effort(
        self: &Arc<Self>,
        endpoint_id: String,
        name: Option<String>,
        favorite: Option<bool>,
    ) {
        let filtered_name = name.and_then(|raw| {
            let trimmed = raw.trim();
            if nndesk_application::is_placeholder_device_name(trimmed) {
                None
            } else {
                Some(trimmed.chars().take(64).collect())
            }
        });
        if filtered_name.is_none() && favorite.is_none() {
            return;
        }
        let Some(sess) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
        else {
            return;
        };
        let api = self.api.clone();
        self.runtime_handle.spawn(async move {
            let req = PatchDeviceRequest {
                name: filtered_name,
                favorite,
            };
            if let Err(err) = api
                .patch_device(&sess.server_url, &sess.token, &endpoint_id, &req)
                .await
            {
                debug!(%endpoint_id, "同步设备属性变更至自建服务器失败：{err}");
            }
        });
    }

    /// 若当前处于登录态，将本地设备删除同步到服务端。
    pub fn sync_device_delete_best_effort(self: &Arc<Self>, endpoint_id: String) {
        let Some(sess) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .session
            .clone()
        else {
            return;
        };
        let api = self.api.clone();
        self.runtime_handle.spawn(async move {
            if let Err(err) = api
                .delete_device(&sess.server_url, &sess.token, &endpoint_id)
                .await
            {
                debug!(%endpoint_id, "同步删除设备至自建服务器失败：{err}");
            }
        });
    }

    /// 应用退出时停止 30s 后台心跳任务与活跃 Web 协助 WebRTC 应答器。
    pub async fn shutdown(&self) {
        if let Some(cancel) = self.heartbeat_cancel.lock().await.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self
            .web_assist_cancel
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            cancel.cancel();
        }
    }
}

/// Web 协助在本机桌面执行键鼠注入的懒加载注入器状态。
#[derive(Default)]
struct WebAssistInjector {
    injector: Option<Box<dyn nndesk_media::InputInjector>>,
    display_id: u16,
}

fn ensure_web_assist_injector(slot: &mut WebAssistInjector) -> bool {
    if slot.injector.is_some() {
        return true;
    }
    let displays = nndesk_media::CaptureFactory::enumerate_displays().unwrap_or_default();
    if let Some(primary) = displays
        .iter()
        .find(|display| display.is_primary)
        .or_else(|| displays.first())
    {
        slot.display_id = primary.id;
    }
    match nndesk_media::InputInjectorFactory::create(displays) {
        Ok(injector) => {
            slot.injector = Some(injector);
            true
        }
        Err(err) => {
            debug!(error = %err, "初始化 Web 协助本机输入注入器失败");
            false
        }
    }
}

fn web_modifiers_to_flags(
    modifiers: &nndesk_transport::webrtc_assist_answerer::WebKeyModifiers,
) -> nndesk_protocol::ModifierFlags {
    let mut flags = nndesk_protocol::ModifierFlags::default();
    if modifiers.shift {
        flags = flags.with(nndesk_protocol::ModifierFlags::SHIFT);
    }
    if modifiers.ctrl {
        flags = flags.with(nndesk_protocol::ModifierFlags::CTRL);
    }
    if modifiers.alt {
        flags = flags.with(nndesk_protocol::ModifierFlags::ALT);
    }
    if modifiers.meta {
        flags = flags.with(nndesk_protocol::ModifierFlags::META);
    }
    flags
}

fn resolve_web_key(code: &str, key: &str) -> Option<(u32, u16)> {
    let mut candidates = vec![key.trim().to_owned(), code.trim().to_owned()];
    if let Some(rest) = code.strip_prefix("Key") {
        candidates.push(rest.to_ascii_lowercase());
    }
    if let Some(rest) = code.strip_prefix("Digit") {
        candidates.push(rest.to_owned());
    }
    if let Some(rest) = code.strip_prefix("Arrow") {
        candidates.push(format!("arrow{}", rest.to_ascii_lowercase()));
    }
    for name in candidates {
        if name.is_empty() {
            continue;
        }
        if let Some(mapped) = crate::mcp_bridge_server::map_mcp_key_to_scancode(&name) {
            return Some(mapped);
        }
        if let Some(hid) = nndesk_protocol::hid::key_name_to_hid(&name)
            && let Some(scancode) = nndesk_protocol::hid::hid_to_win_scancode(hid)
            && let wire = scancode.to_wire_scancode()
            && wire != 0
        {
            return Some((wire, hid));
        }
    }
    None
}

fn send_web_key(
    injector: &mut dyn nndesk_media::InputInjector,
    code: &str,
    key: &str,
    state: &str,
    flags: nndesk_protocol::ModifierFlags,
) {
    let Some((scancode, hid_usage)) = resolve_web_key(code, key) else {
        debug!(code, key, "Web 协助按键无法映射到本机扫描码");
        return;
    };
    let mut send = |state: nndesk_protocol::KeyState| {
        let event = nndesk_protocol::ReliableInputEvent::Key {
            scancode,
            hid_usage: Some(hid_usage),
            state,
            modifiers: flags,
        };
        if let Err(err) = injector.inject_reliable(&event) {
            debug!(error = %err, "Web 协助按键注入失败");
        }
    };
    match state {
        "down" => send(nndesk_protocol::KeyState::Pressed),
        "up" => send(nndesk_protocol::KeyState::Released),
        _ => {
            send(nndesk_protocol::KeyState::Pressed);
            send(nndesk_protocol::KeyState::Released);
        }
    }
}

fn apply_web_assist_command(
    command: nndesk_transport::webrtc_assist_answerer::WebAssistCtrlCommand,
    slot: &Mutex<WebAssistInjector>,
) {
    use nndesk_transport::webrtc_assist_answerer::WebAssistCtrlCommand;
    let mut state = slot.lock().unwrap_or_else(|p| p.into_inner());
    if !ensure_web_assist_injector(&mut state) {
        return;
    }
    let display_id = state.display_id;
    let Some(injector) = state.injector.as_mut() else {
        return;
    };
    match command {
        WebAssistCtrlCommand::MouseMove { x_norm, y_norm } => {
            if let Err(err) = injector.inject_mouse_move(display_id, x_norm, y_norm) {
                debug!(error = %err, "Web 协助鼠标移动注入失败");
            }
        }
        WebAssistCtrlCommand::MouseClick {
            button,
            x_norm,
            y_norm,
        } => {
            let button = match button.as_str() {
                "right" => nndesk_protocol::MouseButton::Right,
                "middle" => nndesk_protocol::MouseButton::Middle,
                _ => nndesk_protocol::MouseButton::Left,
            };
            let _ = injector.inject_mouse_move(display_id, x_norm, y_norm);
            let pos = Some(nndesk_protocol::NormalizedCoord {
                x: x_norm,
                y: y_norm,
            });
            for state in [
                nndesk_protocol::KeyState::Pressed,
                nndesk_protocol::KeyState::Released,
            ] {
                let event = nndesk_protocol::ReliableInputEvent::MouseButton {
                    button,
                    state,
                    display_id,
                    pos,
                };
                let _ = injector.inject_reliable(&event);
            }
        }
        WebAssistCtrlCommand::UnicodeText { text } => {
            let event = nndesk_protocol::ReliableInputEvent::UnicodeText { text };
            let _ = injector.inject_reliable(&event);
        }
        WebAssistCtrlCommand::Key {
            code,
            key,
            state,
            modifiers,
        } => {
            let flags = web_modifiers_to_flags(&modifiers);
            send_web_key(injector.as_mut(), &code, &key, &state, flags);
        }
        WebAssistCtrlCommand::ComboKey { key, modifiers } => {
            let mut flags = web_modifiers_to_flags(&modifiers);
            let mut key_part = key.trim().to_owned();
            let parts: Vec<&str> = key
                .split('+')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() > 1 {
                for modifier in &parts[..parts.len() - 1] {
                    match modifier.to_ascii_lowercase().as_str() {
                        "shift" => flags = flags.with(nndesk_protocol::ModifierFlags::SHIFT),
                        "ctrl" | "control" => {
                            flags = flags.with(nndesk_protocol::ModifierFlags::CTRL)
                        }
                        "alt" | "option" => flags = flags.with(nndesk_protocol::ModifierFlags::ALT),
                        "win" | "meta" | "cmd" | "super" => {
                            flags = flags.with(nndesk_protocol::ModifierFlags::META)
                        }
                        _ => {}
                    }
                }
                key_part = parts[parts.len() - 1].to_owned();
            }
            send_web_key(injector.as_mut(), &key_part, &key_part, "tap", flags);
        }
        WebAssistCtrlCommand::WhiteboardPoint { x_norm, y_norm } => {
            debug!(x_norm, y_norm, "收到 Web 协助白板点位（按单点记录）");
        }
        WebAssistCtrlCommand::MicState { enabled } => {
            debug!(enabled, "Web 协助麦克风状态变更（当前会话无 RTP 音频轨）");
        }
        WebAssistCtrlCommand::PortForwardUpsert { .. }
        | WebAssistCtrlCommand::PortForwardToggle { .. }
        | WebAssistCtrlCommand::PortForwardRemove { .. } => {
            debug!("Web 协助端口映射指令需经由已鉴权桌面会话处理");
        }
    }
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}
