//! 主控端 `200ms` 交互无帧看门狗与 `500ms` 遥测采样汇总循环子模块（拆离自 `viewer_pumps_telemetry.rs`）。
//!
//! @author kongweiguang

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nndesk_application::IdrReason;
use nndesk_domain::TelemetrySnapshot;
use nndesk_media::ViewerMediaRunner;
use nndesk_protocol::DatagramPacket;
use nndesk_transport::select_local_display_ip_for_remote;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use super::{INTERACTIVE_NO_FRAME_WATCHDOG_US, IdrRequestDispatcher};
use crate::{
    shared_peer::now_unix_us,
    viewer_clock_sync::{ClockSyncFilter, EncodeTimingTracker},
    viewer_session::LiveViewerSession,
};

/// 遥测与看门狗后台任务聚合参数。
pub(in crate::viewer_pumps) struct TelemetryTaskArgs {
    pub(in crate::viewer_pumps) session: Arc<LiveViewerSession>,
    pub(in crate::viewer_pumps) transport:
        Arc<dyn nndesk_application::ports::transport::PeerTransport>,
    pub(in crate::viewer_pumps) runner_arc: Arc<Mutex<Option<ViewerMediaRunner>>>,
    pub(in crate::viewer_pumps) active_negotiated:
        Arc<Mutex<nndesk_application::StreamNegotiation>>,
    pub(in crate::viewer_pumps) hw_decoder: Arc<AtomicBool>,
    pub(in crate::viewer_pumps) rx_bytes_counter: Arc<AtomicU64>,
    pub(in crate::viewer_pumps) clock_sync: Arc<ClockSyncFilter>,
    pub(in crate::viewer_pumps) encode_timing: Arc<EncodeTimingTracker>,
    pub(in crate::viewer_pumps) last_decoded_activity_us: Arc<AtomicU64>,
    pub(in crate::viewer_pumps) idr_dispatcher: IdrRequestDispatcher,
    pub(in crate::viewer_pumps) generation: nndesk_domain::SessionGeneration,
    pub(in crate::viewer_pumps) cancel: CancellationToken,
    /// 首帧已实际解码落槽时置位取消信号，立即结束周期补发 IDR 任务（不影响主会话取消）。
    pub(in crate::viewer_pumps) first_frame_stop: CancellationToken,
}

/// 解析用于 HUD 与端到端延迟估算的权威网络 RTT（毫秒）：
/// - QUIC 传输层内核 SRTT（`peer_rtt_ms > 0`）直接反映当前活跃路径真实往返延迟，优先采用，
///   避免应用层 `TelemetryPing` 排队、丢包或旧中继路径历史残值把局域网 1~3ms 拉高到数十毫秒；
/// - 仅在传输层尚未采样到有效 SRTT（`peer_rtt_ms == 0`）时回退应用层 `ping_rtt_ms`。
pub const fn resolve_measured_rtt_ms(peer_rtt_ms: u32, ping_rtt_ms: u32) -> u32 {
    if peer_rtt_ms > 0 {
        peer_rtt_ms
    } else {
        ping_rtt_ms
    }
}

/// 遥测 `encode_ms` / `decode_ms` 指数加权移动平均（EWMA）平滑系数：
/// 避免偶发单帧 IDR 尖峰在随后静屏期将 HUD `frm.` 长时间钉红，同时保持对真实负载上升的快速响应。
pub const TELEMETRY_EWMA_ALPHA: f32 = 0.25;

/// 使用 EWMA（`alpha = 0.25`）平滑单帧编码/解码耗时（毫秒）：
/// - 仅在采样窗口内确实出现新帧（`has_new_frame == true`）或尚未初始化且样本有效（`> 0`）时吸纳新样本，
///   彻底杜绝静屏期反复用同一帧旧 IDR 尖峰迭代导致 EWMA 反向收敛到尖峰值的失真；
/// - 非有限或负样本自动忽略并维持当前平滑值。
pub fn update_telemetry_ewma_ms(
    smoothed: &mut Option<f32>,
    sample_ms: f32,
    has_new_frame: bool,
) -> f32 {
    if !sample_ms.is_finite() || sample_ms < 0.0 {
        return smoothed.unwrap_or(0.0);
    }
    match *smoothed {
        None => {
            if has_new_frame || sample_ms > 0.0 {
                *smoothed = Some(sample_ms);
                sample_ms
            } else {
                0.0
            }
        }
        Some(prev) => {
            if !has_new_frame {
                return prev;
            }
            let next = TELEMETRY_EWMA_ALPHA * sample_ms + (1.0 - TELEMETRY_EWMA_ALPHA) * prev;
            *smoothed = Some(next);
            next
        }
    }
}

