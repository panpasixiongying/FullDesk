//! NN 企业级增强引擎「一键深度链路体检」真实探测执行器。
//!
//! 执行流程（全部基于真实 OS Socket I/O，绝不伪造虚构数据）：
//! 1. **目标解析**：若用户已配置自建服务器（`server_url`），先通过 `/api/v1/relays` 获取真实中继与 QoS UDP 探测端口；
//!    若未配置或目标不可达，则明确标识为「本机 4 端口 UDP 环回基准自检」，在 `127.0.0.1` 启动临时回显端点，
//!    使用 4 个独立本地源端口 + 12 个标准包长桶完成真实系统协议栈基准实测；
//! 2. **`[N11]` 多包长黑洞与 PMTU 扫描**：逐桶发送 `128B..1420B` 探测报文（含金丝雀防误判），输出每桶通过状态与可用 PMTU；
//! 3. **`[N12]` ECMP 4 路并行源端口测优**：同时绑定 4 个独立本地源端口（`0.0.0.0:0` / `127.0.0.1:0`）并发探测，
//!    记录各端口真实 RTT 与丢包率，对比单端口基线与 ECMP 择优后差异；
//! 4. **综合体验分与推荐策略**：结合 `[N8+]` 置信界 FEC 残余丢包估算，产出完整 `DeepLinkCheckupReport`。
//!
//! @author kongweiguang

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use chrono::Local;
use nndesk_domain::{
    DeepLinkCheckupReport, LinkAlgorithmMode, LinkScorecard, TransportPathKind, UuEngineConfig,
    UuEnginePreset, compute_link_experience_score,
};
use nndesk_uu_engine::{
    drop_window::{DEFAULT_PROBE_SIZES, DropWindowCalibrator},
    ecmp_multipath::{DEFAULT_ECMP_SLOT_COUNT, EcmpMultipathSelector},
    fec::{estimate_residual_loss_pct, select_confidence_fec_policy},
    port_scanner::{decode_probe_packet, encode_probe_packet},
};
use tokio::net::UdpSocket;

use crate::uu_relay_probe::{RelayDiscoveryOutcome, discover_and_select_best_relay};

const PROBE_MAGIC_BASE: u32 = 0x4E4E_444C; // "NNDL"

