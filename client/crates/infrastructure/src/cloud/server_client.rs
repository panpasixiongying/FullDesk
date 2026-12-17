//! 自建 `nndesk-server` HTTP/JSON 客户端（严格对齐 `nndesk-server/docs/api.md` v1 契约）：
//! 完整封装全部 `/api/v1/*` 端点、受控主机（`host`）与纯主控端（`controller`）角色声明、
//! 统一中文错误解包与超时控制，严禁伪造响应或泄露明文凭据。
//!
//! @author kongweiguang

use std::{
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use nndesk_domain::DeviceOs;
use reqwest::{
    Client, Method, StatusCode,
    header::{AUTHORIZATION, CONTENT_TYPE},
};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde::{Deserialize, Serialize};

/// 抗扫描隐身敲门请求头（与 `nndesk-server --stealth-knock-token` 保持一致）。
pub const STEALTH_KNOCK_HEADER: &str = "X-NNDesk-Knock";

const DEFAULT_HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(6);

/// NAT 发现 v2 单个 STUN 观测站点。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StunSiteDiscovery {
    #[serde(default)]
    pub id: String,
    pub host: String,
    #[serde(default)]
    pub ports: [u16; 2],
    #[serde(default)]
    pub supports_rfc5780: bool,
}

/// NAT 发现 v2 与具体中继 URL 绑定的 QAD 端点。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QadEndpointDiscovery {
    pub relay_url: String,
    pub host: String,
    pub port: u16,
}

/// `GET /api/v1/health` 的可选 `nat_discovery` v2 扩展；旧服务器缺失时回退 legacy 字段。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct NatDiscovery {
    #[serde(default)]
    pub version: u8,
    #[serde(default)]
    pub stun_sites: Vec<StunSiteDiscovery>,
    #[serde(default)]
    pub qad: Vec<QadEndpointDiscovery>,
}

impl NatDiscovery {
    /// 仅接受已确认的契约版本 2；未知版本按缺失处理并回退 legacy 字段。
    pub const fn is_v2(&self) -> bool {
        self.version == 2
    }

    /// 返回匹配指定中继 URL 的 QAD 端点（忽略尾部斜杠与大小写差异）。
    pub fn qad_for_relay(&self, relay_url: &str) -> Option<&QadEndpointDiscovery> {
        if !self.is_v2() {
            return None;
        }
        let target = relay_url.trim().trim_end_matches('/');
        self.qad.iter().find(|entry| {
            entry
                .relay_url
                .trim()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(target)
        })
    }
}

/// `GET /api/v1/health` 响应体。
#[derive(Clone, Debug, Deserialize)]
pub struct ServerHealthResponse {
    pub status: String,
    pub version: String,
    #[serde(default)]
    pub upstream_version: Option<String>,
    pub relay_url: Option<String>,
    pub embedded_relay_enabled: bool,
    pub registration_mode: String,
    #[serde(default)]
    pub relay_quic_port: Option<u16>,
    #[serde(default)]
    pub relay_stun_ports: Option<[u16; 2]>,
    #[serde(default)]
    pub relay_quic_cert_pem: Option<String>,
    #[serde(default)]
    pub nat_discovery: Option<NatDiscovery>,
}

impl ServerHealthResponse {
    /// 解析该健康响应针对指定中继 URL 的有效 QAD UDP 端口：v2 qad 优先，其次 legacy `relay_quic_port`。
    pub fn effective_qad_port_for(&self, relay_url: &str) -> Option<u16> {
        self.nat_discovery
            .as_ref()
            .and_then(|discovery| discovery.qad_for_relay(relay_url))
            .map(|entry| entry.port)
            .or(self.relay_quic_port)
    }
}

