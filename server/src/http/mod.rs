//! HTTP/JSON API 路由组装、共享应用状态、受控 CORS、同源 `/relay` 与 `/web/` 静态托管入口（`axum 0.8`）。
//!
//! @author kongweiguang

pub mod assist_links;
pub mod auth;
pub mod client_ip;
pub mod cors;
pub mod devices;
pub mod rbac;
pub mod relay_proxy;
pub mod stealth;
pub mod update_check;
pub mod web_static;
pub mod webrtc_signal;

pub use client_ip::ClientIp;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, RwLock},
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, State},
    http::{HeaderMap, header::AUTHORIZATION, request::Parts},
    middleware,
    routing::{any, delete, get, patch, post},
};
use chrono::Utc;
use serde::Serialize;
use url::Url;

use crate::{
    config::{RegistrationMode, ServerConfig},
    domain::{LoginRateLimiter, RegisterRateLimiter, SessionRecord, UserRecord},
    error::ServerError,
    http::client_ip::{PeerIp, derive_same_origin_relay_url, is_loopback_url_or_authority},
    security::{PasswordHashParams, hash_bearer_token},
    storage::SqliteStore,
};

/// 单个 JSON 请求体最大允许字节数（64 KiB），防止超大请求体耗尽内存。
const MAX_HTTP_BODY_BYTES: usize = 64 * 1024;

/// 跨 HTTP 处理函数共享的服务上下文。
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub store: SqliteStore,
    pub rate_limiter: Arc<LoginRateLimiter>,
    pub register_limiter: Arc<RegisterRateLimiter>,
    pub password_params: PasswordHashParams,
    pub dummy_password_hash: Arc<String>,
    pub advertised_relay_url: Option<String>,
    pub embedded_relay_enabled: bool,
    pub embedded_relay_bound_addr: Option<SocketAddr>,
    pub embedded_relay_proxy_addr: Option<SocketAddr>,
    pub relay_quic_port: Option<u16>,
    pub relay_stun_ports: Option<[u16; 2]>,
    pub qos_probe_ports: Vec<u16>,
    pub faketcp_port: Option<u16>,
    pub relay_quic_cert_pem: Arc<RwLock<Option<String>>>,
    pub web_dir: Option<Arc<PathBuf>>,
    pub assist_links: Arc<assist_links::AssistLinkStore>,
    pub webrtc_signals: Arc<webrtc_signal::WebRtcSignalHub>,
    pub audit: Arc<crate::ext::security_audit::SecurityAuditLogger>,
    pub access_guard: Arc<crate::ext::access_guard::AccessGuard>,
}

/// 经 `Authorization: Bearer <token>` 认证通过后的当前请求上下文。
#[derive(Clone, Debug)]
pub struct AuthenticatedSession {
    pub user: UserRecord,
    pub session: SessionRecord,
}

impl FromRequestParts<AppState> for AuthenticatedSession {
    type Rejection = ServerError;

    /// 从请求头提取 Bearer Token，计算 BLAKE3 摘要并核验会话有效性与账号状态。
    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let header_value = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|val| val.to_str().ok())
            .ok_or_else(|| {
                ServerError::Unauthorized("缺少 Authorization Bearer 令牌".to_owned())
            })?;

        let token = header_value
            .strip_prefix("Bearer ")
            .or_else(|| header_value.strip_prefix("bearer "))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                ServerError::Unauthorized("Authorization 头格式必须为 Bearer <token>".to_owned())
            })?;

        let token_hash = hash_bearer_token(token);
        let now = Utc::now();
        let Some((session, user)) = state
            .store
            .authenticate_session(token_hash, now)
            .await?
        else {
            return Err(ServerError::Unauthorized(
                "登录令牌无效、已过期或已注销".to_owned(),
            ));
        };

        // 实时观测同一会话令牌的来源 IP 漂移（用于 RULE-AUTH-003 令牌盗用检测与在线会话列表）。
        if let Ok(ClientIp(client_ip)) = ClientIp::from_request_parts(parts, state).await
            && !client_ip.is_empty()
            && client_ip != "unknown"
            && let Ok(Some(prev_ip)) = state
                .store
                .touch_session_ip_and_detect_drift(session.id.clone(), client_ip.clone(), now)
                .await
        {
            state.audit.record(
                "session_ip_drift",
                crate::ext::security_audit::AuditSeverity::High,
                &client_ip,
                &user.username,
                &session.id,
                "allow",
                &format!("会话令牌来源 IP 由 {prev_ip} 漂移至 {client_ip}"),
            );
        }

        Ok(Self { user, session })
    }
}

