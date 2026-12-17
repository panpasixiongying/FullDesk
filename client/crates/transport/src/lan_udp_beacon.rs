//! 多网卡兼容的局域网 UDP 广播发现信标（与 mDNS 并行双引擎）：
//! - 解决 Windows 多网卡（如 VMware VMnet1/VMnet8 + WLAN 并存）、Windows `Dnscache` 占用 5353 端口
//!   或无线路由器丢弃 `224.0.0.251` 组播包导致纯 mDNS 无法发现同网段邻居的顽疾；
//! - 向全局广播 `255.255.255.255:41888` 以及本机每块物理/私网 IPv4 网卡的定向子网广播地址（如 `192.168.88.255:41888`）
//!   发送轻量 JSON 信标与主动探测包，并携带本机实时 Iroh 直连地址（IP:Port），实现 `<2s` 发现与零中继直连。
//!
//! @author kongweiguang

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::Utc;
use nndesk_application::ports::transport::DiscoveredLanPeer;
use nndesk_domain::{DeviceOs, EndpointIdentity};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{net::UdpSocket, sync::Notify};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::net_env::{is_tun_fake_ipv4, is_unusable_direct_ip};

/// NNDesk 局域网 UDP 广播发现默认端口（与 mDNS 5353 独立，避开系统 Dnscache 冲突）。
pub const NNDESK_LAN_UDP_BEACON_PORT: u16 = 41_888;

const BEACON_INTERVAL: Duration = Duration::from_millis(1_800);
const PROBE_INTERVAL: Duration = Duration::from_secs(4);
const MAX_UDP_PACKET_BYTES: usize = 2_048;

/// 对外广播所需的最小节点快照（兼容本机直连端点与 Windows 服务委派宿主端点）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanBeaconAdvertisement {
    pub endpoint_id: EndpointIdentity,
    pub device_name: String,
    pub os: DeviceOs,
    pub direct_addrs: Vec<String>,
}

/// 动态拉取当前应广播节点信息的回调（允许运行期改名、端口变化或服务委派热更新）。
pub type LanBeaconSource = Arc<dyn Fn() -> Option<LanBeaconAdvertisement> + Send + Sync>;

/// 收到远端局域网信标后的入库回调。
pub type LanPeerSink = Arc<dyn Fn(DiscoveredLanPeer, Instant) + Send + Sync>;

/// 局域网 UDP 广播报文格式（v1 JSON，向后容错忽略未知字段）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum LanUdpPacket {
    Probe {
        v: u8,
    },
    Beacon {
        v: u8,
        ep: String,
        name: String,
        os: String,
        #[serde(default)]
        addrs: Vec<String>,
    },
}

/// 编码 UDP 广播报文为紧凑 UTF-8 JSON 字节。
pub fn encode_lan_udp_packet(packet: &LanUdpPacket) -> Option<Vec<u8>> {
    let bytes = serde_json::to_vec(packet).ok()?;
    (bytes.len() <= MAX_UDP_PACKET_BYTES).then_some(bytes)
}

/// 解析收到的局域网 UDP 广播报文（仅接受 `v == 1`）。
pub fn decode_lan_udp_packet(bytes: &[u8]) -> Option<LanUdpPacket> {
    if bytes.is_empty() || bytes.len() > MAX_UDP_PACKET_BYTES {
        return None;
    }
    let pkt: LanUdpPacket = serde_json::from_slice(bytes).ok()?;
    let version = match &pkt {
        LanUdpPacket::Probe { v } | LanUdpPacket::Beacon { v, .. } => *v,
    };
    (version == 1).then_some(pkt)
}

/// 按 IPv4 地址与子网掩码计算定向子网广播地址（例如 `192.168.88.121 / 255.255.255.0` -> `192.168.88.255`）。
pub const fn compute_ipv4_subnet_broadcast(ip: Ipv4Addr, netmask: Ipv4Addr) -> Ipv4Addr {
    let ip_u32 = u32::from_be_bytes(ip.octets());
    let mask_u32 = u32::from_be_bytes(netmask.octets());
    Ipv4Addr::from_bits(ip_u32 | !mask_u32)
}

/// 将 `DeviceOs` 编解码为局域网 UDP 信标紧凑字符串。
pub const fn encode_beacon_os(os: DeviceOs) -> &'static str {
    match os {
        DeviceOs::Windows => "windows",
        DeviceOs::MacOs => "macos",
        DeviceOs::Linux => "linux",
        DeviceOs::Unknown => "unknown",
    }
}