/// 将服务器通告的 STUN 站点（v2 优先，legacy 回退）写入中继提示；语义与传输层解耦。
pub fn collect_stun_sites_for_hint(
    health: &ServerHealthResponse,
    relay_url: Option<&str>,
) -> Vec<(String, [u16; 2])> {
    let mut sites = Vec::new();
    if let Some(discovery) = &health.nat_discovery
        && discovery.is_v2()
    {
        for site in discovery.stun_sites.iter().take(8) {
            let host = site.host.trim();
            if !host.is_empty() && site.ports.iter().any(|port| *port != 0) {
                sites.push((host.to_owned(), site.ports));
            }
        }
    }
    if sites.is_empty()
        && let Some(ports) = health.relay_stun_ports
        && let Some(url) = relay_url
        && let Ok(parsed) = RelayHostOnly::parse(url)
    {
        sites.push((parsed, ports));
    }
    sites
}

/// 仅提取中继 URL 主机，不引入 HTTP 客户端的额外依赖。
struct RelayHostOnly;

impl RelayHostOnly {
    fn parse(url: &str) -> Result<String, ()> {
        let trimmed = url.trim();
        let without_scheme = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .ok_or(())?;
        let authority = without_scheme.split('/').next().ok_or(())?;
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let host = if host.starts_with('[') {
            host.split(']').next().ok_or(())?.trim_start_matches('[')
        } else {
            host.split(':').next().unwrap_or(host)
        };
        if host.is_empty() {
            Err(())
        } else {
            Ok(host.to_owned())
        }
    }
}

/// 自建服务器三段真实连通性探测结果：HTTP `/api/v1/health`、`/relay` WebSocket Upgrade 握手与 UDP QAD 探测。
#[derive(Clone, Debug)]
pub struct ServerConnectivityProbe {
    pub health: ServerHealthResponse,
    pub http_latency_ms: u32,
    pub ws_relay_ok: Option<bool>,
    pub ws_relay_latency_ms: Option<u32>,
    pub ws_relay_detail: String,
    pub udp_qad_ok: Option<bool>,
    pub udp_qad_latency_ms: Option<u32>,
    pub udp_qad_detail: String,
}

/// 将服务端通告的 PEM 证书链解析为 X.509 DER 字节列表，供 `CustomRelayHint` 做 QAD 证书固定（跳过畸形块、绝不 panic）。
pub fn parse_pem_certs_to_der(pem: Option<&str>) -> Vec<Vec<u8>> {
    let Some(raw) = pem.map(str::trim).filter(|text| !text.is_empty()) else {
        return Vec::new();
    };
    CertificateDer::pem_slice_iter(raw.as_bytes())
        .filter_map(Result::ok)
        .map(|cert| cert.as_ref().to_vec())
        .collect()
}

/// 账号登录/注册返回的精简用户概要。
#[derive(Clone, Debug, Deserialize)]
pub struct ServerUserView {
    pub id: String,
    pub username: String,
}

/// `POST /api/v1/auth/{register,login}` 成功响应体。
#[derive(Clone, Debug, Deserialize)]
pub struct ServerAuthResponse {
    pub token: String,
    pub expires_at: String,
    pub user: ServerUserView,
}

/// `GET /api/v1/auth/me` 响应体。
#[derive(Clone, Debug, Deserialize)]
pub struct ServerMeResponse {
    pub id: String,
    pub username: String,
    pub device_count: u64,
    #[serde(default)]
    pub controller_count: u64,
}

/// 服务端单条设备视图（`POST /devices/register`、`heartbeat`、`GET /devices`、`PATCH` 共用）。
#[derive(Clone, Debug, Deserialize)]
pub struct ServerDeviceView {
    pub endpoint_id: String,
    pub name: String,
    pub os: String,
    #[serde(default)]
    pub role: Option<String>,
    pub favorite: bool,
    pub wol_mac: Option<String>,
    pub wol_broadcast: Option<String>,
    pub relay_url: Option<String>,
    #[serde(default)]
    pub direct_addrs: Vec<String>,
    pub last_seen_at: String,
    pub online: bool,
}

