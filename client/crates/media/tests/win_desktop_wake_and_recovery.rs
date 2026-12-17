//! Windows 息屏唤醒策略、DXGI 可恢复 HRESULT 分类与采集专用线程构造回归测试。
//!
//! @author kongweiguang

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use nndesk_application::{
    AppError, ShutdownDeadline,
    ports::media::{
        CaptureOutcome, CapturedFrame, DisplayInfo, EncodedPacketMeta, EncoderConfig,
        ScreenCapturer, VideoEncoder,
    },
};
use nndesk_domain::VideoCodecKind;
use nndesk_media::{
    HRESULT_DXGI_ERROR_ACCESS_LOST, HRESULT_DXGI_ERROR_INVALID_CALL,
    HRESULT_DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, HRESULT_DXGI_ERROR_SESSION_DISCONNECTED,
    HRESULT_DXGI_ERROR_UNSUPPORTED, HRESULT_E_ACCESSDENIED, HostMediaConfig, HostMediaRunner,
    is_recoverable_dxgi_capture_hresult, should_trigger_wake_pulse, startup_capture_retry_budget,
};

struct ThreadCheckedCapturer;

impl ScreenCapturer for ThreadCheckedCapturer {
    fn displays(&self) -> Result<Vec<DisplayInfo>, AppError> {
        Ok(vec![DisplayInfo::default()])
    }

    fn select_display(&mut self, _display_id: u16) -> Result<(), AppError> {
        Ok(())
    }

    fn capture_next(&mut self, _timeout_ms: u32) -> Result<CaptureOutcome, AppError> {
        thread::sleep(Duration::from_millis(5));
        Ok(CaptureOutcome::Unchanged)
    }
}

struct NoopEncoder;

impl VideoEncoder for NoopEncoder {
    fn kind(&self) -> VideoCodecKind {
        VideoCodecKind::H264
    }

    fn is_hardware(&self) -> bool {
        false
    }

    fn reconfigure(&mut self, _config: &EncoderConfig) -> Result<(), AppError> {
        Ok(())
    }

    fn request_keyframe(&mut self) {}

    fn encode(
        &mut self,
        _frame: &CapturedFrame,
        output: &mut Vec<u8>,
    ) -> Result<EncodedPacketMeta, AppError> {
        output.clear();
        output.extend_from_slice(&[0, 0, 0, 1, 0x65]);
        Ok(EncodedPacketMeta {
            is_keyframe: true,
            encode_time_us: 100,
            is_hdr10: false,
            is_chroma_444: false,
        })
    }
}

/// 验证熄屏/锁屏/桌面切换对应的全部 DXGI `HRESULT` 均被判定为可自愈，非桌面类致命错误不误判。
#[test]
fn recoverable_dxgi_hresults_cover_access_denied_and_desktop_transitions() {
    for code in [
        HRESULT_E_ACCESSDENIED,
        HRESULT_DXGI_ERROR_ACCESS_LOST,
        HRESULT_DXGI_ERROR_INVALID_CALL,
        HRESULT_DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
        HRESULT_DXGI_ERROR_UNSUPPORTED,
        HRESULT_DXGI_ERROR_SESSION_DISCONNECTED,
    ] {
        assert!(
            is_recoverable_dxgi_capture_hresult(code),
            "期望 HRESULT 0x{:08X} 判定为可恢复",
            code as u32
        );
    }
    assert!(!is_recoverable_dxgi_capture_hresult(0));
    assert!(!is_recoverable_dxgi_capture_hresult(0x8007_000E_u32 as i32)); // E_OUTOFMEMORY
    assert!(!is_recoverable_dxgi_capture_hresult(0x8007_0057_u32 as i32)); // E_INVALIDARG
}