/// 执行一次端到端深度链路体检，返回包含包长扫描条、ECMP 4 路健康条与策略推荐的完整报告。
pub async fn run_deep_link_checkup(
    server_url: &str,
    cfg: &UuEngineConfig,
    stealth_knock_token: Option<&str>,
) -> DeepLinkCheckupReport {
    let started = Instant::now();
    let checked_at_label = Local::now().format("%H:%M:%S").to_string();

    // 1. 尝试发现配置中的真实远端中继与 UDP QoS 探测端口
    let remote_target = resolve_remote_udp_probe_target(server_url, cfg, stealth_knock_token).await;

    let (target_label, is_live_remote_probe, probe_addr, local_echo_handle) =
        if let Some((label, addr)) = remote_target {
            (label, true, addr, None)
        } else {
            // 未配置远端或远端无开放 UDP 探测口：启动本机临时 UDP 回显服务器执行真实 4 端口 + 12 包长基准自检
            match spawn_local_udp_echo_server().await {
                Ok((addr, handle)) => (
                    if server_url.trim().is_empty() {
                        "本机 4 端口 UDP 环回基准自检（未配置自建服务器）".to_owned()
                    } else {
                        format!(
                            "本机 4 端口 UDP 环回基准自检（{} 未开放 UDP 探针口）",
                            server_url.trim()
                        )
                    },
                    false,
                    addr,
                    Some(handle),
                ),
                Err(_) => {
                    return fallback_unavailable_report(checked_at_label, started.elapsed());
                }
            }
        };

    // 2. [N11] 12 档包长扫描与真实 PMTU 探测（每桶发 2 枚，总计 24 包，快速收敛）
    let mut calibrator = DropWindowCalibrator::new(true, cfg.effective_mtu_bytes().max(1_420));
    let per_bucket_rounds: u16 = 2;
    let bucket_timeout = if is_live_remote_probe {
        Duration::from_millis(160)
    } else {
        Duration::from_millis(45)
    };
    if let Ok(sock) = bind_probe_socket_for(probe_addr).await {
        let mut seq = 1u16;
        for &size_bytes in &DEFAULT_PROBE_SIZES {
            for _ in 0..per_bucket_rounds {
                let rtt = send_sized_probe(&sock, probe_addr, seq, size_bytes, bucket_timeout).await;
                calibrator.record_probe(size_bytes, rtt);
                seq = seq.wrapping_add(1);
            }
        }
    }

    // 3. [N12] ECMP 4 路独立源端口并行探测（每个独立源口发 5 包测真实 RTT 与丢包率）
    let mut ecmp = EcmpMultipathSelector::new(true, DEFAULT_ECMP_SLOT_COUNT);
    let ecmp_timeout = if is_live_remote_probe {
        Duration::from_millis(180)
    } else {
        Duration::from_millis(45)
    };
    let mut slot_tasks = Vec::with_capacity(DEFAULT_ECMP_SLOT_COUNT);
    for slot_idx in 0..DEFAULT_ECMP_SLOT_COUNT {
        let target = probe_addr;
        slot_tasks.push(tokio::spawn(async move {
            probe_single_ecmp_slot(slot_idx, target, 5, ecmp_timeout).await
        }));
    }

    let mut all_rtts: Vec<u16> = Vec::new();
    let mut single_path_loss_pct: f32 = 0.0;
    let mut best_path_loss_pct: f32 = 100.0;
    for task in slot_tasks {
        if let Ok(Some((slot_idx, local_port, rtts, sent, acked))) = task.await {
            let loss_pct = if sent == 0 {
                0.0
            } else {
                ((sent.saturating_sub(acked)) as f32 / sent as f32) * 100.0
            };
            if slot_idx == 0 {
                single_path_loss_pct = loss_pct;
            }
            if loss_pct < best_path_loss_pct {
                best_path_loss_pct = loss_pct;
            }
            let avg_rtt = if rtts.is_empty() {
                if is_live_remote_probe { 180.0 } else { 1.0 }
            } else {
                rtts.iter().map(|&r| f32::from(r)).sum::<f32>() / rtts.len() as f32
            };
            all_rtts.extend(rtts);
            ecmp.record_slot_metrics(slot_idx, local_port, avg_rtt, loss_pct, sent, acked);
        }
    }
    if best_path_loss_pct > 100.0 {
        best_path_loss_pct = single_path_loss_pct;
    }

    if let Some(handle) = local_echo_handle {
        handle.abort();
    }

    // 4. 计算 RTT、抖动、[N8+] 置信界 FEC 残余丢包与综合体验评分
    let (avg_rtt_ms, jitter_ms) = compute_rtt_and_jitter(&all_rtts);
    let raw_loss_pct = best_path_loss_pct.max(single_path_loss_pct * 0.5);
    let path_kind = if is_live_remote_probe {
        TransportPathKind::Relay
    } else {
        TransportPathKind::DirectLan
    };
    let (fec_tier, fec_parity, _) = select_confidence_fec_policy(
        cfg.effective_adaptive_rs_fec() || is_live_remote_probe,
        path_kind,
        0,
        0,
        raw_loss_pct,
        8,
        0.001,
        false,
    );
    let residual_loss_pct = if cfg.is_uu_link_active() {
        estimate_residual_loss_pct(best_path_loss_pct, fec_tier, 8, fec_parity)
    } else {
        single_path_loss_pct
    };
    let (score, grade) = compute_link_experience_score(residual_loss_pct, avg_rtt_ms, jitter_ms);
    let drop_window = calibrator.snapshot();
    let (_, avoided_bad_paths) = ecmp.role_counts();
    let ecmp_paths = ecmp.snapshot();

    // 5. 生成清晰人话结论与一键推荐策略
    let (recommended_mode, recommended_preset, recommendation_summary) =
        build_recommendation(is_live_remote_probe, &drop_window, single_path_loss_pct, best_path_loss_pct);

    let mut highlights = Vec::new();
    if let Some((lo, hi)) = drop_window.detected_window {
        highlights.push(format!(
            "命中包长黑洞 [{lo}B–{hi}B]：已自动启用 [N11] 密文内 Pad-Up 绕行，有效 PMTU {}B",
            drop_window.effective_pmtu_bytes
        ));
    } else {
        highlights.push(format!(
            "[N11] 全 12 档包长（128B–1420B）扫描畅通 · 收敛 PMTU {}B",
            drop_window.effective_pmtu_bytes
        ));
    }
    highlights.push(format!(
        "[N12] ECMP {} 路源端口并行探测完成：单口丢包 {:.1}% → 择优后 {:.1}%（避开 {} 条劣化路径）",
        ecmp_paths.len(),
        single_path_loss_pct,
        best_path_loss_pct,
        avoided_bad_paths
    ));
    highlights.push(format!(
        "[N8+] 置信界 RS-FEC 评估：残余丢包 {:.2}% · 延迟 {}ms · 抖动 {}ms · 评级 {}",
        residual_loss_pct,
        avg_rtt_ms,
        jitter_ms,
        grade.label()
    ));

    DeepLinkCheckupReport {
        target_label,
        checked_at_label,
        elapsed_ms: started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
        is_live_remote_probe,
        scorecard: LinkScorecard {
            score,
            grade,
            raw_loss_pct_x10: (single_path_loss_pct * 10.0).round().clamp(0.0, 1000.0) as u16,
            residual_loss_pct_x10: (residual_loss_pct * 10.0).round().clamp(0.0, 1000.0) as u16,
            recovered_packets: 0,
            avoided_bad_paths,
            shaping_dodges: 0,
            rtt_ms: avg_rtt_ms,
            jitter_ms,
            drop_window,
            ecmp_paths,
        },
        single_path_loss_pct_x10: (single_path_loss_pct * 10.0).round().clamp(0.0, 1000.0) as u16,
        ecmp_best_loss_pct_x10: (best_path_loss_pct * 10.0).round().clamp(0.0, 1000.0) as u16,
        recommended_mode,
        recommended_preset,
        recommendation_summary,
        highlights,
    }
}