/// NAT 发现契约 v2：在保留旧健康字段的前提下，显式区分 STUN 观测点与逐中继 QAD 端点。
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct NatDiscovery {
    pub version: u8,
    pub stun_sites: Vec<StunSite>,
    pub qad: Vec<QadEndpoint>,
}

/// 单个 STUN 观测站点；显式声明能力避免客户端把基础 RFC 5389 误当作 RFC 5780 过滤行为探测。
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StunSite {
    pub id: String,
    pub host: String,
    pub ports: [u16; 2],
    pub supports_rfc5780: bool,
}

/// 与具体中继 URL 绑定的 QAD（QUIC 地址发现）端点，避免多中继时主机/端口歧义。
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct QadEndpoint {
    pub relay_url: String,
    pub host: String,
    pub port: u16,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    upstream_version: &'static str,
    relay_url: Option<String>,
    embedded_relay_enabled: bool,
    relay_quic_port: Option<u16>,
    pub relay_stun_ports: Option<[u16; 2]>,
    qos_probe_ports: Vec<u16>,
    faketcp_port: Option<u16>,
    relay_quic_cert_pem: Option<String>,
    registration_mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    nat_discovery: Option<NatDiscovery>,
}

#[derive(Serialize)]
struct RelayNodeDescriptor {
    id: String,
    url: String,
    load_pct: u8,
    mode_factor: f32,
    qos_probe_ports: Vec<u16>,
    faketcp_port: Option<u16>,
}

#[derive(Serialize)]
struct RelaysResponse {
    nodes: Vec<RelayNodeDescriptor>,
}

/// `GET /api/v1/relays`：下发可用中继候选池与 UU L1 多端口探测池，供客户端 1000 分总路径路由打分。
async fn relays_handler(
    State(state): State<AppState>,
    PeerIp(peer_ip): PeerIp,
    headers: HeaderMap,
) -> Json<RelaysResponse> {
    let mut nodes = Vec::new();
    if let Some(primary_url) = resolve_health_relay_url(&state, peer_ip, &headers) {
        nodes.push(RelayNodeDescriptor {
            id: "primary".to_owned(),
            url: primary_url,
            load_pct: 10,
            mode_factor: 1.0,
            qos_probe_ports: state.qos_probe_ports.clone(),
            faketcp_port: state.faketcp_port,
        });
    }
    for (idx, extra) in state.config.extra_relay_urls.iter().enumerate() {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            nodes.push(RelayNodeDescriptor {
                id: format!("cluster-{}", idx + 1),
                url: trimmed.to_owned(),
                load_pct: 20,
                mode_factor: 0.9,
                qos_probe_ports: Vec::new(),
                faketcp_port: None,
            });
        }
    }
    Json(RelaysResponse { nodes })
}

/// `GET /api/v1/health`：返回服务健康状态、版本、自发现中继地址、QAD UDP 端口/最新固定证书、注册策略
/// 以及向后兼容的 `nat_discovery` v2 扩展。
///
/// 双端口 STUN 仅发布已成功绑定的一对端口，缺失时保持其他发现字段可用；旧字段值语义不变。
/// 同源中继推导规则：
/// - 显式配置了 `--public-relay-url` 或禁用了内置中继时，始终原样返回 `advertised_relay_url`；
/// - 未显式配置 `--public-relay-url` 且内置中继监听通配地址（`0.0.0.0` / `::`），或内置中继监听环回
///   但客户端通过非环回 `Host` / 可信反代域名访问时，结合请求 `Host` 与可信 `X-Forwarded-Proto` 推导
///   同源 `http(s)://<host>/relay`，避免对跨机客户端错误返回 `http://127.0.0.1:3340`。
async fn health_handler(
    State(state): State<AppState>,
    PeerIp(peer_ip): PeerIp,
    headers: HeaderMap,
) -> Json<HealthResponse> {
    let mode: RegistrationMode = state.config.registration_mode;
    let relay_quic_cert_pem = state
        .relay_quic_cert_pem
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let relay_url = resolve_health_relay_url(&state, peer_ip, &headers);
    let nat_discovery = build_nat_discovery(&state, relay_url.as_deref(), peer_ip, &headers);
    Json(HealthResponse {
        status: "ok",
        version: crate::SERVER_INTERNAL_VERSION,
        upstream_version: crate::SERVER_UPSTREAM_VERSION,
        relay_url,
        embedded_relay_enabled: state.embedded_relay_enabled,
        relay_quic_port: state.relay_quic_port,
        relay_stun_ports: state.relay_stun_ports,
        qos_probe_ports: state.qos_probe_ports.clone(),
        faketcp_port: state.faketcp_port,
        relay_quic_cert_pem,
        registration_mode: mode.as_str(),
        nat_discovery,
    })
}