/// 验证 `SYSTEM` 服务模式拥有更宽容的息屏唤醒重试窗口，普通用户模式快速失败暴露清晰引导。
#[test]
fn startup_retry_budget_scales_with_system_privilege() {
    let sys_budget = startup_capture_retry_budget(true);
    let user_budget = startup_capture_retry_budget(false);
    assert!(sys_budget.max_attempts > user_budget.max_attempts);
    assert!(sys_budget.retry_interval >= Duration::from_millis(50));
    assert!(user_budget.retry_interval >= Duration::from_millis(50));

    let total_sys_ms = u128::from(sys_budget.max_attempts) * sys_budget.retry_interval.as_millis();
    let total_user_ms =
        u128::from(user_budget.max_attempts) * user_budget.retry_interval.as_millis();
    assert!((2_000..=5_000).contains(&total_sys_ms));
    assert!((400..=1_000).contains(&total_user_ms));
}

/// 验证唤醒脉冲冷却判定在首次立即触发、冷却期内抑制、冷却期后重新放行。
#[test]
fn wake_pulse_cooldown_suppresses_high_frequency_retries() {
    let t0 = Instant::now();
    let cooldown = Duration::from_millis(800);
    assert!(should_trigger_wake_pulse(None, t0, cooldown));
    assert!(!should_trigger_wake_pulse(
        Some(t0),
        t0 + Duration::from_millis(200),
        cooldown
    ));
    assert!(should_trigger_wake_pulse(
        Some(t0),
        t0 + Duration::from_millis(800),
        cooldown
    ));
}

/// 验证 `HostMediaRunner::spawn_with_capturer_builder` 在专用 `nndesk-host-media` 线程内构建采集器，
/// 且构造失败时同步回传原始错误并干净回收线程。
#[test]
fn host_media_runner_builds_capturer_on_dedicated_media_thread() {
    let built_on_media_thread = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&built_on_media_thread);
    let mut runner = HostMediaRunner::spawn_with_capturer_builder(
        move || {
            let name = thread::current().name().unwrap_or_default().to_owned();
            flag.store(name == "nndesk-host-media", Ordering::SeqCst);
            Ok(Box::new(ThreadCheckedCapturer))
        },
        Box::new(NoopEncoder),
        HostMediaConfig::default(),
        None,
    )
    .expect("专用采集线程构造采集器应成功");

    assert!(
        built_on_media_thread.load(Ordering::SeqCst),
        "采集器必须在 nndesk-host-media 专用线程内创建"
    );
    runner
        .shutdown(ShutdownDeadline::from_timeout(Duration::from_secs(2)))
        .expect("优雅退出成功");

    let err = HostMediaRunner::spawn_with_capturer_builder(
        || {
            Err(AppError::Media(
                "DuplicateOutput 失败 (0x80070005)".to_owned(),
            ))
        },
        Box::new(NoopEncoder),
        HostMediaConfig::default(),
        None,
    )
    .err()
    .expect("构造失败必须同步透传错误");
    assert!(err.to_string().contains("0x80070005"));
}

/// 回归测试：DXGI 启动重试预算耗尽时，仅可恢复 HRESULT（如锁屏 `0x80070005` / `ACCESS_LOST`）进入延迟恢复态。
#[cfg(windows)]
#[test]
fn deferred_dxgi_startup_recovery_policy_matches_recoverable_hresults() {
    use nndesk_media::should_defer_dxgi_startup_recovery;

    assert!(should_defer_dxgi_startup_recovery(
        is_recoverable_dxgi_capture_hresult(HRESULT_E_ACCESSDENIED)
    ));
    assert!(should_defer_dxgi_startup_recovery(
        is_recoverable_dxgi_capture_hresult(HRESULT_DXGI_ERROR_ACCESS_LOST)
    ));
    assert!(!should_defer_dxgi_startup_recovery(false));
}