pub fn decode_beacon_os(raw: &str) -> DeviceOs {
    match raw.trim().to_ascii_lowercase().as_str() {
        "windows" | "win" => DeviceOs::Windows,
        "macos" | "mac" | "darwin" => DeviceOs::MacOs,
        "linux" => DeviceOs::Linux,
        _ => DeviceOs::Unknown,
    }
}

/// 结合 UDP 报文的真实来源 IPv4 与信标携带的直连端口，归一化生成优先可达的局域网直连地址列表。
///
/// 设计原因：当发信主机装有 VMware/WSL/Docker 虚拟网卡时，信标 `addrs` 首位可能是虚拟网卡地址；
/// 用真实收到报文的局域网来源 IP 配对 Iroh 监听端口并置顶，可 100% 保证直连命中真实物理局域网网卡。
pub fn merge_beacon_addresses(src_addr: SocketAddr, announced: &[String]) -> Vec<String> {
    let mut parsed: Vec<SocketAddr> = announced
        .iter()
        .filter_map(|raw| raw.trim().parse::<SocketAddr>().ok())
        .collect();
    let mut ports: Vec<u16> = Vec::new();
    for sa in &parsed {
        if sa.port() != 0 && !ports.contains(&sa.port()) {
            ports.push(sa.port());
        }
    }
    let mut prioritized = Vec::new();
    if let IpAddr::V4(src_v4) = src_addr.ip()
        && !src_v4.is_loopback()
        && !is_unusable_direct_ip(IpAddr::V4(src_v4))
    {
        for port in ports {
            let candidate = SocketAddr::V4(SocketAddrV4::new(src_v4, port));
            if !prioritized.contains(&candidate) {
                prioritized.push(candidate);
            }
        }
    }
    for sa in crate::net_env::sanitize_direct_socket_addrs(parsed.drain(..)) {
        if !prioritized.contains(&sa) {
            prioritized.push(sa);
        }
    }
    prioritized.into_iter().map(|sa| sa.to_string()).collect()
}

/// 枚举本机所有有效非环回/非 TUN IPv4 网卡的 `(本地绑定 IPv4, 定向广播目标)` 对，
/// 确保 Windows 多网卡（如 VMware + WLAN）场景下每一张真实物理局域网网卡都能发出广播。
#[cfg(not(target_os = "android"))]
fn enumerate_ipv4_broadcast_routes(port: u16) -> Vec<(Ipv4Addr, SocketAddrV4)> {
    let mut routes = Vec::new();
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return routes;
    };
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = iface.addr else {
            continue;
        };
        let ip = v4.ip;
        if ip.is_loopback()
            || ip.is_link_local()
            || ip.is_unspecified()
            || is_tun_fake_ipv4(ip)
            || is_unusable_direct_ip(IpAddr::V4(ip))
        {
            continue;
        }
        let bcast = v4
            .broadcast
            .filter(|b| !b.is_unspecified())
            .unwrap_or_else(|| compute_ipv4_subnet_broadcast(ip, v4.netmask));
        let entry = (ip, SocketAddrV4::new(bcast, port));
        if !routes.contains(&entry) {
            routes.push(entry);
        }
    }
    routes
}

#[cfg(target_os = "android")]
fn enumerate_ipv4_broadcast_routes(_port: u16) -> Vec<(Ipv4Addr, SocketAddrV4)> {
    Vec::new()
}

/// 绑定带 `SO_REUSEADDR` + `SO_BROADCAST` 的异步 UDP 套接字；端口不可共享时安全回退临时端口。
fn bind_lan_udp_socket(port: u16) -> Option<UdpSocket> {
    let try_bind = |bind_port: u16| -> Option<UdpSocket> {
        let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
        let _ = sock.set_reuse_address(true);
        let _ = sock.set_broadcast(true);
        let _ = sock.set_nonblocking(true);
        let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, bind_port);
        sock.bind(&addr.into()).ok()?;
        let std_sock: std::net::UdpSocket = sock.into();
        UdpSocket::from_std(std_sock).ok()
    };
    try_bind(port).or_else(|| try_bind(0))
}

/// 向全局广播与全部有效 IPv4 网卡定向子网广播发送一帧局域网 UDP 发现报文。
async fn broadcast_udp_payload(main_sock: &UdpSocket, port: u16, payload: &[u8]) {
    let global_target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port));
    let _ = main_sock.send_to(payload, global_target).await;

    for (local_ip, target) in enumerate_ipv4_broadcast_routes(port) {
        let _ = main_sock.send_to(payload, SocketAddr::V4(target)).await;
        // Windows 多网卡下未绑定源 IP 的 `0.0.0.0` 套接字经常只走路由跃点最低的一张网卡（如 VMnet）；
        // 为每张真实 IPv4 网卡绑定源 IP 发一帧，确保 WLAN/以太网 100% 发出广播。
        if let Ok(sock) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) {
            let _ = sock.set_broadcast(true);
            let _ = sock.set_nonblocking(true);
            if sock.bind(&SocketAddrV4::new(local_ip, 0).into()).is_ok() {
                let std_sock: std::net::UdpSocket = sock.into();
                let _ = std_sock.send_to(payload, SocketAddr::V4(target));
            }
        }
    }
}

