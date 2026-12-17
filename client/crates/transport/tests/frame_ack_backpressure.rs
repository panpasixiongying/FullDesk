//! Plane 1 `FrameAck` 端到端接收端背压闭环、双模式阈值、多订阅融合与限频发射测试。
//!
//! @author kongweiguang

use std::time::{Duration, Instant};

use nndesk_protocol::DatagramPacket;
use nndesk_transport::{
    DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD, FrameAckAction, FrameAckBackpressureTracker,
    FrameAckObservation, FrameAckPressureLevel, GAME_SEVERE_BITRATE_FACTOR,
    OFFICE_SEVERE_BITRATE_FACTOR, VideoDisplayBackpressureHub, ViewerFrameAckEmitter,
};

/// 构造单次 `FrameAck` 观测样本的测试辅助函数。
fn make_obs(
    display_id: u16,
    last_rendered_frame_seq: u64,
    decode_queue_depth: u16,
    render_time_us: u32,
    dropped_since_last_ack: u16,
    observed_at: Instant,
) -> FrameAckObservation {
    FrameAckObservation {
        display_id,
        last_rendered_frame_seq,
        decode_queue_depth,
        render_time_us,
        dropped_since_last_ack,
        observed_at,
    }
}

/// 验证未观测屏幕默认处于健康零滞留态，且正常低积压 `FrameAck` 不会误触发 `25ms` 编码背压。
#[test]
fn healthy_state_and_unknown_display_defaults() {
    let mut tracker = FrameAckBackpressureTracker::new();
    assert_eq!(tracker.pressure_level(0), FrameAckPressureLevel::Healthy);
    assert_eq!(tracker.last_action(0), FrameAckAction::Healthy);
    assert_eq!(tracker.estimated_viewer_lag(0), Duration::ZERO);
    assert_eq!(tracker.last_rendered_frame_seq(0), None);
    assert_eq!(tracker.in_flight_frames(0), 0);

    let now = Instant::now();
    tracker.record_frame_sent(0, 10);
    let decision = tracker.on_frame_ack(make_obs(0, 9, 1, 2_000, 0, now), 60);
    assert!(decision.accepted);
    assert_eq!(decision.in_flight_frames, 1);
    assert_eq!(decision.level, FrameAckPressureLevel::Healthy);
    assert_eq!(decision.action, FrameAckAction::Healthy);
    assert!(
        decision.estimated_viewer_lag <= DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD,
        "健康态等效滞留不得超过 25ms 背压阈值，实际={:?}",
        decision.estimated_viewer_lag
    );

    let zero_q = tracker.on_frame_ack(make_obs(0, 10, 0, 1_500, 0, now), 144);
    assert!(zero_q.accepted);
    assert_eq!(zero_q.in_flight_frames, 0);
    assert_eq!(zero_q.estimated_viewer_lag, Duration::ZERO);
}

/// 验证单调乱序免疫：旧帧号 `last_rendered_frame_seq < prev` 被忽略，而相等帧号允许刷新加深中的解码队列。
#[test]
fn stale_out_of_order_frame_ack_ignored_while_equal_seq_updates_depth() {
    let mut tracker = FrameAckBackpressureTracker::new();
    let base = Instant::now();
    tracker.record_frame_sent(0, 20);

    let fresh = tracker.on_frame_ack(make_obs(0, 18, 0, 1_200, 0, base), 144);
    assert!(fresh.accepted);
    assert_eq!(fresh.level, FrameAckPressureLevel::Healthy);
    assert_eq!(fresh.in_flight_frames, 2);
    assert_eq!(tracker.last_rendered_frame_seq(0), Some(18));

    // 乱序迟到的旧帧号（15 < 18）即使携带高解码积压也必须被丢弃，不能污染当前健康状态。
    let stale = tracker.on_frame_ack(
        make_obs(0, 15, 7, 18_000, 3, base + Duration::from_millis(5)),
        144,
    );
    assert!(!stale.accepted);
    assert_eq!(stale.level, FrameAckPressureLevel::Healthy);
    assert_eq!(stale.action, FrameAckAction::Healthy);
    assert_eq!(tracker.last_rendered_frame_seq(0), Some(18));
    assert_eq!(tracker.in_flight_frames(0), 2);

    // 相等帧号（18 == 18，典型于解码线程卡死但入站队列持续膨胀）必须被采纳并立刻拉升背压等级。
    let stalled = tracker.on_frame_ack(
        make_obs(0, 18, 4, 9_000, 1, base + Duration::from_millis(10)),
        144,
    );
    assert!(stalled.accepted);
    assert_eq!(stalled.level, FrameAckPressureLevel::Severe);
    assert_eq!(
        stalled.action,
        FrameAckAction::ThrottleBitrate {
            factor: GAME_SEVERE_BITRATE_FACTOR
        }
    );
    assert!(stalled.estimated_viewer_lag > DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD);
}