/// `GET /api/v1/devices` 响应体：
/// - `devices`：当前账号名下的受控桌面主机列表（`role = "host"`）；
/// - `controller_endpoint_ids`：当前账号名下已注册的移动端或纯主控桌面节点标识列表，
///   使用 `#[serde(default)]` 保持对未返回该字段的旧版自建服务器 100% 向后兼容。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ServerDevicesListResponse {
    #[serde(default)]
    pub devices: Vec<ServerDeviceView>,
    #[serde(default)]
    pub controller_endpoint_ids: Vec<String>,
}

/// `POST /api/v1/devices/register` 请求体：
/// - `role` 为 `None` 时服务端默认按桌面受控主机（`"host"`）注册；委派服务模式下桌面主控端显式传 `Some("controller")`；
/// - `favorite` 为 `None` 时省略字段，防止覆盖云端已保存的收藏状态。
#[derive(Clone, Debug, Serialize)]
pub struct RegisterDeviceRequest {
    pub endpoint_id: String,
    pub name: String,
    pub os: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wol_mac: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wol_broadcast: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
}

/// `POST /api/v1/devices/heartbeat` 请求体。
#[derive(Clone, Debug, Serialize)]
pub struct HeartbeatDeviceRequest {
    pub endpoint_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
}

/// `PATCH /api/v1/devices/{endpoint_id}` 请求体（仅序列化需更新的字段）。
#[derive(Clone, Debug, Default, Serialize)]
pub struct PatchDeviceRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
}

#[derive(Serialize)]
struct AuthRequest<'a> {
    username: &'a str,
    password: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    invite_code: Option<&'a str>,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorDetail,
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    code: String,
    message: String,
    retry_after_secs: Option<u64>,
}

/// `POST /api/v1/assist-links` 签发一次性限时协助链接请求体。
#[derive(Clone, Debug, Serialize)]
pub struct CreateAssistLinkRequest {
    pub device_name: String,
    pub ticket: String,
    pub access_mode: String,
    pub ttl_secs: u64,
    pub max_uses: u32,
}