async fn resolve_remote_udp_probe_target(
    server_url: &str,
    cfg: &UuEngineConfig,
    stealth_knock_token: Option<&str>,
) -> Option<(String, SocketAddr)> {
    let trimmed = server_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut probe_cfg = cfg.clone();
    probe_cfg.enabled = true;
    probe_cfg.link_mode = LinkAlgorithmMode::UuEnhanced;
    probe_cfg.multi_relay_score_router = true;
    probe_cfg.qos_port_scanner = true;

    let outcome = tokio::time::timeout(
        Duration::from_millis(1_800),
        discover_and_select_best_relay(trimmed, &probe_cfg, 128, stealth_knock_token),
    )
    .await
    .ok()?;

    if let RelayDiscoveryOutcome::Selected {
        url,
        best_qos_port: Some(port),
        ..
    } = outcome
    {
        let host = extract_host_from_url(&url)?;
        let resolved = tokio::net::lookup_host((host.as_str(), port))
            .await
            .ok()?
            .next()?;
        return Some((format!("公网中继实测 {host}:{port}"), resolved));
    }
    None
}

fn extract_host_from_url(url: &str) -> Option<String> {
    let without_scheme = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split('/')
        .next()?;
    let host = if without_scheme.starts_with('[') {
        without_scheme.split(']').next()?.trim_start_matches('[')
    } else {
        without_scheme.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_owned())
}

async fn spawn_local_udp_echo_server() -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let addr = sock.local_addr()?;
    let handle = tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        while let Ok((len, peer)) = sock.recv_from(&mut buf).await {
            if len >= 20 {
                let _ = sock.send_to(&buf[..len], peer).await;
            }
        }
    });
    Ok((addr, handle))
}

async fn bind_probe_socket_for(target: SocketAddr) -> std::io::Result<UdpSocket> {
    let bind_addr = if target.is_ipv6() {
        "[::]:0"
    } else if target.ip().is_loopback() {
        "127.0.0.1:0"
    } else {
        "0.0.0.0:0"
    };
    UdpSocket::bind(bind_addr).await
}