/// 构建 NAT 发现 v2 扩展：旧字段始终按实际绑定值保留，本结构仅承载外部可达地址与能力声明。
///
/// 回退规则：未显式配置对外主机时优先取本次解析出的中继 URL 主机，再退到请求 Host 推导的同源主机名；
/// 未显式配置对外端口时回退为实际绑定端口。只有存在可用 STUN 站点或 QAD 端点时才输出对象。
fn build_nat_discovery(
    state: &AppState,
    relay_url: Option<&str>,
    peer_ip: Option<std::net::IpAddr>,
    headers: &HeaderMap,
) -> Option<NatDiscovery> {
    let relay_host = relay_url.and_then(url_host);
    let fallback_host = relay_host.clone().or_else(|| {
        derive_same_origin_relay_url(peer_ip, headers, &state.config.trusted_proxies)
            .as_deref()
            .and_then(url_host)
    });

    let mut stun_sites = Vec::new();
    if let Some(bound_ports) = state.relay_stun_ports {
        let host = state
            .config
            .public_stun_host
            .clone()
            .or_else(|| fallback_host.clone())
            .or_else(|| advertiseable_bind_ip(state.config.stun_bind));
        if let Some(host) = host {
            stun_sites.push(StunSite {
                id: "embedded".to_owned(),
                host,
                ports: state.config.public_stun_ports.unwrap_or(bound_ports),
                supports_rfc5780: false,
            });
        }
    }
    for site in &state.config.extra_stun_sites {
        stun_sites.push(StunSite {
            id: site.id.trim().to_owned(),
            host: site.host.trim().to_owned(),
            ports: site.ports,
            supports_rfc5780: site.supports_rfc5780,
        });
    }

    let mut qad = Vec::new();
    if let (Some(bound_port), Some(url)) = (state.relay_quic_port, relay_url) {
        let host = state
            .config
            .public_relay_quic_host
            .clone()
            .or_else(|| relay_host.or_else(|| url_host(url)));
        if let Some(host) = host {
            qad.push(QadEndpoint {
                relay_url: url.to_owned(),
                host,
                port: state.config.public_relay_quic_port.unwrap_or(bound_port),
            });
        }
    }

    (!stun_sites.is_empty() || !qad.is_empty()).then_some(NatDiscovery {
        version: 2,
        stun_sites,
        qad,
    })
}

/// 提取合法 URL 的主机名（IPv6 返回裸地址），用于关联对外主机与中继地址。
fn url_host(url: &str) -> Option<String> {
    match Url::parse(url).ok()?.host()? {
        url::Host::Domain(domain) => Some(domain.to_owned()),
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        url::Host::Ipv6(ip) => Some(ip.to_string()),
    }
}

/// 监听地址仅在非通配时作为最后的对外 STUN 主机回退，避免通告不可达的 0.0.0.0/::。
fn advertiseable_bind_ip(bind: SocketAddr) -> Option<String> {
    let ip = bind.ip().to_canonical();
    (!ip.is_unspecified()).then(|| ip.to_string())
}

/// 根据显式配置、内置中继绑定形态及当前请求头决定 `/api/v1/health` 返回的 `relay_url`。
fn resolve_health_relay_url(
    state: &AppState,
    peer_ip: Option<std::net::IpAddr>,
    headers: &HeaderMap,
) -> Option<String> {
    if state.config.public_relay_url.is_some() || !state.embedded_relay_enabled {
        return state.advertised_relay_url.clone();
    }

    let bound_ip = state
        .embedded_relay_bound_addr
        .map(|addr| addr.ip().to_canonical());
    let derived = derive_same_origin_relay_url(peer_ip, headers, &state.config.trusted_proxies);

    match (bound_ip, derived) {
        (Some(ip), Some(url)) if ip.is_unspecified() => Some(url),
        (Some(ip), Some(url)) if ip.is_loopback() && !is_loopback_url_or_authority(&url) => {
            Some(url)
        }
        _ => state.advertised_relay_url.clone(),
    }
}

