//! UU `[U3]` 真实 UDP 12 字节多端口 QoS 探测 + `[U7]` 多中继 `/api/v1/relays` 1000 分评分择优器。
//!
//! - 仅当 `config.effective_link_mode() == LinkAlgorithmMode::UuEnhanced` 时执行真实多中继与多端口探测；
//! - `LinkAlgorithmMode::Classic` 时直接返回 `RelayDiscoveryOutcome::ClassicPassthrough`，绝不改变原生中继逻辑。

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use nndesk_domain::{LinkAlgorithmMode, UuEngineConfig};
use nndesk_uu_engine::{
    port_scanner::{PROBE_PACKET_LEN, UdpPortScanner},
    relay_scorer::{MultiRelayScoreRouter, RelayCandidate, RelaySelection},
};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;

/// 与 `nndesk-server` `GET /api/v1/relays` 严格对齐的节点描述结构。
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DiscoveredRelayNode {
    pub id: String,
    pub url: String,
    #[serde(default = "default_load_pct")]
    pub load_pct: u8,
    #[serde(default = "default_mode_factor")]
    pub mode_factor: f32,
    #[serde(default)]
    pub qos_probe_ports: Vec<u16>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct RelayDiscoveryPayload {
    #[serde(default)]
    nodes: Vec<DiscoveredRelayNode>,
}

fn default_load_pct() -> u8 {
    20
}

fn default_mode_factor() -> f32 {
    0.9
}

/// 单个目标主机的一组 UDP QoS 探测端口实测结果。
#[derive(Clone, Debug, PartialEq)]
pub struct QosUdpProbeResult {
    pub best_port: Option<u16>,
    pub best_rtt_ms: Option<f32>,
    pub swapped_once: bool,
    pub samples_received: u32,
}

/// 多中继评分探测最终决策结果。
#[derive(Clone, Debug, PartialEq)]
pub enum RelayDiscoveryOutcome {
    /// 用户选择了经典原生模式：不介入原版中继策略。
    ClassicPassthrough,
    /// 未获取到候选节点或全部探测超时。
    Unavailable,
    /// 已通过 1000 分评分路由与 L1 端口探测选定最优中继。
    Selected {
        id: String,
        url: String,
        score: u16,
        total_rtt_ms: u32,
        best_qos_port: Option<u16>,
        port_swapped_once: bool,
    },
}

/// 对指定主机的一组 `qos_probe_ports` 实发 `[U3]` 12 字节无状态 UDP 探测包（`buf[4] == 0x03`），
/// 收集真实回显 RTT，使用 `UdpPortScanner` 计算最优端口并遵循“每连接一次性热替换”约束。
pub async fn probe_qos_udp_ports(
    host_ip: std::net::IpAddr,
    ports: &[u16],
    rounds: usize,
    per_round_timeout: Duration,
) -> QosUdpProbeResult {
    if ports.is_empty() {
        return QosUdpProbeResult {
            best_port: None,
            best_rtt_ms: None,
            swapped_once: false,
            samples_received: 0,
        };
    }
    let bind_addr: SocketAddr = if host_ip.is_ipv6() {
        SocketAddr::from(([0u16; 8], 0))
    } else {
        SocketAddr::from(([0, 0, 0, 0], 0))
    };
    let Ok(socket) = UdpSocket::bind(bind_addr).await else {
        return QosUdpProbeResult {
            best_port: Some(ports[0]),
            best_rtt_ms: None,
            swapped_once: false,
            samples_received: 0,
        };
    };

    let mut scanner = UdpPortScanner::new(true, ports[0], ports);
    let started = Instant::now();
    let mut recv_buf = [0u8; 64];
    let mut total_replies = 0u32;

    for _ in 0..rounds.max(1) {
        let now_ms = started.elapsed().as_millis() as u32;
        for &port in ports {
            let pkt = scanner.build_probe_for_port(port, now_ms);
            let target = SocketAddr::new(host_ip, port);
            let _ = socket.send_to(&pkt, target).await;
        }

        let deadline = tokio::time::Instant::now() + per_round_timeout;
        let mut received_this_round = 0usize;
        while received_this_round < ports.len() {
            let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remain.is_zero() {
                break;
            }
            match tokio::time::timeout(remain, socket.recv_from(&mut recv_buf)).await {
                Ok(Ok((len, src))) if len == PROBE_PACKET_LEN => {
                    let rx_ms = started.elapsed().as_millis() as u32;
                    if scanner
                        .on_probe_reply(src.port(), &recv_buf[..len], rx_ms)
                        .is_some()
                    {
                        received_this_round += 1;
                        total_replies = total_replies.saturating_add(1);
                    }
                }
                Ok(Ok(_)) => continue,
                _ => break,
            }
        }
    }

    let swapped_port = scanner.try_commit_once_swap(1, 3.0);
    let slots = scanner.slot_snapshot();
    let best_slot = slots
        .iter()
        .filter_map(|s| s.rtt_mean_ms().map(|rtt| (s.port, rtt)))
        .min_by(|a, b| a.1.total_cmp(&b.1));

    let best_port = swapped_port
        .or_else(|| best_slot.map(|(p, _)| p))
        .or(Some(ports[0]));
    let best_rtt_ms = best_slot.map(|(_, rtt)| rtt);

    QosUdpProbeResult {
        best_port,
        best_rtt_ms,
        swapped_once: swapped_port.is_some(),
        samples_received: total_replies,
    }
}

/// 从 `nndesk-server` 拉取 `/api/v1/relays` 并结合 `[U3]` 真实 UDP 探测 + `[U7]` 1000 分总路径评分选出最优中继。
pub async fn discover_and_select_best_relay(
    server_base_url: &str,
    config: &UuEngineConfig,
    roll_0_to_255: u8,
    stealth_knock_token: Option<&str>,
) -> RelayDiscoveryOutcome {
    if config.effective_link_mode() == LinkAlgorithmMode::Classic
        || !config.effective_multi_relay_score_router()
    {
        return RelayDiscoveryOutcome::ClassicPassthrough;
    }

    let endpoint = format!("{}/api/v1/relays", server_base_url.trim_end_matches('/'));
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .no_proxy()
        .build()
    else {
        return RelayDiscoveryOutcome::Unavailable;
    };
    let mut request = client.get(&endpoint);
    if let Some(token) = stealth_knock_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        request = request.header("X-NNDesk-Knock", token);
    }
    let Ok(resp) = request.send().await else {
        return RelayDiscoveryOutcome::Unavailable;
    };
    let Ok(body) = resp.text().await else {
        return RelayDiscoveryOutcome::Unavailable;
    };
    let Ok(payload) = serde_json::from_str::<RelayDiscoveryPayload>(&body) else {
        return RelayDiscoveryOutcome::Unavailable;
    };
    if payload.nodes.is_empty() {
        return RelayDiscoveryOutcome::Unavailable;
    }

    let mut candidates = Vec::with_capacity(payload.nodes.len());
    let mut node_port_meta: Vec<(String, Option<u16>, bool)> = Vec::new();

    for node in &payload.nodes {
        let mut measured_rtt_ms: Option<u32> = None;
        let mut best_port = None;
        let mut swapped_once = false;

        // 优先尝试对节点声明的 `qos_probe_ports` 发起真实 12B UDP QoS 探测。
        if config.effective_qos_port_scanner()
            && !node.qos_probe_ports.is_empty()
            && let Some(host_ip) = resolve_host_ip(&node.url).await
        {
            let probe = probe_qos_udp_ports(
                host_ip,
                &node.qos_probe_ports,
                2,
                Duration::from_millis(250),
            )
            .await;
            best_port = probe.best_port;
            swapped_once = probe.swapped_once;
            if let Some(rtt) = probe.best_rtt_ms {
                measured_rtt_ms = Some(rtt.round().max(1.0) as u32);
            }
        }

        // 若未启用或未通 UDP 探测口，回退使用轻量 HTTP HEAD 实测首跳 RTT。
        if measured_rtt_ms.is_none() {
            let t0 = Instant::now();
            if client.head(&node.url).send().await.is_ok() {
                measured_rtt_ms = Some(t0.elapsed().as_millis().max(1) as u32);
            }
        }

        node_port_meta.push((node.id.clone(), best_port, swapped_once));
        candidates.push(RelayCandidate {
            id: node.id.clone(),
            url: node.url.clone(),
            client_to_relay_ms: measured_rtt_ms,
            relay_to_host_ms: 0,
            load_pct: node.load_pct,
            mode_factor: node.mode_factor,
            loss_pct: 0,
        });
    }

    let router = MultiRelayScoreRouter::new(true, config.score_hysteresis_margin);
    match router.select(&candidates, roll_0_to_255) {
        RelaySelection::Selected(best) => {
            let (best_qos_port, port_swapped_once) = node_port_meta
                .into_iter()
                .find(|(id, _, _)| id == &best.id)
                .map(|(_, p, s)| (p, s))
                .unwrap_or((None, false));
            RelayDiscoveryOutcome::Selected {
                id: best.id,
                url: best.url,
                score: best.score.clamp(0, 1000) as u16,
                total_rtt_ms: best.total_rtt_ms,
                best_qos_port,
                port_swapped_once,
            }
        }
        RelaySelection::Pending | RelaySelection::Unavailable => RelayDiscoveryOutcome::Unavailable,
    }
}

async fn resolve_host_ip(url_str: &str) -> Option<std::net::IpAddr> {
    let parsed = reqwest::Url::parse(url_str).ok()?;
    let host = parsed.host_str()?;
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Some(ip);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    tokio::net::lookup_host((host, port))
        .await
        .ok()?
        .next()
        .map(|addr| addr.ip())
}
