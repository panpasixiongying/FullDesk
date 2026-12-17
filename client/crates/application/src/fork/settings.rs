//! Fork 持久化设置聚合块：新本地字段统一追加在 `ForkSettings` 内，
//! 通过 `AppSettings` 的 flatten 序列化保持既有 `uu_engine` / `stealth_knock_token` 字段兼容。
//!
//! @author kongweiguang

use nndesk_domain::UuEngineConfig;
use serde::{Deserialize, Serialize};

use crate::ports::transport::RelayPolicy;

/// 云端实时开发者日志收集端默认 HTTP 批量接入端口。
pub const DEFAULT_DEV_LOG_HTTP_PORT: u16 = 19889;

/// 开发者实时日志上报目标模式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevLogTargetMode {
    /// 局域网/自定义地址模式（支持 `ip:19888` UDP 或 `http://host:19889` HTTP 批量）。
    #[default]
    LanOrCustom,
    /// 云端服务器模式（自动跟随当前自建中继或账号服务器主机，走 HTTP `:19889` 批量可靠上报）。
    CloudServer,
}

/// Fork 专属可持久化设置聚合块。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForkSettings {
    /// UU 企业级网络与媒体增强引擎配置。
    pub uu_engine: UuEngineConfig,
    /// 自托管服务器隐身敲门令牌。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stealth_knock_token: Option<String>,
    /// 开发者实时日志转发开关（开启后将运行日志、用户操作轨迹与链路遥测非阻塞发送至日志收集端）。
    #[serde(default)]
    pub dev_log_enabled: bool,
    /// 开发者实时日志上报目标模式（局域网/自定义地址 或 自动跟随云端服务器）。
    #[serde(default)]
    pub dev_log_target_mode: DevLogTargetMode,
    /// 开发者实时日志收集端地址（如 `192.0.2.10:19888` 或 `http://log.example.com:19889`）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dev_log_sink_addr: String,
    /// 可选的日志收集端鉴权令牌（对应服务端 `NNDESK_LOG_TOKEN` / `--token`，留空免密）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dev_log_token: String,
}

/// 从任意服务器或中继 URL（如 `http://relay.example.com:3340` / `https://relay.example.com:21116`）
/// 推导同主机云端日志收集端 HTTP 地址（`http://<host>:19889`）。
pub fn derive_cloud_dev_log_sink_from_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim();
    let authority = authority
        .rsplit_once('@')
        .map(|(_, host_part)| host_part)
        .unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
    let host = if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let ipv6 = rest[..end].trim();
        if ipv6.is_empty() {
            return None;
        }
        format!("[{ipv6}]")
    } else {
        let bare = authority
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority)
            .trim();
        if bare.is_empty() {
            return None;
        }
        bare.to_owned()
    };
    Some(format!("http://{host}:{DEFAULT_DEV_LOG_HTTP_PORT}"))
}

/// 根据当前目标模式、中继策略与账号服务器地址计算实际生效的日志收集端目标地址。
pub fn resolve_effective_dev_log_sink(
    relay_policy: &RelayPolicy,
    fork: &ForkSettings,
    account_server_url: Option<&str>,
) -> String {
    match fork.dev_log_target_mode {
        DevLogTargetMode::LanOrCustom => fork.dev_log_sink_addr.trim().to_owned(),
        DevLogTargetMode::CloudServer => {
            if let RelayPolicy::Custom(urls) = relay_policy {
                for url in urls {
                    if let Some(derived) = derive_cloud_dev_log_sink_from_url(url) {
                        return derived;
                    }
                }
            }
            if let Some(derived) = account_server_url.and_then(derive_cloud_dev_log_sink_from_url) {
                return derived;
            }
            fork.dev_log_sink_addr.trim().to_owned()
        }
    }
}