/// 启动局域网 UDP 广播收发后台协程（支持即时手动探测唤醒、收探即回信标与自动优雅退出）。
pub(crate) fn spawn_lan_udp_beacon_task(
    port: u16,
    local_id: EndpointIdentity,
    source: LanBeaconSource,
    sink: LanPeerSink,
    probe_notify: Arc<Notify>,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(sock) = bind_lan_udp_socket(port) else {
            debug!("绑定局域网 UDP 发现套接字失败，仅依赖 mDNS");
            return;
        };
        let probe_bytes = encode_lan_udp_packet(&LanUdpPacket::Probe { v: 1 }).unwrap_or_default();
        if !probe_bytes.is_empty() {
            broadcast_udp_payload(&sock, port, &probe_bytes).await;
        }
        send_beacon_if_active(&sock, port, &source).await;

        let mut beacon_tick = tokio::time::interval(BEACON_INTERVAL);
        let mut probe_tick = tokio::time::interval(PROBE_INTERVAL);
        beacon_tick.tick().await;
        probe_tick.tick().await;
        let mut buf = [0u8; MAX_UDP_PACKET_BYTES];

        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = probe_notify.notified() => {
                    if !probe_bytes.is_empty() {
                        broadcast_udp_payload(&sock, port, &probe_bytes).await;
                    }
                    send_beacon_if_active(&sock, port, &source).await;
                }
                _ = beacon_tick.tick() => {
                    send_beacon_if_active(&sock, port, &source).await;
                }
                _ = probe_tick.tick() => {
                    if !probe_bytes.is_empty() {
                        broadcast_udp_payload(&sock, port, &probe_bytes).await;
                    }
                }
                recv_res = sock.recv_from(&mut buf) => {
                    let Ok((len, src_addr)) = recv_res else {
                        continue;
                    };
                    let Some(pkt) = decode_lan_udp_packet(&buf[..len]) else {
                        continue;
                    };
                    match pkt {
                        LanUdpPacket::Probe { .. } => {
                            if let Some(adv) = source()
                                && let Some(reply) = encode_lan_udp_packet(&LanUdpPacket::Beacon {
                                    v: 1,
                                    ep: adv.endpoint_id.as_str().to_owned(),
                                    name: adv.device_name,
                                    os: encode_beacon_os(adv.os).to_owned(),
                                    addrs: adv.direct_addrs,
                                })
                            {
                                let _ = sock.send_to(&reply, src_addr).await;
                            }
                        }
                        LanUdpPacket::Beacon { ep, name, os, addrs, .. } => {
                            let Ok(peer_id) = EndpointIdentity::parse(ep) else {
                                continue;
                            };
                            if peer_id == local_id {
                                continue;
                            }
                            if let Some(adv) = source()
                                && adv.endpoint_id == peer_id
                            {
                                continue;
                            }
                            let clean_name = name.trim();
                            let device_name = if clean_name.is_empty() {
                                nndesk_application::default_device_display_name(decode_beacon_os(&os))
                                    .to_owned()
                            } else {
                                clean_name.chars().take(64).collect()
                            };
                            let merged_addrs = merge_beacon_addresses(src_addr, &addrs);
                            let peer = DiscoveredLanPeer {
                                endpoint_id: peer_id,
                                device_name,
                                os: decode_beacon_os(&os),
                                addresses: merged_addrs,
                                discovered_at: Utc::now(),
                            };
                            sink(peer, Instant::now());
                        }
                    }
                }
            }
        }
    })
}

async fn send_beacon_if_active(sock: &UdpSocket, port: u16, source: &LanBeaconSource) {
    let Some(adv) = source() else {
        return;
    };
    if let Some(bytes) = encode_lan_udp_packet(&LanUdpPacket::Beacon {
        v: 1,
        ep: adv.endpoint_id.as_str().to_owned(),
        name: adv.device_name,
        os: encode_beacon_os(adv.os).to_owned(),
        addrs: adv.direct_addrs,
    }) {
        broadcast_udp_payload(sock, port, &bytes).await;
    }
}