/// 组装全部 `/api/v1/*`、`/web/*`、同源 `/relay` 路由，并附加受控 CORS 与安全请求体上限。
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/health", get(health_handler))
        .route("/api/v1/update/check", get(update_check::check_update_handler))
        .route("/api/v1/relays", get(relays_handler))
        .route(
            "/api/v1/assist-links",
            post(assist_links::create_assist_link),
        )
        .route(
            "/api/v1/assist-links/{code}",
            get(assist_links::redeem_assist_link),
        )
        .route(
            "/api/v1/webrtc/signal/{room}",
            post(webrtc_signal::publish_signal).get(webrtc_signal::poll_signals),
        )
        .route(
            "/api/v1/groups",
            post(rbac::create_group).get(rbac::list_groups),
        )
        .route(
            "/api/v1/groups/{group_id}/members",
            post(rbac::upsert_group_member),
        )
        .route(
            "/api/v1/groups/{group_id}/devices",
            post(rbac::bind_group_device).get(rbac::list_group_devices),
        )
        .route("/api/v1/auth/register", post(auth::register))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/auth/me", get(auth::me))
        .route("/api/v1/auth/totp/setup", post(crate::ext::admin::totp_setup))
        .route("/api/v1/auth/totp/confirm", post(crate::ext::admin::totp_confirm))
        .route("/api/v1/auth/totp/disable", post(crate::ext::admin::totp_disable))
        .route("/api/v1/auth/oidc/config", get(crate::ext::oidc::oidc_public_config))
        .route("/api/v1/auth/oidc/authorize", get(crate::ext::oidc::oidc_authorize))
        .route("/api/v1/auth/oidc/callback", get(crate::ext::oidc::oidc_callback))
        .route(
            "/api/v1/auth/oidc/backchannel-logout",
            post(crate::ext::oidc::oidc_backchannel_logout),
        )
        .route(
            "/api/v1/admin/users",
            get(crate::ext::admin::admin_list_users).post(crate::ext::admin::admin_create_user),
        )
        .route(
            "/api/v1/admin/users/{username}/disable",
            post(crate::ext::admin::admin_disable_user),
        )
        .route(
            "/api/v1/admin/users/{username}/enable",
            post(crate::ext::admin::admin_enable_user),
        )
        .route(
            "/api/v1/admin/users/{username}/reset-password",
            post(crate::ext::admin::admin_reset_password),
        )
        .route(
            "/api/v1/admin/users/{username}/revoke-sessions",
            post(crate::ext::admin::admin_revoke_user_sessions),
        )
        .route(
            "/api/v1/admin/users/{username}/disable-totp",
            post(crate::ext::admin::admin_disable_user_totp),
        )
        .route(
            "/api/v1/admin/sessions",
            get(crate::ext::admin::admin_list_sessions),
        )
        .route(
            "/api/v1/admin/sessions/{session_id}",
            delete(crate::ext::admin::admin_revoke_single_session),
        )
        .route(
            "/api/v1/admin/ip-rules",
            get(crate::ext::admin::admin_list_ip_rules)
                .post(crate::ext::admin::admin_upsert_ip_rule),
        )
        .route(
            "/api/v1/admin/ip-rules/{id}",
            delete(crate::ext::admin::admin_delete_ip_rule),
        )
        .route(
            "/api/v1/admin/audit/events",
            get(crate::ext::admin::admin_audit_events),
        )
        .route(
            "/api/v1/admin/audit/analyze",
            post(crate::ext::admin::admin_audit_analyze),
        )
        .route("/admin", get(crate::ext::admin::redirect_admin_root))
        .route("/admin/", get(crate::ext::admin::serve_admin_console))
        .route("/api/v1/devices/register", post(devices::register_device))
        .route("/api/v1/devices/heartbeat", post(devices::heartbeat_device))
        .route("/api/v1/devices", get(devices::list_devices))
        .route(
            "/api/v1/devices/{endpoint_id}",
            patch(devices::patch_device).delete(devices::delete_device),
        )
        .route("/web", get(web_static::redirect_web_root))
        .route(
            "/web/",
            get(web_static::serve_web_index).head(web_static::serve_web_index),
        )
        .route(
            "/web/{*path}",
            get(web_static::serve_web_asset).head(web_static::serve_web_asset),
        )
        .route("/relay", any(relay_proxy::proxy_relay_request))
        .route("/relay/{*rest}", any(relay_proxy::proxy_relay_request))
        .route("/ping", get(relay_proxy::proxy_relay_request))
        .route("/generate_204", get(relay_proxy::proxy_relay_request))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            stealth::stealth_knock_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::ext::access_guard::access_guard_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            cors::cors_middleware,
        ))
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .with_state(state)
}
