//! 零信任 IP 访问控制（CIDR 白/黑名单）、单 IP API 速率限制与 `/relay` 并发连接上限守卫。
//!
//! 借鉴 VentoSiteProxy（Fail-Closed 白名单）与 HP-Lite（CIDR 规则 + 设备/来源并发上限）：
//! - 静态启动配置 + 动态 SQLite `fork_ip_rules` 合并热缓存，热路径零数据库 I/O；
//! - 黑名单优先于白名单；白名单非空时未命中的公网/内网来源一律拒绝（环回地址除外，除非显式拉黑）；
//! - 每次拦截自动写入防篡改安全审计日志，供确定性规则与 AI 安全审计研判。

use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    str::FromStr,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{
    domain::IpCidr,
    error::ServerError,
    ext::{
        account_store::IpRuleRecord,
        security_audit::{AuditSeverity, SecurityAuditLogger},
    },
    http::{AppState, ClientIp},
};

const MAX_TRACKED_RATE_IPS: usize = 8_192;
const RATE_WINDOW: Duration = Duration::from_secs(60);

/// 合并后的热缓存 IP 策略（静态配置 + 动态持久化规则）。
#[derive(Clone, Default)]
struct IpAclSnapshot {
    static_allow: Vec<IpCidr>,
    static_block: Vec<IpCidr>,
    dynamic_allow: Vec<IpCidr>,
    dynamic_block: Vec<IpCidr>,
}

/// 零信任访问控制与抗刷守卫（全服共享）。
pub struct AccessGuard {
    acl: RwLock<IpAclSnapshot>,
    max_api_rpm_per_ip: u32,
    max_relay_conns_per_ip: u32,
    api_windows: Mutex<HashMap<String, VecDeque<Instant>>>,
    relay_active_conns: Arc<Mutex<HashMap<String, u32>>>,
}

/// RAII 并发连接许可证：`/relay` WebSocket 隧道结束或 drop 时自动归还该 IP 的并发配额。
pub struct RelayTunnelPermit {
    ip: String,
    active: Arc<Mutex<HashMap<String, u32>>>,
}

impl Drop for RelayTunnelPermit {
    fn drop(&mut self) {
        let mut map = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = map.get_mut(&self.ip) {
            if *count <= 1 {
                map.remove(&self.ip);
            } else {
                *count -= 1;
            }
        }
    }
}

/// 单次 IP 策略校验结论。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IpAclDecision {
    Allow,
    BlockedByDenylist,
    DeniedByAllowlist,
}