/// 生成 `200ms` 交互无帧 `800ms` 看门狗检查与 `500ms` 遥测汇总协程。
/// 直接沿用传输层的脱敏诊断，避免从展示地址或历史遥测反推升级状态。
pub(in crate::viewer_pumps) fn spawn_telemetry_and_watchdog_task(
    args: TelemetryTaskArgs,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut watchdog_tick = tokio::time::interval(Duration::from_millis(200));
        let mut telemetry_tick = tokio::time::interval(Duration::from_millis(500));
        let mut last_tick = Instant::now();
        let mut last_decoded_frames = 0u64;
        let mut last_decode_errors = 0u64;
        let mut last_dec_err_idr_at: Option<Instant> = None;
        let mut last_handled_interaction_us = 0u64;
        let mut last_watchdog_idr_at: Option<Instant> = None;
        let mut last_path_kind: Option<nndesk_domain::TransportPathKind> = None;
        let mut smoothed_encode_ms: Option<f32> = None;
        let mut smoothed_decode_ms: Option<f32> = None;
        let mut ping_seq = 1u64;
        let mut last_uu_cfg = args.session.uu_engine_config();
        let mut uu_runtime = nndesk_uu_engine::UuSessionRuntime::new(last_uu_cfg.clone());

        loop {
            tokio::select! {
                _ = args.cancel.cancelled() => break,
                _ = watchdog_tick.tick() => {
                    let interaction_us = args.session.last_interaction_us();
                    let decoded_us = args.last_decoded_activity_us.load(Ordering::Acquire);
                    let now_us = now_unix_us();
                    if interaction_us > 0
                        && interaction_us > decoded_us
                        && interaction_us > last_handled_interaction_us
                        && now_us.saturating_sub(interaction_us) >= INTERACTIVE_NO_FRAME_WATCHDOG_US
                        && last_watchdog_idr_at
                            .is_none_or(|prev| prev.elapsed() >= Duration::from_millis(800))
                    {
                        last_handled_interaction_us = interaction_us;
                        last_watchdog_idr_at = Some(Instant::now());
                        args.idr_dispatcher.request(None, IdrReason::PacketLoss);
                    }
                }
                _ = telemetry_tick.tick() => {
                    let _ = args.transport
                        .send_datagram(&DatagramPacket::TelemetryPing {
                            seq: ping_seq,
                            client_ts_us: now_unix_us(),
                        })
                        .await;
                    ping_seq = ping_seq.saturating_add(1);

                    let dt = last_tick.elapsed().as_secs_f32().max(0.05);
                    last_tick = Instant::now();
                    let rx_bytes = args.rx_bytes_counter.swap(0, Ordering::Relaxed);
                    let bitrate_kbps = ((rx_bytes as f64 * 8.0) / (f64::from(dt) * 1000.0)) as u32;
                    let peer_stats = args.transport.stats();
                    if last_path_kind.is_some_and(|prev| prev != peer_stats.path_kind) {
                        args.clock_sync.clear_last_rtt();
                    }
                    last_path_kind = Some(peer_stats.path_kind);
                    let (decoded_total, decode_errors_total, decode_ms) = args.runner_arc
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .map_or((last_decoded_frames, last_decode_errors, 0.0), |runner| {
                            let st = runner.stats();
                            (st.decoded_frames, st.decode_errors, st.last_decode_time_us as f32 / 1000.0)
                        });
                    if decode_errors_total > last_decode_errors {
                        last_decode_errors = decode_errors_total;
                        if last_dec_err_idr_at
                            .is_none_or(|prev| prev.elapsed() >= Duration::from_secs(1))
                        {
                            last_dec_err_idr_at = Some(Instant::now());
                            args.idr_dispatcher.request(None, IdrReason::DecoderReset);
                        }
                    }
                    let delta_frames = decoded_total.saturating_sub(last_decoded_frames);
                    if delta_frames > 0 {
                        args.last_decoded_activity_us.store(now_unix_us(), Ordering::Release);
                    }
                    if decoded_total > 0 {
                        args.first_frame_stop.cancel();
                    }
                    last_decoded_frames = decoded_total;
                    let fps = delta_frames as f32 / dt;
                    let ping_rtt_ms = (args.clock_sync.last_rtt_us() / 1000) as u32;
                    let measured_rtt = resolve_measured_rtt_ms(peer_stats.rtt_ms, ping_rtt_ms);
                    let raw_encode_ms = args.encode_timing.effective_encode_us() as f32 / 1000.0;
                    let has_new_frame = delta_frames > 0;
                    let encode_ms =
                        update_telemetry_ewma_ms(&mut smoothed_encode_ms, raw_encode_ms, has_new_frame);
                    let decode_ms =
                        update_telemetry_ewma_ms(&mut smoothed_decode_ms, decode_ms, has_new_frame);
                    let e2e_est_ms = (measured_rtt as f32 * 0.5 + encode_ms + decode_ms)
                        .ceil()
                        .max(0.0) as u32;
                    let neg_now = args.active_negotiated.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    let actual_w = args.session.actual_width.load(Ordering::Relaxed);
                    let actual_h = args.session.actual_height.load(Ordering::Relaxed);
                    let (width, height) = if actual_w > 0 && actual_h > 0 {
                        (actual_w, actual_h)
                    } else {
                        (neg_now.width, neg_now.height)
                    };
                    let local_direct_addrs = args.session.orchestrator.local_direct_addrs();
                    let local_addr = select_local_display_ip_for_remote(
                        peer_stats.path_kind,
                        &local_direct_addrs,
                        peer_stats.remote_addr.as_deref(),
                    );
                    let remote_ext = args.session.orchestrator.remote_capabilities_ext();
                    let host_hw_encode = remote_ext.as_ref().map(|ext| ext.hw_encode);
                    let capture_backend = remote_ext.and_then(|ext| {
                        (!ext.capture_backend.trim().is_empty()).then_some(ext.capture_backend)
                    });
                    let jitter_ms = args
                        .session
                        .current_iroh_transport()
                        .map_or(0, |iroh| iroh.rtt_jitter_ms().round().max(0.0) as u32);
                    let rx_kbps = bitrate_kbps.max(peer_stats.rx_bitrate_kbps);
                    let live_uu_cfg = args.session.uu_engine_config();
                    if live_uu_cfg != last_uu_cfg {
                        uu_runtime.reconfigure(live_uu_cfg.clone());
                        last_uu_cfg = live_uu_cfg;
                    }
                    let downlink_sample = nndesk_uu_engine::traffic_monitor::TrafficWindowSample {
                        target_bitrate_kbps: neg_now.initial_bitrate_kbps,
                        actual_bitrate_kbps: rx_kbps,
                        rtt_min_ms: measured_rtt.saturating_sub(jitter_ms) as f32,
                        rtt_max_ms: measured_rtt.saturating_add(jitter_ms) as f32,
                        rtt_mean_ms: measured_rtt as f32,
                        loss_pct: peer_stats.packet_loss_pct,
                    };
                    let iroh_transport = args.session.current_iroh_transport();
                    let is_direct_lan =
                        peer_stats.path_kind == nndesk_domain::TransportPathKind::DirectLan;
                    let mut uu_tele = if let Some(iroh) = iroh_transport.as_ref() {
                        {
                            let mut dp = iroh.uu_dataplane().lock().unwrap_or_else(|p| p.into_inner());
                            dp.observe_link_latency(
                                measured_rtt,
                                jitter_ms,
                                peer_stats.packet_loss_pct,
                            );
                            if !is_direct_lan {
                                dp.observe_downlink_traffic(downlink_sample, 500);
                            }
                        }
                        let action = iroh.evaluate_uu_link_step(
                            neg_now.initial_bitrate_kbps,
                            rx_kbps,
                            u32::from(peer_stats.packet_loss_pct >= 5.0),
                        );
                        if !is_direct_lan
                            && matches!(
                                peer_stats.path_kind,
                                nndesk_domain::TransportPathKind::Relay
                                    | nndesk_domain::TransportPathKind::Connecting
                            )
                            && matches!(
                                action,
                                nndesk_transport::UuLinkAction::SwitchToCandidatePath { .. }
                                    | nndesk_transport::UuLinkAction::TriggerQosPortOrRelaySwap
                            )
                        {
                            let _ = nndesk_application::ports::transport::PeerTransport::trigger_p2p_upgrade(
                                iroh.as_ref(),
                            );
                        }
                        iroh.uu_dataplane_telemetry()
                    } else {
                        uu_runtime.observe_link_latency(
                            measured_rtt,
                            jitter_ms,
                            peer_stats.packet_loss_pct,
                        );
                        if !is_direct_lan {
                            uu_runtime.traffic_monitor.observe(false, downlink_sample, 500);
                        }
                        uu_runtime.update_fec_state(
                            peer_stats.path_kind,
                            peer_stats.packet_loss_pct,
                            false,
                            0,
                        );
                        uu_runtime.telemetry_snapshot()
                    };
                    uu_tele.fec_recovered_packets = uu_tele
                        .fec_recovered_packets
                        .max(iroh_transport.as_ref().map_or(0, |t| {
                            t.uu_dataplane_telemetry().fec_recovered_packets
                        }));
                    let snapshot = TelemetrySnapshot {
                        path_kind: peer_stats.path_kind,
                        p2p_upgrade_phase: peer_stats.p2p_upgrade_phase,
                        p2p_diagnostics: peer_stats.p2p_diagnostics,
                        rtt_ms: measured_rtt,
                        encode_ms,
                        decode_ms,
                        e2e_est_ms: e2e_est_ms.max(measured_rtt),
                        fps,
                        bitrate_kbps: rx_kbps,
                        tx_bitrate_kbps: peer_stats.tx_bitrate_kbps,
                        jitter_ms,
                        packet_loss_pct: peer_stats.packet_loss_pct,
                        width,
                        height,
                        codec: Some(neg_now.selected_codec),
                        hw_accelerated: args.hw_decoder.load(Ordering::Relaxed),
                        host_hw_encode,
                        capture_backend,
                        chroma: Some(neg_now.chroma),
                        remote_addr: peer_stats.remote_addr,
                        local_addr,
                        uu_engine: uu_tele,
                    };
                    if ping_seq.is_multiple_of(4) {
                        let sharp = args.session.sharpness_mode();
                        let proc_health = nndesk_infrastructure::sample_process_health();
                        let summary = format!(
                            "{:?} {:?}({:?}) {}x{} fps={:.1} rtt={}ms enc={:.1}ms dec={:.1}ms e2e={}ms rx={}kbps loss={:.1}% link={:?} sharp={:?} {}",
                            snapshot.path_kind,
                            snapshot.codec.unwrap_or(nndesk_domain::VideoCodecKind::H264),
                            snapshot.chroma.unwrap_or(nndesk_domain::ChromaSubsampling::Yuv420),
                            snapshot.width,
                            snapshot.height,
                            snapshot.fps,
                            snapshot.rtt_ms,
                            snapshot.encode_ms,
                            snapshot.decode_ms,
                            snapshot.e2e_est_ms,
                            snapshot.bitrate_kbps,
                            snapshot.packet_loss_pct,
                            snapshot.uu_engine.link_mode,
                            sharp,
                            proc_health.compact_telemetry_tag(),
                        );
                        nndesk_infrastructure::emit_dev_telemetry_snapshot(
                            &args.session.session_id().to_string(),
                            &summary,
                            serde_json::json!({
                                "path_kind": format!("{:?}", snapshot.path_kind),
                                "codec": format!("{:?}", snapshot.codec),
                                "chroma": format!("{:?}", snapshot.chroma),
                                "width": snapshot.width,
                                "height": snapshot.height,
                                "fps": snapshot.fps,
                                "rtt_ms": snapshot.rtt_ms,
                                "encode_ms": snapshot.encode_ms,
                                "decode_ms": snapshot.decode_ms,
                                "bitrate_kbps": snapshot.bitrate_kbps,
                                "packet_loss_pct": snapshot.packet_loss_pct,
                                "link_mode": format!("{:?}", snapshot.uu_engine.link_mode),
                                "sharpness": format!("{sharp:?}"),
                                "handles": proc_health.handle_count,
                                "handle_delta_60s": proc_health.handle_delta_60s,
                                "gdi_objects": proc_health.gdi_objects,
                                "user_objects": proc_health.user_objects,
                                "working_set_mb": (proc_health.working_set_mb * 10.0).round() / 10.0,
                            }),
                        );
                    }
                    if let Err(err) = args.session.orchestrator.record_telemetry(args.generation, snapshot) {
                        debug!("遥测写入因会话代次变化终止：{err}");
                        break;
                    }
                }
            }
        }
    })
}
