//! 传输路径地址分类与本机展示 IP 选择：局域网/公网判定（含 TUN Fake-IP 剔除）、
//! IPv4-mapped 解包与按对端地址同子网最长前缀匹配选择承载会话的本机网卡 IP。
//!
//! @author kongweiguang

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use nndesk_domain::TransportPathKind;

use crate::net_env::{
    is_tun_fake_ipv4, is_tun_virtual_ip, is_tun_virtual_ipv6, is_unusable_direct_ip,
};

const LOCAL_V6_PREFIX_CACHE_TTL: Duration = Duration::from_secs(15);

/// 纯函数：在静态私网段判定基础上，结合本机非 TUN 物理网卡的 IPv6 `/64` 前缀集合，
/// 将同路由器双栈局域网内的全局单播 IPv6 邻居（如中国联通/电信/移动分配的同 `/64` 住宅/办公网段 `2408:xxxx:xxxx:xxxx::/64`）
/// 准确判定为 `TransportPathKind::DirectLan`；跨不同 `/64` 前缀的公网 IPv6 仍严格判定为 `DirectWan`。
pub fn classify_peer_ip_with_local_v6_prefixes(
    ip: IpAddr,
    local_v6_prefixes: &[[u16; 4]],
) -> TransportPathKind {
    let base = classify_ip_path_kind(ip);
    if base == TransportPathKind::DirectWan
        && let IpAddr::V6(v6) = ip
        && !is_tun_virtual_ip(ip)
    {
        let segs = v6.segments();
        let prefix = [segs[0], segs[1], segs[2], segs[3]];
        if local_v6_prefixes.contains(&prefix) {
            return TransportPathKind::DirectLan;
        }
    }
    base
}

/// 判定活跃远端对端 IP 的真实传输路径归属（自动识别同 `/64` 双栈局域网 IPv6 邻居，带 15s 内存缓存零热路径开销）。
pub fn classify_peer_ip_path_kind(ip: IpAddr) -> TransportPathKind {
    let base = classify_ip_path_kind(ip);
    if base != TransportPathKind::DirectWan || !ip.is_ipv6() || is_tun_virtual_ip(ip) {
        return base;
    }
    let prefixes = cached_local_ipv6_lan_prefixes();
    classify_peer_ip_with_local_v6_prefixes(ip, &prefixes)
}

fn cached_local_ipv6_lan_prefixes() -> Vec<[u16; 4]> {
    type CachedV6Prefixes = (Instant, Vec<[u16; 4]>);
    static CACHE: OnceLock<Mutex<Option<CachedV6Prefixes>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock()
        && let Some((ts, ref list)) = *guard
        && ts.elapsed() < LOCAL_V6_PREFIX_CACHE_TTL
    {
        return list.clone();
    }
    let fresh = collect_local_ipv6_lan_prefixes();
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

/// 判断网卡名称是否属于 VPN / 隧道 / 虚拟机虚拟网卡（严禁把 VPN 或虚拟交换机的全局 IPv6 `/64` 误当作本机物理局域网）。
pub fn is_virtual_or_vpn_interface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "vmware",
        "vmnet",
        "virtualbox",
        "vbox",
        "vethernet",
        "hyper-v",
        "wsl",
        "tailscale",
        "wireguard",
        "wg",
        "zerotier",
        "wintun",
        "utun",
        "tun",
        "tap",
        "vpn",
        "clash",
        "mihomo",
        "sing-box",
        "docker",
        "br-",
        "veth",
        "radmin",
        "hamachi",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// 纯函数：从给定的 `(网卡名, IP)` 列表提取物理非虚拟网卡的全局单播 IPv6 `/64` 前缀集合，
/// 显式排除环回、链路本地/ULA、已知 TUN 地址及 VPN/虚拟网卡。
pub fn collect_local_ipv6_lan_prefixes_from(ifaces: &[(&str, IpAddr)]) -> Vec<[u16; 4]> {
    let mut prefixes = Vec::new();
    for &(name, ip) in ifaces {
        if ip.is_loopback() || is_virtual_or_vpn_interface_name(name) {
            continue;
        }
        let IpAddr::V6(v6) = ip else {
            continue;
        };
        if classify_ip_path_kind(ip) != TransportPathKind::DirectWan || is_tun_virtual_ip(ip) {
            continue;
        }
        let segs = v6.segments();
        let prefix = [segs[0], segs[1], segs[2], segs[3]];
        if !prefixes.contains(&prefix) {
            prefixes.push(prefix);
        }
    }
    prefixes
}

#[cfg(not(target_os = "android"))]
fn collect_local_ipv6_lan_prefixes() -> Vec<[u16; 4]> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let pairs: Vec<(&str, IpAddr)> = ifaces
        .iter()
        .filter(|iface| !iface.is_loopback())
        .map(|iface| (iface.name.as_str(), iface.ip()))
        .collect();
    collect_local_ipv6_lan_prefixes_from(&pairs)
}

#[cfg(target_os = "android")]
fn collect_local_ipv6_lan_prefixes() -> Vec<[u16; 4]> {
    Vec::new()
}

