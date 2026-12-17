//! 轻量内网子网代理路由表（借鉴 EasyTier 子网路由思路，纯领域层零 I/O）。
//!
//! 允许将远端私有网段（如 `10.10.0.0/24` 或 `192.168.50.0/24`）绑定至指定受控设备，
//! 通过最长前缀匹配（LPM）决定内网目标 IP 应经哪台受控主机的 Plane 3 批量隧道转发，无需额外 VPN。

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{device::DeviceId, error::DomainError};

/// 规范化 IPv4 CIDR 网段（保存网络地址与前缀长度 `0..=32`）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Ipv4Cidr {
    pub network: Ipv4Addr,
    pub prefix_len: u8,
}

impl Ipv4Cidr {
    /// 解析形如 `10.10.0.0/24` 的 IPv4 CIDR，自动清零主机位。
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        let Some((ip_str, mask_str)) = raw.trim().split_once('/') else {
            return Err(DomainError::invalid_argument(
                "cidr",
                format!("无效的 IPv4 CIDR（缺少 `/prefix`）：{raw}"),
            ));
        };
        let ip: Ipv4Addr = ip_str.parse().map_err(|_| {
            DomainError::invalid_argument("cidr", format!("无效的 IPv4 地址：{ip_str}"))
        })?;
        let prefix_len: u8 = mask_str.parse().map_err(|_| {
            DomainError::invalid_argument("cidr", format!("无效的掩码前缀：{mask_str}"))
        })?;
        if prefix_len > 32 {
            return Err(DomainError::invalid_argument(
                "cidr",
                format!("IPv4 前缀长度不能超过 32：{prefix_len}"),
            ));
        }
        let mask = prefix_mask(prefix_len);
        let network = Ipv4Addr::from(u32::from(ip) & mask);
        Ok(Self {
            network,
            prefix_len,
        })
    }

    /// 判断给定 IPv4 地址是否落在本 CIDR 网段内。
    pub fn contains(self, ip: Ipv4Addr) -> bool {
        let mask = prefix_mask(self.prefix_len);
        (u32::from(ip) & mask) == u32::from(self.network)
    }

    pub fn display_string(self) -> String {
        format!("{}/{}", self.network, self.prefix_len)
    }
}

fn prefix_mask(prefix_len: u8) -> u32 {
    if prefix_len == 0 {
        0
    } else {
        !0u32 << (32 - prefix_len)
    }
}

/// 单条内网子网代理路由规则。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubnetProxyRoute {
    pub id: Uuid,
    pub cidr: Ipv4Cidr,
    pub target_device_id: DeviceId,
    pub label: String,
    pub enabled: bool,
}

impl SubnetProxyRoute {
    pub fn new(cidr: Ipv4Cidr, target_device_id: DeviceId, label: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            cidr,
            target_device_id,
            label: label.into(),
            enabled: true,
        }
    }
}

/// 基于最长前缀匹配（LPM）的子网代理路由器。
#[derive(Clone, Debug, Default)]
pub struct SubnetProxyRouter {
    routes: Vec<SubnetProxyRoute>,
}

impl SubnetProxyRouter {
    pub fn new(routes: Vec<SubnetProxyRoute>) -> Self {
        Self { routes }
    }

    pub fn upsert(&mut self, route: SubnetProxyRoute) {
        if let Some(slot) = self.routes.iter_mut().find(|r| r.id == route.id) {
            *slot = route;
        } else {
            self.routes.push(route);
        }
    }

    pub fn remove(&mut self, id: Uuid) -> bool {
        let before = self.routes.len();
        self.routes.retain(|r| r.id != id);
        self.routes.len() < before
    }

    pub fn routes(&self) -> &[SubnetProxyRoute] {
        &self.routes
    }

    /// 按最长前缀匹配查找命中的已启用子网代理路由（前缀越长优先级越高）。
    pub fn resolve(&self, dest_ip: Ipv4Addr) -> Option<&SubnetProxyRoute> {
        self.routes
            .iter()
            .filter(|r| r.enabled && r.cidr.contains(dest_ip))
            .max_by_key(|r| r.cidr.prefix_len)
    }
}