/// 验证 60fps 办公模式与 144fps 高刷游戏模式的双模式阈值严格分层与动作区分。
#[test]
fn office_60fps_vs_gaming_144fps_dual_mode_thresholds() {
    let now = Instant::now();

    // 场景 1：decode_queue_depth = 2、in_flight = 3 -> 办公 60fps 健康，游戏 144fps 进入轻度低延迟丢最旧帧。
    let mut office = FrameAckBackpressureTracker::new();
    let mut gaming = FrameAckBackpressureTracker::new();
    office.record_frame_sent(0, 53);
    gaming.record_frame_sent(0, 53);

    let d_office_mild_boundary = office.on_frame_ack(make_obs(0, 50, 2, 2_000, 0, now), 60);
    let d_gaming_mild = gaming.on_frame_ack(make_obs(0, 50, 2, 2_000, 0, now), 144);
    assert_eq!(d_office_mild_boundary.level, FrameAckPressureLevel::Healthy);
    assert_eq!(d_office_mild_boundary.action, FrameAckAction::Healthy);
    assert_eq!(d_gaming_mild.level, FrameAckPressureLevel::Mild);
    assert_eq!(d_gaming_mild.action, FrameAckAction::DropOldestLowLatency);
    assert!(d_gaming_mild.estimated_viewer_lag > DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD);

    // 场景 2：decode_queue_depth = 4、in_flight = 4 -> 办公 60fps 轻度合并脏区，游戏 144fps 进入重度降码率（0.78）。
    let d_office_mild = office.on_frame_ack(make_obs(0, 50, 4, 3_000, 0, now), 60);
    let d_gaming_severe = gaming.on_frame_ack(make_obs(0, 50, 4, 3_000, 0, now), 144);
    assert_eq!(d_office_mild.level, FrameAckPressureLevel::Mild);
    assert_eq!(d_office_mild.action, FrameAckAction::CoalesceDirtyAndSkip);
    assert_eq!(d_gaming_severe.level, FrameAckPressureLevel::Severe);
    assert_eq!(
        d_gaming_severe.action,
        FrameAckAction::ThrottleBitrate {
            factor: GAME_SEVERE_BITRATE_FACTOR
        }
    );

    // 场景 3：纯在途帧积压触发（decode_queue_depth = 0）：
    // 游戏 144fps：in_flight = 4 轻度，in_flight = 6 重度；
    // 办公 60fps：in_flight = 5 轻度，in_flight = 8 重度（倍率 0.80）。
    gaming.record_frame_sent(1, 100);
    let g_if4 = gaming.on_frame_ack(make_obs(1, 96, 0, 1_000, 0, now), 144);
    assert_eq!(g_if4.level, FrameAckPressureLevel::Mild);
    assert_eq!(g_if4.action, FrameAckAction::DropOldestLowLatency);
    gaming.record_frame_sent(1, 102);
    let g_if6 = gaming.on_frame_ack(make_obs(1, 96, 0, 1_000, 0, now), 144);
    assert_eq!(g_if6.level, FrameAckPressureLevel::Severe);
    assert_eq!(
        g_if6.action,
        FrameAckAction::ThrottleBitrate {
            factor: GAME_SEVERE_BITRATE_FACTOR
        }
    );

    office.record_frame_sent(1, 100);
    let o_if5 = office.on_frame_ack(make_obs(1, 95, 0, 1_000, 0, now), 60);
    assert_eq!(o_if5.level, FrameAckPressureLevel::Mild);
    assert_eq!(o_if5.action, FrameAckAction::CoalesceDirtyAndSkip);
    office.record_frame_sent(1, 103);
    let o_if8 = office.on_frame_ack(make_obs(1, 95, 0, 1_000, 0, now), 60);
    assert_eq!(o_if8.level, FrameAckPressureLevel::Severe);
    assert_eq!(
        o_if8.action,
        FrameAckAction::ThrottleBitrate {
            factor: OFFICE_SEVERE_BITRATE_FACTOR
        }
    );
}