async fn send_sized_probe(
    sock: &UdpSocket,
    target: SocketAddr,
    seq: u16,
    size_bytes: u16,
    timeout: Duration,
) -> Option<u16> {
    let header = encode_probe_packet(PROBE_MAGIC_BASE, seq, PROBE_MAGIC_BASE);
    let total_len = usize::from(size_bytes).max(header.len());
    let mut pkt = vec![0x5Au8; total_len];
    pkt[..header.len()].copy_from_slice(&header);

    let sent_at = Instant::now();
    if sock.send_to(&pkt, target).await.is_err() {
        return None;
    }
    let mut recv_buf = vec![0u8; total_len + 64];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return None;
        }
        match tokio::time::timeout(remain, sock.recv_from(&mut recv_buf)).await {
            Ok(Ok((n, _))) if n >= header.len() => {
                if let Some((sent_ms, r_seq, channel_id)) = decode_probe_packet(&recv_buf[..header.len()])
                    && sent_ms == PROBE_MAGIC_BASE
                    && channel_id == PROBE_MAGIC_BASE
                    && r_seq == seq
                {
                    let rtt = sent_at.elapsed().as_millis().clamp(1, u128::from(u16::MAX)) as u16;
                    return Some(rtt);
                }
            }
            _ => return None,
        }
    }
}

async fn probe_single_ecmp_slot(
    slot_idx: usize,
    target: SocketAddr,
    rounds: u64,
    timeout: Duration,
) -> Option<(usize, u16, Vec<u16>, u64, u64)> {
    let sock = bind_probe_socket_for(target).await.ok()?;
    let local_port = sock.local_addr().ok()?.port();
    let mut rtts = Vec::with_capacity(rounds as usize);
    let mut acked = 0u64;
    for r in 0..rounds {
        let seq = (((slot_idx as u16) + 1) << 8) | ((r as u16) + 1);
        if let Some(rtt) = send_sized_probe(&sock, target, seq, 256, timeout).await {
            rtts.push(rtt);
            acked += 1;
        }
    }
    Some((slot_idx, local_port, rtts, rounds, acked))
}

fn compute_rtt_and_jitter(rtts: &[u16]) -> (u32, u32) {
    if rtts.is_empty() {
        return (0, 0);
    }
    let sum: u32 = rtts.iter().map(|&v| u32::from(v)).sum();
    let avg = sum / (rtts.len() as u32);
    let mut diff_sum = 0u32;
    for w in rtts.windows(2) {
        diff_sum = diff_sum.saturating_add(u32::from(w[0].abs_diff(w[1])));
    }
    let jitter = if rtts.len() >= 2 {
        diff_sum / ((rtts.len() - 1) as u32)
    } else {
        0
    };
    (avg, jitter)
}

fn build_recommendation(
    is_live_remote_probe: bool,
    drop_window: &nndesk_domain::DropWindowState,
    single_loss: f32,
    best_loss: f32,
) -> (LinkAlgorithmMode, UuEnginePreset, String) {
    if is_live_remote_probe && best_loss >= 35.0 {
        return (
            LinkAlgorithmMode::FakeTcpStealth,
            UuEnginePreset::WeakNetQos,
            "公网 UDP 丢包极高（疑似阻断或强限速），建议一键切换「Fake-TCP 穿透（TLS 1.3）」绕过封锁"
                .to_owned(),
        );
    }
    if drop_window.detected_window.is_some() || single_loss >= 2.0 {
        return (
            LinkAlgorithmMode::UuEnhanced,
            UuEnginePreset::WeakNetQos,
            "检测到弱网丢包或包长黑洞，建议一键套用「NN 企业级增强 · 弱网抗限速」（含黑洞绕行 + ECMP + 置信界 FEC）"
                .to_owned(),
        );
    }
    (
        LinkAlgorithmMode::UuEnhanced,
        UuEnginePreset::Balanced,
        "当前链路基础健康，建议保持「NN 企业级增强 · 均衡增强（推荐）」，零副作用常驻护航"
            .to_owned(),
    )
}

fn fallback_unavailable_report(checked_at_label: String, elapsed: Duration) -> DeepLinkCheckupReport {
    DeepLinkCheckupReport {
        target_label: "本机 UDP 套接字暂不可用".to_owned(),
        checked_at_label,
        elapsed_ms: elapsed.as_millis().min(u128::from(u32::MAX)) as u32,
        is_live_remote_probe: false,
        scorecard: LinkScorecard::default(),
        single_path_loss_pct_x10: 0,
        ecmp_best_loss_pct_x10: 0,
        recommended_mode: LinkAlgorithmMode::UuEnhanced,
        recommended_preset: UuEnginePreset::Balanced,
        recommendation_summary: "未能绑定本地探测端口，请检查系统防火墙后重试".to_owned(),
        highlights: vec!["UDP 探针绑定失败".to_owned()],
    }
}