/// 回归测试：原地无缝 DXGI 重建严格限定在拓扑、几何与桌面均未变化时的外部抢占错误，
/// 锁屏/切屏/分辨率切换/拔屏一律回退完整 `AccessLost` 恢复路径。
#[test]
fn seamless_duplication_rebuild_only_allows_unchanged_topology_and_desktop() {
    use nndesk_media::{
        DxgiOutputSignature, can_attempt_seamless_duplication_rebuild,
        is_seamless_duplication_rebuild_hresult,
    };

    let sig = DxgiOutputSignature {
        attached_to_desktop: true,
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
        rotation: 1,
    };

    assert!(is_seamless_duplication_rebuild_hresult(
        HRESULT_DXGI_ERROR_ACCESS_LOST
    ));
    assert!(is_seamless_duplication_rebuild_hresult(
        HRESULT_DXGI_ERROR_INVALID_CALL
    ));
    assert!(!is_seamless_duplication_rebuild_hresult(
        HRESULT_E_ACCESSDENIED
    ));
    assert!(!is_seamless_duplication_rebuild_hresult(
        HRESULT_DXGI_ERROR_SESSION_DISCONNECTED
    ));
    assert!(!is_seamless_duplication_rebuild_hresult(
        HRESULT_DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
    ));

    // 外部进程（如 GameViewerServer）抢占导致 0x887A0026/0x887A0001，拓扑/几何/桌面全未变 -> 允许原地无缝重建。
    assert!(can_attempt_seamless_duplication_rebuild(
        HRESULT_DXGI_ERROR_ACCESS_LOST,
        true,
        Some(sig),
        Some(sig),
        Some("Default"),
        Some("default"),
    ));
    assert!(can_attempt_seamless_duplication_rebuild(
        HRESULT_DXGI_ERROR_INVALID_CALL,
        true,
        Some(sig),
        Some(sig),
        None,
        None,
    ));

    // DXGI 工厂过期（分辨率/多屏拓扑变动）-> 必须走完整重建。
    assert!(!can_attempt_seamless_duplication_rebuild(
        HRESULT_DXGI_ERROR_ACCESS_LOST,
        false,
        Some(sig),
        Some(sig),
        Some("Default"),
        Some("Default"),
    ));

    // 输出分辨率变化或已脱机 -> 必须走完整重建。
    let resized = DxgiOutputSignature {
        right: 2560,
        bottom: 1440,
        ..sig
    };
    assert!(!can_attempt_seamless_duplication_rebuild(
        HRESULT_DXGI_ERROR_ACCESS_LOST,
        true,
        Some(sig),
        Some(resized),
        Some("Default"),
        Some("Default"),
    ));
    let detached = DxgiOutputSignature {
        attached_to_desktop: false,
        ..sig
    };
    assert!(!can_attempt_seamless_duplication_rebuild(
        HRESULT_DXGI_ERROR_ACCESS_LOST,
        true,
        Some(detached),
        Some(detached),
        Some("Default"),
        Some("Default"),
    ));

    // 切入锁屏/UAC 安全桌面 -> 必须走完整切桌面与唤醒路径。
    assert!(!can_attempt_seamless_duplication_rebuild(
        HRESULT_DXGI_ERROR_ACCESS_LOST,
        true,
        Some(sig),
        Some(sig),
        Some("Default"),
        Some("Winlogon"),
    ));
    assert!(!can_attempt_seamless_duplication_rebuild(
        HRESULT_E_ACCESSDENIED,
        true,
        Some(sig),
        Some(sig),
        Some("Default"),
        Some("Default"),
    ));
}