/// 团队设备分组及当前用户在组内的 RBAC 权限摘要（`/api/v1/groups`）。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct TeamGroupSummaryDto {
    pub id: String,
    pub name: String,
    pub my_role: String,
    pub can_manage: bool,
    pub can_control: bool,
    pub can_view: bool,
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ListTeamGroupsResponse {
    #[serde(default)]
    pub groups: Vec<TeamGroupSummaryDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CreateTeamGroupRequest {
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpsertGroupMemberRequest {
    pub username: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BindGroupDeviceRequest {
    pub endpoint_id: String,
}

/// `POST /api/v1/assist-links` 成功响应体。
#[derive(Clone, Debug, Deserialize)]
pub struct CreateAssistLinkResponse {
    pub code: String,
    pub share_path: String,
    pub access_mode: String,
    pub remaining_uses: u32,
    pub expires_at: String,
    #[serde(default)]
    pub host_signal_token: String,
    #[serde(default)]
    pub viewer_signal_token: String,
}

/// `GET /api/v1/assist-links/{code}` 核销响应体。
#[derive(Clone, Debug, Deserialize)]
pub struct RedeemAssistLinkResponse {
    pub code: String,
    pub owner_user_id: String,
    pub device_name: String,
    pub ticket: String,
    pub access_mode: String,
    pub remaining_uses: u32,
    pub expires_at: String,
    #[serde(default)]
    pub viewer_signal_token: Option<String>,
}

/// 面向自建 `nndesk-server` 的异步 HTTP 客户端（复用内部连接池与 TLS 配置）。
#[derive(Clone)]
pub struct ServerApiClient {
    http: Client,
    stealth_knock_token: Arc<RwLock<Option<String>>>,
}

impl ServerApiClient {
    /// 创建带快速建连与请求超时的 HTTP 客户端（确保进程已安装 `ring` rustls 加密提供者）。
    pub fn new() -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = Client::builder()
            .connect_timeout(DEFAULT_HTTP_CONNECT_TIMEOUT)
            .timeout(DEFAULT_HTTP_TIMEOUT)
            .build()
            .map_err(|err| format!("初始化 HTTP 客户端失败：{err}"))?;
        let env_knock = std::env::var("NNDESK_STEALTH_KNOCK_TOKEN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Ok(Self {
            http,
            stealth_knock_token: Arc::new(RwLock::new(env_knock)),
        })
    }

    /// 热更新隐身敲门令牌（传 `None` 或空白则清除请求头）。
    pub fn set_stealth_knock_token(&self, token: Option<String>) {
        let clean = token.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        *self
            .stealth_knock_token
            .write()
            .unwrap_or_else(|p| p.into_inner()) = clean;
    }

    /// 读取当前生效的隐身敲门令牌。
    pub fn stealth_knock_token(&self) -> Option<String> {
        self.stealth_knock_token
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 规范化并校验服务器基础 URL（仅允许 `http://` 或 `https://`，自动剥离尾部斜杠）。
    pub fn normalize_base_url(raw: &str) -> Result<String, String> {
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err("请先填写自建服务器地址（例如 https://desk.example.com）".to_owned());
        }
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            return Err("服务器地址必须以 http:// 或 https:// 开头".to_owned());
        }
        Ok(trimmed.to_owned())
    }

    /// 探测 `GET /api/v1/health`，返回健康信息与实测往返毫秒耗时。
    pub async fn health(&self, server_url: &str) -> Result<(ServerHealthResponse, u32), String> {
        let base = Self::normalize_base_url(server_url)?;
        let started = Instant::now();
        let resp: ServerHealthResponse = self
            .send_json::<(), _>(Method::GET, &format!("{base}/api/v1/health"), None, None)
            .await?;
        let latency_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        Ok((resp, latency_ms))
    }

    /// 执行完整三段实测探测：
    /// 1. `GET /api/v1/health`（HTTP API 可达性与发现元数据）；
    /// 2. `/relay` HTTP/1.1 WebSocket Upgrade 握手（校验 Nginx/Caddy 反向代理是否真实放行 `Upgrade: websocket` 返回 101）；
    /// 3. UDP `relay_quic_port`（默认 7842）发送 RFC 9000 QUIC Version Negotiation 触发包实测公网 UDP 往返可达性。
    pub async fn probe_connectivity(
        &self,
        server_url: &str,
    ) -> Result<ServerConnectivityProbe, String> {
        let base = Self::normalize_base_url(server_url)?;
        let (health, http_latency_ms) = self.health(&base).await?;

        let (ws_relay_ok, ws_relay_latency_ms, ws_relay_detail) =
            if let Some(relay_url) = health.relay_url.as_deref() {
                probe_relay_websocket_upgrade(relay_url, self.stealth_knock_token().as_deref())
                    .await
            } else {
                (None, None, "未通告中继".to_owned())
            };

        let (udp_qad_ok, udp_qad_latency_ms, udp_qad_detail) =
            if let Some(quic_port) = health.relay_quic_port {
                let target_url = health.relay_url.as_deref().unwrap_or(&base);
                probe_udp_qad_reachability(target_url, quic_port).await
            } else {
                (None, None, "未启用 QAD".to_owned())
            };

        Ok(ServerConnectivityProbe {
            health,
            http_latency_ms,
            ws_relay_ok,
            ws_relay_latency_ms,
            ws_relay_detail,
            udp_qad_ok,
            udp_qad_latency_ms,
            udp_qad_detail,
        })
    }

    /// 调用 `POST /api/v1/auth/register` 注册新账号并返回会话令牌。
    pub async fn register(
        &self,
        server_url: &str,
        username: &str,
        password: &str,
        invite_code: Option<&str>,
    ) -> Result<ServerAuthResponse, String> {
        let base = Self::normalize_base_url(server_url)?;
        let body = AuthRequest {
            username: username.trim(),
            password,
            invite_code: invite_code.map(str::trim).filter(|s| !s.is_empty()),
        };
        self.send_json(
            Method::POST,
            &format!("{base}/api/v1/auth/register"),
            None,
            Some(&body),
        )
        .await
    }

    /// 调用 `POST /api/v1/auth/login` 登录并获取会话令牌。
    pub async fn login(
        &self,
        server_url: &str,
        username: &str,
        password: &str,
    ) -> Result<ServerAuthResponse, String> {
        let base = Self::normalize_base_url(server_url)?;
        let body = AuthRequest {
            username: username.trim(),
            password,
            invite_code: None,
        };
        self.send_json(
            Method::POST,
            &format!("{base}/api/v1/auth/login"),
            None,
            Some(&body),
        )
        .await
    }

    /// 调用 `POST /api/v1/auth/logout` 吊销当前 Bearer 令牌。
    pub async fn logout(&self, server_url: &str, token: &str) -> Result<(), String> {
        let base = Self::normalize_base_url(server_url)?;
        let _: serde_json::Value = self
            .send_json::<(), _>(
                Method::POST,
                &format!("{base}/api/v1/auth/logout"),
                Some(token),
                None,
            )
            .await?;
        Ok(())
    }

    /// 调用 `GET /api/v1/auth/me` 校验当前令牌有效性并获取账号概要。
    pub async fn me(&self, server_url: &str, token: &str) -> Result<ServerMeResponse, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json::<(), _>(
            Method::GET,
            &format!("{base}/api/v1/auth/me"),
            Some(token),
            None,
        )
        .await
    }

    /// 调用 `POST /api/v1/devices/register` 幂等绑定/刷新本机设备。
    pub async fn register_device(
        &self,
        server_url: &str,
        token: &str,
        req: &RegisterDeviceRequest,
    ) -> Result<ServerDeviceView, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json(
            Method::POST,
            &format!("{base}/api/v1/devices/register"),
            Some(token),
            Some(req),
        )
        .await
    }

    /// 调用 `POST /api/v1/devices/heartbeat` 续期本机在线态并上报最新可达地址。
    pub async fn heartbeat_device(
        &self,
        server_url: &str,
        token: &str,
        req: &HeartbeatDeviceRequest,
    ) -> Result<ServerDeviceView, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json(
            Method::POST,
            &format!("{base}/api/v1/devices/heartbeat"),
            Some(token),
            Some(req),
        )
        .await
    }

    /// 调用 `GET /api/v1/devices` 拉取当前账号名下受控主机列表（含实时 `online` 标志）与同账号主控白名单。
    pub async fn list_devices(
        &self,
        server_url: &str,
        token: &str,
    ) -> Result<ServerDevicesListResponse, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json::<(), _>(
            Method::GET,
            &format!("{base}/api/v1/devices"),
            Some(token),
            None,
        )
        .await
    }

    /// 调用 `PATCH /api/v1/devices/{endpoint_id}` 同步设备名称或收藏状态。
    pub async fn patch_device(
        &self,
        server_url: &str,
        token: &str,
        endpoint_id: &str,
        req: &PatchDeviceRequest,
    ) -> Result<ServerDeviceView, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json(
            Method::PATCH,
            &format!("{base}/api/v1/devices/{endpoint_id}"),
            Some(token),
            Some(req),
        )
        .await
    }

    /// 调用 `DELETE /api/v1/devices/{endpoint_id}` 从当前账号解绑并删除指定设备。
    pub async fn delete_device(
        &self,
        server_url: &str,
        token: &str,
        endpoint_id: &str,
    ) -> Result<(), String> {
        let base = Self::normalize_base_url(server_url)?;
        let _: serde_json::Value = self
            .send_json::<(), _>(
                Method::DELETE,
                &format!("{base}/api/v1/devices/{endpoint_id}"),
                Some(token),
                None,
            )
            .await?;
        Ok(())
    }

    /// 调用 `POST /api/v1/assist-links` 签发限时、限次一次性远程协助链接。
    pub async fn create_assist_link(
        &self,
        server_url: &str,
        token: &str,
        req: &CreateAssistLinkRequest,
    ) -> Result<CreateAssistLinkResponse, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json(
            Method::POST,
            &format!("{base}/api/v1/assist-links"),
            Some(token),
            Some(req),
        )
        .await
    }

    /// 调用 `GET /api/v1/assist-links/{code}` 核销一次性远程协助链接。
    pub async fn redeem_assist_link(
        &self,
        server_url: &str,
        code: &str,
    ) -> Result<RedeemAssistLinkResponse, String> {
        let base = Self::normalize_base_url(server_url)?;
        self.send_json::<(), _>(
            Method::GET,
            &format!("{base}/api/v1/assist-links/{}", code.trim()),
            None,
            None,
        )
        .await
    }

    /// 调用 `GET /api/v1/groups` 列出当前账号所属的全部团队设备分组及 RBAC 权限位。
    pub async fn list_team_groups(
        &self,
        server_url: &str,
        token: &str,
    ) -> Result<Vec<TeamGroupSummaryDto>, String> {
        let base = Self::normalize_base_url(server_url)?;
        let resp: ListTeamGroupsResponse = self
            .send_json::<(), _>(
                Method::GET,
                &format!("{base}/api/v1/groups"),
                Some(token),
                None,
            )
            .await?;
        Ok(resp.groups)
    }

    /// 调用 `POST /api/v1/groups` 创建团队设备分组（创建者自动成为 `owner`）。
    pub async fn create_team_group(
        &self,
        server_url: &str,
        token: &str,
        name: &str,
    ) -> Result<TeamGroupSummaryDto, String> {
        let base = Self::normalize_base_url(server_url)?;
        let req = CreateTeamGroupRequest {
            name: name.trim().to_owned(),
        };
        self.send_json(
            Method::POST,
            &format!("{base}/api/v1/groups"),
            Some(token),
            Some(&req),
        )
        .await
    }

    /// 调用 `POST /api/v1/groups/{group_id}/members` 增改团队成员及其 RBAC 角色（`admin`/`operator`/`viewer`）。
    pub async fn upsert_team_group_member(
        &self,
        server_url: &str,
        token: &str,
        group_id: &str,
        username: &str,
        role: &str,
    ) -> Result<(), String> {
        let base = Self::normalize_base_url(server_url)?;
        let req = UpsertGroupMemberRequest {
            username: username.trim().to_owned(),
            role: role.trim().to_owned(),
        };
        let _: serde_json::Value = self
            .send_json(
                Method::POST,
                &format!("{base}/api/v1/groups/{}/members", group_id.trim()),
                Some(token),
                Some(&req),
            )
            .await?;
        Ok(())
    }

    /// 调用 `POST /api/v1/groups/{group_id}/devices` 将设备绑定到指定团队分组。
    pub async fn bind_device_to_team_group(
        &self,
        server_url: &str,
        token: &str,
        group_id: &str,
        endpoint_id: &str,
    ) -> Result<(), String> {
        let base = Self::normalize_base_url(server_url)?;
        let req = BindGroupDeviceRequest {
            endpoint_id: endpoint_id.trim().to_owned(),
        };
        let _: serde_json::Value = self
            .send_json(
                Method::POST,
                &format!("{base}/api/v1/groups/{}/devices", group_id.trim()),
                Some(token),
                Some(&req),
            )
            .await?;
        Ok(())
    }

    /// 统一发送 JSON 请求并按 `docs/api.md` 错误协议解析可读中文错误。
    async fn send_json<B, R>(
        &self,
        method: Method,
        url: &str,
        bearer_token: Option<&str>,
        body: Option<&B>,
    ) -> Result<R, String>
    where
        B: Serialize + ?Sized,
        R: for<'de> Deserialize<'de>,
    {
        let mut req = self.http.request(method, url);
        if let Some(knock) = self.stealth_knock_token() {
            req = req.header(STEALTH_KNOCK_HEADER, knock);
        }
        if let Some(token) = bearer_token {
            req = req.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(payload) = body {
            let encoded =
                serde_json::to_vec(payload).map_err(|err| format!("序列化请求体失败：{err}"))?;
            req = req
                .header(CONTENT_TYPE, "application/json; charset=utf-8")
                .body(encoded);
        }

        let response = req
            .send()
            .await
            .map_err(|err| format!("无法连接自建服务器：{err}"))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| format!("读取服务器响应失败：{err}"))?;

        if !status.is_success() {
            return Err(format_server_error(status, &bytes));
        }

        serde_json::from_slice(&bytes).map_err(|err| {
            format!(
                "解析服务器 JSON 响应失败（HTTP {}）：{err}",
                status.as_u16()
            )
        })
    }
}