/// 判断给定候选直连地址列表是否包含至少一个真实可用的局域网/环回直连地址（剔除 `198.18.0.0/15` 等无效 TUN 地址）：
/// 存在真实局域网直连地址时，拨号无需先阻塞等待海外/公网中继上线，可立即并发发起毫秒级直连。
pub fn has_lan_direct_addr(direct_addrs: &[String]) -> bool {
    direct_addrs.iter().any(|raw| {
        raw.trim()
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|sock| {
                !is_unusable_direct_ip(sock.ip())
                    && classify_ip_path_kind(sock.ip()) == TransportPathKind::DirectLan
            })
    })
}

/// 地址作用域分类：把 CGNAT 共享地址段从局域网中独立出来，避免被误判为可达 LAN 候选。
///
/// 硬边界：运营商级 NAT（`100.64.0.0/10`）虽然不可从公网直接路由，但不属于本地二层局域网，
/// 其可达性仍取决于映射与打洞；把它当 LAN 会误导 HUD、优先级与直连候选筛选。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IpAddressScope {
    Loopback,
    TunnelFake,
    LinkLocal,
    PrivateLan,
    CarrierGradeNat,
    GlobalUnicast,
}

/// 判定 IPv4 是否属于 RFC 6598 运营商级共享地址空间 `100.64.0.0/10`。
pub const fn is_cgnat_shared_ipv4(addr: Ipv4Addr) -> bool {
    let octets = addr.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 0b0100_0000
}

/// 按 RFC 语义细分单个 IP 的作用域，供候选筛选与局域网判定共同使用。
pub fn classify_ip_address_scope(ip: IpAddr) -> IpAddressScope {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                IpAddressScope::Loopback
            } else if is_tun_fake_ipv4(v4) {
                IpAddressScope::TunnelFake
            } else if v4.is_link_local() {
                IpAddressScope::LinkLocal
            } else if is_cgnat_shared_ipv4(v4) {
                IpAddressScope::CarrierGradeNat
            } else if v4.is_private() {
                IpAddressScope::PrivateLan
            } else if v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.octets()[0] == 0
                || v4.octets()[0] >= 240
            {
                IpAddressScope::TunnelFake
            } else {
                IpAddressScope::GlobalUnicast
            }
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return classify_ip_address_scope(IpAddr::V4(mapped));
            }
            let segments = v6.segments();
            if v6.is_loopback() {
                IpAddressScope::Loopback
            } else if is_tun_virtual_ipv6(v6) {
                IpAddressScope::TunnelFake
            } else if v6.is_unicast_link_local() {
                IpAddressScope::LinkLocal
            } else if (segments[0] & 0xfe00) == 0xfc00 {
                IpAddressScope::PrivateLan
            } else if v6.is_unspecified()
                || v6.is_multicast()
                || (segments[0] == 0x0100
                    && segments[1] == 0
                    && segments[2] == 0
                    && segments[3] == 0)
            {
                IpAddressScope::TunnelFake
            } else {
                IpAddressScope::GlobalUnicast
            }
        }
    }
}

/// 判断给定 IP 地址是否属于局域网/内网/虚拟隧道地址段（环回、RFC1918、链路本地、ULA、TUN Fake-IP）。
/// CGNAT 共享地址不属于 LAN，按其打洞属性归入广域直连路径类别并保留独立作用域分类。
pub fn classify_ip_path_kind(ip: IpAddr) -> TransportPathKind {
    match classify_ip_address_scope(ip) {
        IpAddressScope::Loopback
        | IpAddressScope::TunnelFake
        | IpAddressScope::LinkLocal
        | IpAddressScope::PrivateLan => TransportPathKind::DirectLan,
        IpAddressScope::CarrierGradeNat | IpAddressScope::GlobalUnicast => {
            TransportPathKind::DirectWan
        }
    }
}

/// 将 `IpAddr` 归一化为面向界面展示的清晰 IP 文本：自动解包双栈套接字产生的 `::ffff:x.x.x.x` 为标准 IPv4。
pub fn format_display_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
    }
}

/// 按当前活跃传输路径类型（`DirectLan` / `DirectWan` / `Relay`）从本机观测地址候选列表中选出最匹配的控制端 IP：
/// - `DirectLan`：优先非环回局域网 IPv4，其次局域网 IPv6，再次环回地址；
/// - `DirectWan` / `Relay`：优先 STUN/QAD 探测到的公网 IPv4，其次公网 IPv6，最后回退非环回局域网 IPv4；
/// - TUN Fake-IP（`198.18.0.0/15`）与 TUN IPv6（`fdfe:dcba:9876::/48`）虚拟地址一律剔除；
/// - `Connecting` 或候选为空：返回 `None`，绝不伪造地址。
pub fn select_local_display_ip(
    path_kind: TransportPathKind,
    direct_addrs: &[String],
) -> Option<String> {
    select_local_display_ip_for_remote(path_kind, direct_addrs, None)
}

