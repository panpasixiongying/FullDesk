//! 无头被控端单会话 Plane 1（及 WebRTC `nndesk-media`）Datagram 接收与 UIPI 边沿同步子模块。
//!
//! 拆离自 `session_pumps_subordinate.rs` 以消除过长参数列表并保持单文件 `<= 500` 行。
//!
//! @author kongweiguang

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use nndesk_application::{
    AppError, ControlMessage, SystemControlKind,
    ports::{
        media::{AudioFrame, AudioPlayer, InputInjector},
        transport::PeerTransport,
    },
};
use nndesk_domain::AccessMode;
use nndesk_media::{HostMediaRunner, STREAM_AUDIO_SAMPLE_RATE};
use nndesk_protocol::DatagramPacket;
use nndesk_transport::{
    FrameAckBackpressureTracker, FrameAckObservation, IrohPeerTransport,
};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use tracing::trace;

use crate::{host_ext_handlers::WebRtcSessionSlot, shared_peer::now_unix_us};

/// Plane 1 Datagram 接收循环装配参数包。
pub(crate) struct DatagramRxArgs {
    pub peer: Arc<IrohPeerTransport>,
    pub webrtc_slot: WebRtcSessionSlot,
    pub webrtc_dgram_rx: mpsc::Receiver<DatagramPacket>,
    pub injector: Arc<Mutex<Box<dyn InputInjector>>>,
    pub media_runner: Arc<Mutex<Option<HostMediaRunner>>>,
    pub mic_passthrough_enabled: Arc<AtomicBool>,
    pub voice_intercom_enabled: Arc<AtomicBool>,
    pub mic_player: Arc<Mutex<Option<Box<dyn AudioPlayer>>>>,
    pub input_uipi_blocked: Arc<AtomicBool>,
    pub granted_mode: AccessMode,
    /// 编排器与会话身份：已获接受的前台指针交互才能转移剪贴板归属。
    pub orchestrator: Arc<nndesk_application::HostSessionOrchestrator>,
    pub session_id: nndesk_domain::SessionId,
    pub cancel: CancellationToken,
}