/// 将领域 `DeviceOs` 转换为 `nndesk-server` API 约定的小写枚举字符串。
pub const fn device_os_to_api(os: DeviceOs) -> &'static str {
    match os {
        DeviceOs::Windows => "windows",
        DeviceOs::MacOs => "macos",
        DeviceOs::Linux => "linux",
        DeviceOs::Unknown => "unknown",
    }
}

/// 将 `nndesk-server` 返回的 `os` 字符串解析为领域 `DeviceOs`。
pub fn api_to_device_os(raw: &str) -> DeviceOs {
    match raw.trim().to_ascii_lowercase().as_str() {
        "windows" => DeviceOs::Windows,
        "macos" | "darwin" => DeviceOs::MacOs,
        "linux" => DeviceOs::Linux,
        _ => DeviceOs::Unknown,
    }
}

/// 判断服务端设备条目是否属于纯主控端（`role == "controller"` 或移动端系统 `android` / `ios`），
/// 防止异常或全量响应中的不可被控主控节点混入桌面受控主机设备簿。
pub fn is_controller_device_view(view: &ServerDeviceView) -> bool {
    if view
        .role
        .as_deref()
        .is_some_and(|role| role.trim().eq_ignore_ascii_case("controller"))
    {
        return true;
    }
    matches!(
        view.os.trim().to_ascii_lowercase().as_str(),
        "android" | "ios"
    )
}