impl AccessGuard {
    /// 依据静态 CIDR 列表、单 IP 每分钟 API 请求上限与单 IP 中继并发上限构造守卫。
    pub fn new(
        static_allow: Vec<IpCidr>,
        static_block: Vec<IpCidr>,
        max_api_rpm_per_ip: u32,
        max_relay_conns_per_ip: u32,
    ) -> Self {
        Self {
            acl: RwLock::new(IpAclSnapshot {
                static_allow,
                static_block,
                dynamic_allow: Vec::new(),
                dynamic_block: Vec::new(),
            }),
            max_api_rpm_per_ip,
            max_relay_conns_per_ip,
            api_windows: Mutex::new(HashMap::new()),
            relay_active_conns: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 从数据库最新动态规则列表热刷新内存 CIDR 缓存（原子替换，无需重启）。
    pub fn refresh_dynamic_rules(&self, records: &[IpRuleRecord]) {
        let mut dyn_allow = Vec::new();
        let mut dyn_block = Vec::new();
        for rec in records {
            if let Ok(cidr) = IpCidr::from_str(&rec.cidr) {
                match rec.action.as_str() {
                    "allow" => dyn_allow.push(cidr),
                    "block" => dyn_block.push(cidr),
                    _ => {}
                }
            }
        }
        let mut guard = self
            .acl
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.dynamic_allow = dyn_allow;
        guard.dynamic_block = dyn_block;
    }

    /// 执行 Fail-Closed CIDR 访问判定：黑名单优先，其次若白名单非空则仅放行白名单与未显式拉黑的环回地址。
    pub fn evaluate_ip(&self, ip_str: &str) -> IpAclDecision {
        let Ok(raw_ip) = ip_str.parse::<IpAddr>() else {
            let guard = self
                .acl
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let has_allowlist = !guard.static_allow.is_empty() || !guard.dynamic_allow.is_empty();
            return if has_allowlist {
                IpAclDecision::DeniedByAllowlist
            } else {
                IpAclDecision::Allow
            };
        };
        let ip = raw_ip.to_canonical();
        let guard = self
            .acl
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.static_block.iter().any(|c| c.contains(ip))
            || guard.dynamic_block.iter().any(|c| c.contains(ip))
        {
            return IpAclDecision::BlockedByDenylist;
        }
        let has_allowlist = !guard.static_allow.is_empty() || !guard.dynamic_allow.is_empty();
        if !has_allowlist || ip.is_loopback() {
            return IpAclDecision::Allow;
        }
        if guard.static_allow.iter().any(|c| c.contains(ip))
            || guard.dynamic_allow.iter().any(|c| c.contains(ip))
        {
            IpAclDecision::Allow
        } else {
            IpAclDecision::DeniedByAllowlist
        }
    }

    /// 检查并扣减单 IP 滑动 60 秒 API 请求配额（`max_api_rpm_per_ip == 0` 表示不限制）。
    pub fn check_api_rate(&self, client_ip: &str) -> Result<(), u64> {
        if self.max_api_rpm_per_ip == 0 {
            return Ok(());
        }
        let now = Instant::now();
        let mut map = self
            .api_windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map.len() >= MAX_TRACKED_RATE_IPS && !map.contains_key(client_ip) {
            map.retain(|_, dq| {
                dq.back()
                    .is_some_and(|t| now.saturating_duration_since(*t) < RATE_WINDOW)
            });
        }
        let dq = map.entry(client_ip.to_owned()).or_default();
        while dq
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= RATE_WINDOW)
        {
            dq.pop_front();
        }
        if dq.len() >= self.max_api_rpm_per_ip as usize {
            let retry = dq
                .front()
                .map(|oldest| {
                    RATE_WINDOW
                        .saturating_sub(now.saturating_duration_since(*oldest))
                        .as_secs()
                        .max(1)
                })
                .unwrap_or(10);
            return Err(retry);
        }
        dq.push_back(now);
        Ok(())
    }

    /// 申请一条 `/relay` WebSocket 并发连接配额；超限时返回 `Err(max_limit)`。
    pub fn try_acquire_relay_permit(&self, client_ip: &str) -> Result<Option<RelayTunnelPermit>, u32> {
        if self.max_relay_conns_per_ip == 0 {
            return Ok(None);
        }
        let mut map = self
            .relay_active_conns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(client_ip.to_owned()).or_insert(0);
        if *entry >= self.max_relay_conns_per_ip {
            return Err(self.max_relay_conns_per_ip);
        }
        *entry += 1;
        Ok(Some(RelayTunnelPermit {
            ip: client_ip.to_owned(),
            active: Arc::clone(&self.relay_active_conns),
        }))
    }

    /// 查询当前活跃 `/relay` 并发连接总数与独立 IP 数（用于管理台状态卡片）。
    pub fn relay_concurrency_stats(&self) -> (u64, usize) {
        let map = self
            .relay_active_conns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let total: u64 = map.values().map(|&v| u64::from(v)).sum();
        (total, map.len())
    }
}

/// Axum 中间件：在全部业务路由前执行 IP 白/黑名单与单 IP API 速率守卫，拦截事件实时落入 BLAKE3 审计链。
pub async fn access_guard_middleware(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_owned();
    match state.access_guard.evaluate_ip(&client_ip) {
        IpAclDecision::Allow => {}
        IpAclDecision::BlockedByDenylist => {
            state.audit.record(
                "ip_blocked",
                AuditSeverity::High,
                &client_ip,
                "anonymous",
                &path,
                "deny",
                "命中 CIDR IP 黑名单拦截",
            );
            return ServerError::Forbidden("当前来源 IP 已被服务器访问策略拦截".to_owned())
                .into_response();
        }
        IpAclDecision::DeniedByAllowlist => {
            state.audit.record(
                "ip_not_allowlisted",
                AuditSeverity::Medium,
                &client_ip,
                "anonymous",
                &path,
                "deny",
                "来源 IP 未命中零信任白名单（Fail-Closed）",
            );
            return ServerError::Forbidden("当前来源 IP 未在服务器访问白名单内".to_owned())
                .into_response();
        }
    }

    // 仅对 API 与管理路由施加每分钟请求速率上限，不影响 `/relay` 长连接隧道与 `/web` 静态资源加载。
    if (path.starts_with("/api/") || path.starts_with("/admin"))
        && let Err(retry_after_secs) = state.access_guard.check_api_rate(&client_ip)
    {
        state.audit.record(
            "api_rate_limited",
            AuditSeverity::Medium,
            &client_ip,
            "anonymous",
            &path,
            "deny",
            &format!("超过单 IP 每分钟 API 速率上限，退避 {retry_after_secs}s"),
        );
        return ServerError::TooManyRequests { retry_after_secs }.into_response();
    }

    next.run(req).await
}

/// 辅助函数：直接向审计日志记录一次中继并发超限。
pub fn audit_relay_limit_exceeded(audit: &SecurityAuditLogger, client_ip: &str, max_limit: u32) {
    audit.record(
        "relay_conn_limit_exceeded",
        AuditSeverity::High,
        client_ip,
        "anonymous",
        "/relay",
        "deny",
        &format!("单 IP /relay 并发连接数达到上限 {max_limit}"),
    );
}