/// 回归测试：外部每 5 秒抢占 DXGI 时，追踪器应在 30 秒窗口内第 3 次命中时输出一次摘要告警，
/// 随后在 5 分钟冷却期内完全静默，彻底杜绝日志风暴；偶发低频重建不误报。
#[test]
fn dxgi_contention_tracker_reports_sustained_5s_contention_with_cooldown() {
    use nndesk_media::{
        DXGI_CONTENTION_MIN_EVENTS, DXGI_CONTENTION_WARN_COOLDOWN, DXGI_CONTENTION_WINDOW,
        DxgiContentionTracker,
    };

    let t0 = Instant::now();
    let mut tracker = DxgiContentionTracker::new();

    // 偶发低频（间隔超过 30 秒窗口）不误报持续抢占。
    assert!(
        tracker
            .record_seamless_rebuild(
                t0,
                Duration::from_millis(2),
                HRESULT_DXGI_ERROR_ACCESS_LOST
            )
            .is_none()
    );
    assert!(
        tracker
            .record_seamless_rebuild(
                t0 + DXGI_CONTENTION_WINDOW + Duration::from_secs(1),
                Duration::from_millis(2),
                HRESULT_DXGI_ERROR_ACCESS_LOST,
            )
            .is_none()
    );

    // 模拟 GameViewerServer 精确每 5 秒抢占：跳过前一次偶发窗口，在同一 30 秒窗口内累计达到阈值时触发首条摘要告警。
    let burst_start = t0 + DXGI_CONTENTION_WINDOW * 2 + Duration::from_secs(5);
    let mut report = None;
    for i in 0..DXGI_CONTENTION_MIN_EVENTS {
        report = tracker.record_seamless_rebuild(
            burst_start + Duration::from_secs(u64::from(i) * 5),
            Duration::from_micros(2_000 + u64::from(i) * 500),
            if i % 2 == 0 {
                HRESULT_DXGI_ERROR_ACCESS_LOST
            } else {
                HRESULT_DXGI_ERROR_INVALID_CALL
            },
        );
        if i + 1 < DXGI_CONTENTION_MIN_EVENTS {
            assert!(report.is_none(), "未达窗口阈值前不应提前告警");
        }
    }
    let first = report.expect("持续每 5 秒抢占达到窗口阈值应输出一次摘要告警");
    assert_eq!(first.recent_rebuilds, DXGI_CONTENTION_MIN_EVENTS);
    assert_eq!(
        first.total_rebuilds,
        2 + u64::from(DXGI_CONTENTION_MIN_EVENTS)
    );
    assert!((first.avg_rebuild_ms - 2.5).abs() < 0.05);

    // 冷却期内继续每 5 秒抢占保持静默。
    let warn_time = burst_start + Duration::from_secs(u64::from(DXGI_CONTENTION_MIN_EVENTS - 1) * 5);
    for step in 1..=6u64 {
        assert!(
            tracker
                .record_seamless_rebuild(
                    warn_time + Duration::from_secs(step * 5),
                    Duration::from_millis(2),
                    HRESULT_DXGI_ERROR_ACCESS_LOST,
                )
                .is_none(),
            "冷却期内不应重复刷屏告警"
        );
    }

    // 超过 5 分钟冷却期后再次命中持续窗口，允许输出新一轮摘要。
    let after_cooldown = warn_time + DXGI_CONTENTION_WARN_COOLDOWN + Duration::from_secs(5);
    assert!(
        tracker
            .record_seamless_rebuild(
                after_cooldown,
                Duration::from_millis(3),
                HRESULT_DXGI_ERROR_ACCESS_LOST,
            )
            .is_none()
    );
    assert!(
        tracker
            .record_seamless_rebuild(
                after_cooldown + Duration::from_secs(5),
                Duration::from_millis(3),
                HRESULT_DXGI_ERROR_ACCESS_LOST,
            )
            .is_none()
    );
    let second = tracker
        .record_seamless_rebuild(
            after_cooldown + Duration::from_secs(10),
            Duration::from_millis(3),
            HRESULT_DXGI_ERROR_INVALID_CALL,
        )
        .expect("冷却期结束后持续抢占应输出新一轮摘要");
    assert_eq!(second.recent_rebuilds, 3);
    assert_eq!(second.last_hresult, HRESULT_DXGI_ERROR_INVALID_CALL);
}