/// 解析 `nndesk-server` 统一错误结构，保留防爆破 `retry_after_secs` 与可读中文说明。
fn format_server_error(status: StatusCode, body: &[u8]) -> String {
    if let Ok(env) = serde_json::from_slice::<ApiErrorEnvelope>(body) {
        if let Some(retry) = env.error.retry_after_secs {
            return format!(
                "{}（错误码：{}，请 {} 秒后重试）",
                env.error.message, env.error.code, retry
            );
        }
        return format!("{}（{}）", env.error.message, env.error.code);
    }
    format!("自建服务器返回异常状态 HTTP {}", status.as_u16())
}

/// 将通告的 `relay_url` 规范化为实际 WebSocket Upgrade 探测地址（确保指向 `/relay` 路径）。
pub fn build_relay_upgrade_probe_url(relay_url: &str) -> String {
    let trimmed = relay_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/relay") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/relay")
    }
}

/// 真实探测自建中继 `/relay` 的 HTTP/1.1 WebSocket Upgrade 握手（强制 `http1_only`，防止 HTTPS 自动升级 H2 绕过 Upgrade 检测）。
async fn probe_relay_websocket_upgrade(
    relay_url: &str,
    knock_token: Option<&str>,
) -> (Option<bool>, Option<u32>, String) {
    let target = build_relay_upgrade_probe_url(relay_url);
    let client = match Client::builder()
        .http1_only()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(4))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return (
                Some(false),
                None,
                format!("WS 客户端初始化失败：{err}"),
            );
        }
    };
    let started = Instant::now();
    let mut req = client
        .get(&target)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Sec-WebSocket-Protocol", "iroh-relay");
    if let Some(knock) = knock_token {
        req = req.header(STEALTH_KNOCK_HEADER, knock);
    }
    match req.send().await {
        Ok(resp) => {
            let ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            let status = resp.status();
            if status == StatusCode::SWITCHING_PROTOCOLS {
                (Some(true), Some(ms), format!("WS /relay 正常({ms}ms)"))
            } else {
                (
                    Some(false),
                    Some(ms),
                    format!(
                        "WS /relay 握手异常(HTTP {}，请检查反代 Upgrade/Connection 头)",
                        status.as_u16()
                    ),
                )
            }
        }
        Err(err) => (
            Some(false),
            None,
            format!("WS /relay 不可达({err})"),
        ),
    }
}