/// 生成单会话 Plane 1（同时兼容 WebRTC `nndesk-media` 升级后入站包）Datagram 接收任务。
pub(crate) fn spawn_datagram_rx_task(mut args: DatagramRxArgs) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut gamepad_hub = nndesk_infrastructure::VirtualGamepadHub::new();
        let mut vigem_injector = nndesk_infrastructure::ViGemInjector::new();
        let mut frame_ack_tracker = FrameAckBackpressureTracker::new();
        let peer_ack_key = args.peer.video_backpressure_hub().allocate_peer_key();
        // 高频指针移动只在首次与周期性复核时转移剪贴板归属，避免每帧抢编排器全局状态锁。
        let mut claimed = false;
        let mut moves_since_claim = 0_u32;
        loop {
            let pkt = tokio::select! {
                _ = args.cancel.cancelled() => break,
                maybe_p2p = args.webrtc_dgram_rx.recv() => match maybe_p2p {
                    Some(pkt) => pkt,
                    None => match args.peer.recv_datagram().await {
                        Ok(Some(pkt)) => pkt,
                        Ok(None) | Err(_) => break,
                    },
                },
                received = args.peer.recv_datagram() => match received {
                    Ok(Some(pkt)) => pkt,
                    Ok(None) | Err(_) => break,
                }
            };
            match pkt {
                DatagramPacket::MouseMove {
                    display_id,
                    x_norm,
                    y_norm,
                    ..
                } if args.granted_mode == AccessMode::FullControl => {
                    let res = {
                        let mut inj = args.injector.lock().unwrap_or_else(|p| p.into_inner());
                        inj.inject_mouse_move(display_id, x_norm, y_norm)
                    };
                    if res.is_ok() {
                        moves_since_claim = moves_since_claim.wrapping_add(1);
                        if !claimed || moves_since_claim >= 32 {
                            moves_since_claim = 0;
                            // 只有真正注入成功的前台交互才转移剪贴板归属。
                            claimed = args.orchestrator.set_clipboard_owner(args.session_id);
                        }
                    }
                    sync_uipi_blocked_edge(
                        &args.peer,
                        &args.webrtc_slot,
                        &args.input_uipi_blocked,
                        res,
                    );
                }
                DatagramPacket::MouseRelative { dx, dy, .. }
                    if args.granted_mode == AccessMode::FullControl =>
                {
                    let res = {
                        let mut inj = args.injector.lock().unwrap_or_else(|p| p.into_inner());
                        inj.inject_mouse_relative(dx, dy)
                    };
                    if res.is_ok() {
                        moves_since_claim = moves_since_claim.wrapping_add(1);
                        if !claimed || moves_since_claim >= 32 {
                            moves_since_claim = 0;
                            claimed = args.orchestrator.set_clipboard_owner(args.session_id);
                        }
                    }
                    sync_uipi_blocked_edge(
                        &args.peer,
                        &args.webrtc_slot,
                        &args.input_uipi_blocked,
                        res,
                    );
                }
                DatagramPacket::MicAudio {
                    seq,
                    timestamp_us,
                    channels,
                    frame_ms,
                    payload,
                } if args.granted_mode == AccessMode::FullControl
                    && (args.mic_passthrough_enabled.load(Ordering::Relaxed)
                        || args.voice_intercom_enabled.load(Ordering::Relaxed)) =>
                {
                    let frame = AudioFrame {
                        seq,
                        timestamp_us,
                        sample_rate: STREAM_AUDIO_SAMPLE_RATE,
                        channels,
                        frame_ms,
                        payload,
                    };
                    let mut guard = args.mic_player.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(player) = guard.as_mut() {
                        let _ = player.play(&frame);
                    }
                }
                DatagramPacket::TelemetryPing { seq, client_ts_us } => {
                    let host_encode_us = args
                        .media_runner
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .map_or(0, |r| r.stats().last_encode_time_us);
                    let pong = DatagramPacket::TelemetryPong {
                        seq,
                        client_ts_us,
                        host_rx_us: now_unix_us(),
                        host_encode_us,
                    };
                    let _ = args
                        .webrtc_slot
                        .send_datagram_prefer_p2p(&args.peer, &pong)
                        .await;
                }
                DatagramPacket::GamepadState {
                    seq,
                    controller_index,
                    buttons,
                    left_trigger,
                    right_trigger,
                    thumb_lx,
                    thumb_ly,
                    thumb_rx,
                    thumb_ry,
                } if args.granted_mode == AccessMode::FullControl => {
                    let report = nndesk_infrastructure::VirtualGamepadReport {
                        seq,
                        controller_index,
                        buttons,
                        left_trigger,
                        right_trigger,
                        thumb_lx,
                        thumb_ly,
                        thumb_rx,
                        thumb_ry,
                    };
                    if gamepad_hub.submit(report) {
                        let _ = vigem_injector.apply(report);
                    }
                }
                DatagramPacket::FrameAck {
                    display_id,
                    last_rendered_frame_seq,
                    decode_queue_depth,
                    render_time_us,
                    dropped_since_last_ack,
                } => {
                    let (sent_seq, target_fps) = {
                        let guard = args
                            .media_runner
                            .lock()
                            .unwrap_or_else(|p| p.into_inner());
                        guard.as_ref().map_or((0, 60), |r| {
                            (r.next_frame_seq().saturating_sub(1), r.target_fps())
                        })
                    };
                    if sent_seq > 0 {
                        frame_ack_tracker.record_frame_sent(display_id, sent_seq);
                    }
                    let decision = frame_ack_tracker.on_frame_ack(
                        FrameAckObservation {
                            display_id,
                            last_rendered_frame_seq,
                            decode_queue_depth,
                            render_time_us,
                            dropped_since_last_ack,
                            observed_at: Instant::now(),
                        },
                        target_fps,
                    );
                    if decision.accepted {
                        args.peer.video_backpressure_hub().report_peer_viewer_lag(
                            display_id,
                            peer_ack_key,
                            decision.estimated_viewer_lag,
                        );
                        trace!(
                            display_id,
                            last_rendered_frame_seq,
                            decode_queue_depth,
                            render_time_us,
                            dropped_since_last_ack,
                            in_flight = decision.in_flight_frames,
                            level = ?decision.level,
                            action = ?decision.action,
                            viewer_lag_ms = decision.estimated_viewer_lag.as_millis() as u64,
                            "无头被控端接收 FrameAck 背压反馈"
                        );
                    }
                }
                _ => {}
            }
        }
        args.peer
            .video_backpressure_hub()
            .clear_peer_viewer_lags(peer_ack_key);
        gamepad_hub.reset_all();
        vigem_injector.reset_all();
    })
}

/// 非阻塞保序同步无头被控端输入注入的 UIPI 提权拦截态。
fn sync_uipi_blocked_edge(
    peer: &IrohPeerTransport,
    webrtc_slot: &WebRtcSessionSlot,
    uipi_blocked: &AtomicBool,
    result: Result<(), AppError>,
) {
    match result {
        Ok(()) if uipi_blocked.swap(false, Ordering::AcqRel) => {
            let _ = webrtc_slot.try_enqueue_or_p2p(
                peer,
                ControlMessage::SystemControlAck {
                    action: SystemControlKind::InputElevationRequired,
                    accepted: true,
                    detail: None,
                },
            );
        }
        Err(AppError::PermissionDenied(reason)) if !uipi_blocked.swap(true, Ordering::AcqRel) => {
            let _ = webrtc_slot.try_enqueue_or_p2p(
                peer,
                ControlMessage::SystemControlAck {
                    action: SystemControlKind::InputElevationRequired,
                    accepted: false,
                    detail: Some(reason),
                },
            );
        }
        _ => {}
    }
}