/// 解析候选地址文本（`IP:Port` 或裸 IP）并解包 IPv4-mapped IPv6，过滤未指定、链路本地与 TUN 虚拟地址。
fn parse_candidate_ip(raw: &str) -> Option<IpAddr> {
    let trimmed = raw.trim();
    let ip = trimmed
        .parse::<std::net::SocketAddr>()
        .map(|sock| sock.ip())
        .or_else(|_| trimmed.parse::<IpAddr>())
        .ok()?;
    let normalized = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };
    if normalized.is_unspecified()
        || is_tun_virtual_ip(normalized)
        || is_unusable_direct_ip(normalized)
    {
        return None;
    }
    Some(normalized)
}

/// 计算两个同族 IP 的公共前缀比特数（不同族返回 0），用于同子网最长前缀匹配。
pub fn common_prefix_bits(a: IpAddr, b: IpAddr) -> u32 {
    match (a, b) {
        (IpAddr::V4(x), IpAddr::V4(y)) => (u32::from(x) ^ u32::from(y)).leading_zeros(),
        (IpAddr::V6(x), IpAddr::V6(y)) => (u128::from(x) ^ u128::from(y)).leading_zeros(),
        _ => 0,
    }
}

/// 返回与对端地址判定“属于同一私网大段/地址域”所需的最小公共前缀位数，防止跨私网段或公私网偶然共享高位比特误命中。
fn min_matching_prefix_bits(remote: IpAddr) -> u32 {
    match remote {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if v4.is_loopback() || o[0] == 10 {
                8
            } else if o[0] == 172 && (16..=31).contains(&o[1]) {
                12
            } else if o[0] == 192 && o[1] == 168 {
                16
            } else if is_cgnat_shared_ipv4(v4) {
                10
            } else {
                1
            }
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                128
            } else if (v6.segments()[0] & 0xfe00) == 0xfc00 {
                7
            } else {
                3
            }
        }
    }
}

/// 在 `select_local_display_ip` 基础上，若已知对端活跃路径 IP（`remote_addr`），
/// 优先选择与对端**同路径作用域、同地址族且同子网公共前缀最长**的本机地址（多网卡/多网段时精确命中承载会话的物理网卡）。
pub fn select_local_display_ip_for_remote(
    path_kind: TransportPathKind,
    direct_addrs: &[String],
    remote_addr: Option<&str>,
) -> Option<String> {
    if path_kind == TransportPathKind::Connecting {
        return None;
    }
    let remote_ip = match path_kind {
        TransportPathKind::DirectLan | TransportPathKind::DirectWan => {
            remote_addr.and_then(parse_candidate_ip)
        }
        _ => None,
    };
    if let Some(remote) = remote_ip {
        let remote_scope = classify_ip_path_kind(remote);
        let min_bits = min_matching_prefix_bits(remote);
        let mut best: Option<(u32, IpAddr)> = None;
        for raw in direct_addrs {
            let Some(ip) = parse_candidate_ip(raw) else {
                continue;
            };
            if ip.is_ipv4() != remote.is_ipv4()
                || classify_ip_path_kind(ip) != remote_scope
                || (ip.is_loopback() && !remote.is_loopback())
            {
                continue;
            }
            let bits = common_prefix_bits(ip, remote);
            if bits >= min_bits && best.is_none_or(|(best_bits, _)| bits > best_bits) {
                best = Some((bits, ip));
            }
        }
        if let Some((_, ip)) = best {
            return Some(format_display_ip(ip));
        }
    }

    let mut lan_v4: Option<IpAddr> = None;
    let mut lan_v6: Option<IpAddr> = None;
    let mut wan_v4: Option<IpAddr> = None;
    let mut wan_v6: Option<IpAddr> = None;
    let mut loopback: Option<IpAddr> = None;

    for raw in direct_addrs {
        let Some(normalized) = parse_candidate_ip(raw) else {
            continue;
        };
        if normalized.is_loopback() {
            loopback.get_or_insert(normalized);
            continue;
        }
        match (classify_ip_path_kind(normalized), normalized) {
            (TransportPathKind::DirectLan, IpAddr::V4(_)) => {
                lan_v4.get_or_insert(normalized);
            }
            (TransportPathKind::DirectLan, IpAddr::V6(_)) => {
                lan_v6.get_or_insert(normalized);
            }
            (TransportPathKind::DirectWan, IpAddr::V4(_)) => {
                wan_v4.get_or_insert(normalized);
            }
            (TransportPathKind::DirectWan, IpAddr::V6(_)) => {
                wan_v6.get_or_insert(normalized);
            }
            _ => {}
        }
    }

    let chosen = match path_kind {
        TransportPathKind::DirectLan => lan_v4.or(lan_v6).or(loopback).or(wan_v4).or(wan_v6),
        TransportPathKind::DirectWan | TransportPathKind::Relay => {
            wan_v4.or(wan_v6).or(lan_v4).or(lan_v6).or(loopback)
        }
        TransportPathKind::Connecting => None,
    };
    chosen.map(format_display_ip)
}