/// 构造 RFC 9000 GREASE 版本的 1200 字节 QUIC Initial 探测包，用于触发标准 QUIC/QAD 服务端立即回发 Version Negotiation 包。
pub fn build_quic_version_negotiation_probe() -> Vec<u8> {
    let mut pkt = vec![0u8; 1200];
    // Long Header (0x80) | Fixed Bit (0x40) | Initial (0x00)
    pkt[0] = 0xC0;
    // GREASE unsupported QUIC version (0x0a0a0a0a) -> RFC 9000 §6 mandates Version Negotiation reply
    pkt[1..5].copy_from_slice(&0x0a0a_0a0au32.to_be_bytes());
    // DCID len = 8
    pkt[5] = 8;
    pkt[6..14].copy_from_slice(b"nndprobe");
    // SCID len = 8
    pkt[14] = 8;
    pkt[15..23].copy_from_slice(b"qadcheck");
    pkt
}

/// 从 `http(s)://host[:port]/...` 提取纯主机名（自动剥离 IPv6 方括号）。
pub fn extract_host_from_http_url(raw_url: &str) -> Option<String> {
    let without_scheme = raw_url
        .trim()
        .strip_prefix("https://")
        .or_else(|| raw_url.trim().strip_prefix("http://"))?;
    let authority = without_scheme.split('/').next()?.trim();
    if authority.is_empty() {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        return Some(rest[..end].to_owned());
    }
    let host = authority.split(':').next()?.trim();
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

/// 实测中继服务器 UDP QAD（默认 7842）双向可达性：发送 RFC 9000 QUIC Version Negotiation 触发包并等待回包。
async fn probe_udp_qad_reachability(
    target_url: &str,
    quic_port: u16,
) -> (Option<bool>, Option<u32>, String) {
    let Some(host) = extract_host_from_http_url(target_url) else {
        return (
            Some(false),
            None,
            format!("UDP {quic_port} 无法解析主机名"),
        );
    };
    let resolved = match tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((host.as_str(), quic_port)),
    )
    .await
    {
        Ok(Ok(mut iter)) => iter.next(),
        _ => None,
    };
    let Some(remote_addr) = resolved else {
        return (
            Some(false),
            None,
            format!("UDP {quic_port} DNS 解析失败"),
        );
    };
    let bind_addr = if remote_addr.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let Ok(sock) = tokio::net::UdpSocket::bind(bind_addr).await else {
        return (Some(false), None, format!("UDP {quic_port} 本地套接字失败"));
    };
    let probe = build_quic_version_negotiation_probe();
    let started = Instant::now();
    if let Err(err) = sock.send_to(&probe, remote_addr).await {
        return (
            Some(false),
            None,
            format!("UDP {quic_port} 发送失败({err})"),
        );
    }
    let mut buf = [0u8; 2048];
    match tokio::time::timeout(Duration::from_millis(1200), sock.recv_from(&mut buf)).await {
        Ok(Ok((len, _))) if len >= 5 => {
            let ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            (Some(true), Some(ms), format!("UDP {quic_port} 正常({ms}ms)"))
        }
        Ok(Ok(_)) => {
            let ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            (Some(true), Some(ms), format!("UDP {quic_port} 有响应({ms}ms)"))
        }
        Ok(Err(err)) => (
            Some(false),
            None,
            format!("UDP {quic_port} 不可达({err}，请放行安全组 UDP/{quic_port})"),
        ),
        Err(_) => (
            Some(false),
            None,
            format!("UDP {quic_port} 超时(请检查防火墙/安全组是否放行 UDP/{quic_port})"),
        ),
    }
}