/// 验证 `VideoDisplayBackpressureHub` 融合发送队列滞留与接收端 `FrameAck` 解码滞留，且绝不饿死同屏高速订阅者。
#[test]
fn backpressure_hub_fuses_send_lag_and_viewer_decode_lag_without_starving_fast_sibling() {
    let hub = VideoDisplayBackpressureHub::new();
    let token_d0 = hub.token_for_display(0);
    let token_d1 = hub.token_for_display(1);

    let mut tracker = FrameAckBackpressureTracker::new();
    let now = Instant::now();
    tracker.record_frame_sent(0, 40);
    let severe = tracker.on_frame_ack(make_obs(0, 32, 6, 4_000, 0, now), 60);
    assert!(severe.estimated_viewer_lag > DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD);

    // 1. 单订阅者场景：发送队列完全为空（0ms），但接收端解码积压 -> 背压令牌立即平滑置位。
    let sub_relay = hub.register_subscriber(0);
    sub_relay.report_lag(Duration::ZERO);
    assert!(!token_d0.is_backpressured());

    hub.report_viewer_frame_ack(0, sub_relay.slot_id(), severe.estimated_viewer_lag);
    assert!(token_d0.is_backpressured());
    assert_eq!(token_d0.oldest_pending_lag(), severe.estimated_viewer_lag);
    assert!(!token_d1.is_backpressured());

    // 2. 同屏接入高速局域网兄弟订阅者（发送 2ms、接收 0ms）-> 立即解除聚合背压，绝不饿死高速会话。
    let sub_lan = hub.register_subscriber(0);
    sub_lan.report_lag(Duration::from_millis(2));
    assert!(!token_d0.is_backpressured());

    // 3. 局域网订阅者发送队列滞留 38ms，同时 Relay 发送空但接收端解码滞留 -> 双槽位融合均超阈值，置位背压。
    sub_lan.report_lag(Duration::from_millis(38));
    assert!(token_d0.is_backpressured());
    assert_eq!(token_d0.oldest_pending_lag(), Duration::from_millis(38));

    // 4. 局域网订阅者离开后，仅剩的 Relay 仍凭接收端解码滞留维持背压；待其解码排空归零后背压平滑解除。
    drop(sub_lan);
    assert!(token_d0.is_backpressured());
    sub_relay.report_viewer_lag(Duration::ZERO);
    assert!(!token_d0.is_backpressured());
}

/// 验证会话级 `report_peer_viewer_lag` 同样严格遵守“单订阅即时生效、多订阅不饿死兄弟、断开自动清理”不变量。
#[test]
fn backpressure_hub_peer_level_viewer_lag_respects_multi_subscriber_invariant() {
    let hub = VideoDisplayBackpressureHub::new();
    let token = hub.token_for_display(0);

    let sub_a = hub.register_subscriber(0);
    let peer_a = hub.allocate_peer_key();
    hub.report_peer_viewer_lag(0, peer_a, Duration::from_millis(60));
    assert!(token.is_backpressured());

    // 新增第二个活跃订阅者但尚未上报接收端背压 -> 不得被慢速 peer_a 拖死。
    let sub_b = hub.register_subscriber(0);
    assert!(!token.is_backpressured());

    // 第二个订阅者也上报接收端积压 40ms -> 全员超阈值，聚合水位取最小值 40ms 并置位背压。
    let peer_b = hub.allocate_peer_key();
    hub.report_peer_viewer_lag(0, peer_b, Duration::from_millis(40));
    assert!(token.is_backpressured());
    assert_eq!(token.oldest_pending_lag(), Duration::from_millis(40));

    // peer_b 断连清理后仅剩 peer_a 一条 peer 记录 (< 2 个活跃槽位) -> 背压立即回落。
    hub.clear_peer_viewer_lags(peer_b);
    assert!(!token.is_backpressured());

    drop(sub_b);
    assert!(token.is_backpressured());
    hub.clear_peer_viewer_lags(peer_a);
    assert!(!token.is_backpressured());
    drop(sub_a);
}

/// 验证 `ViewerFrameAckEmitter` 的 `16ms` 常规限频、静屏去重、`8ms` 积压/丢帧紧急旁路与恢复通告语义。
#[test]
fn viewer_frame_ack_emitter_rate_limiting_urgent_bypass_and_recovery() {
    let mut emitter = ViewerFrameAckEmitter::new();
    let t0 = Instant::now();

    // 启动前尚无上屏帧且无积压 -> 不发送空包。
    assert!(!emitter.should_emit(t0, 0, 0, 0));

    // 首帧渲染完成 -> 立即允许发送。
    assert!(emitter.should_emit(t0, 1, 0, 0));

    // 常规态未满 16ms 即使有新帧也限频抑制；满 16ms 放行。
    assert!(!emitter.should_emit(t0 + Duration::from_millis(10), 2, 1, 0));
    assert!(emitter.should_emit(t0 + Duration::from_millis(16), 2, 1, 0));

    // 静屏期无新帧且健康 -> 不做无意义重发。
    assert!(!emitter.should_emit(t0 + Duration::from_millis(40), 2, 0, 0));

    // 解码队列突增至 >= 2：不足 8ms 仍受保护，达到 8ms 立即旁路 16ms 常规间隔发包。
    let t_spike_base = t0 + Duration::from_millis(50);
    assert!(emitter.should_emit(t_spike_base, 3, 0, 0));
    assert!(!emitter.should_emit(t_spike_base + Duration::from_millis(7), 3, 2, 0));
    assert!(emitter.should_emit(t_spike_base + Duration::from_millis(8), 3, 2, 0));

    // 出现丢帧（dropped_delta > 0）即使当前队列已归零，满 8ms 也必须立即紧急上报。
    let t_drop = t_spike_base + Duration::from_millis(16);
    let pkt = emitter
        .try_build_packet(t_drop, 1, 3, 0, 4_200, 2)
        .expect("丢帧满 8ms 必须生成 FrameAck 包");
    assert_eq!(
        pkt,
        DatagramPacket::FrameAck {
            display_id: 1,
            last_rendered_frame_seq: 3,
            decode_queue_depth: 0,
            render_time_us: 4_200,
            dropped_since_last_ack: 2,
        }
    );
    let encoded = pkt.to_bytes().expect("FrameAck 编码成功");
    assert_eq!(encoded.len(), 19);
    assert_eq!(DatagramPacket::decode(&encoded).expect("解码还原"), pkt);

    // 从紧急态恢复为健康后，满 16ms 即使帧号未变也补发一次健康包告知被控端解除背压，随后再次静默。
    assert!(!emitter.should_emit(t_drop + Duration::from_millis(12), 3, 0, 0));
    assert!(emitter.should_emit(t_drop + Duration::from_millis(16), 3, 0, 0));
    assert!(!emitter.is_pressured());
    assert!(!emitter.should_emit(t_drop + Duration::from_millis(40), 3, 0, 0));
}

/// 验证不可靠 `FrameAck` 驱动的接收端背压带有 TTL 自愈期限：
/// 即使恢复包丢失或被控端暂时静默不再收到新 `FrameAck`，背压令牌也会在 TTL 到期后自动解除，绝不永久冻屏；
/// 而本地发送队列滞留驱动的背压不受接收端 TTL 提前清除。
#[test]
fn backpressure_hub_viewer_lag_ttl_self_heals_without_recovery_packet() {
    let hub = VideoDisplayBackpressureHub::with_threshold_and_ttl(
        DEFAULT_VIDEO_BACKPRESSURE_LAG_THRESHOLD,
        Duration::from_millis(35),
    );
    let token = hub.token_for_display(0);
    let sub = hub.register_subscriber(0);
    let peer_key = hub.allocate_peer_key();

    hub.report_peer_viewer_lag(0, peer_key, Duration::from_millis(60));
    assert!(token.is_backpressured());

    // 不再发送任何恢复包，等待超过 35ms TTL 后无锁采样必须自动解除背压。
    std::thread::sleep(Duration::from_millis(60));
    assert!(!token.is_backpressured());
    assert_eq!(token.oldest_pending_lag(), Duration::ZERO);

    // 本地发送队列真实积压（send_lag > 25ms）不受接收端 TTL 影响，必须持续保持背压直至队列排空。
    sub.report_lag(Duration::from_millis(50));
    assert!(token.is_backpressured());
    std::thread::sleep(Duration::from_millis(50));
    assert!(token.is_backpressured());
    sub.report_lag(Duration::ZERO);
    assert!(!token.is_backpressured());
    drop(sub);
}
