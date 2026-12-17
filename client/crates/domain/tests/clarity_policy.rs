//! 清晰度增强领域策略单元测试：覆盖 `EncodePreference`、`ClarityEnhancementPolicy` 四重护栏、
//! `EncodeLatencyGuard` 分辨率延迟预算与自动退避冷却、`select_chroma_444_delivery` 降级仲裁链。
//!
//! @author kongweiguang

use nndesk_domain::{
    Chroma444ArbitrationInput, Chroma444DeliveryMode, ChromaSubsampling, ClarityEnhancementPolicy,
    EncodeLatencyGuard, EncodePreference, QualityPreset, StillLosslessGateInput, StreamProfile,
    select_chroma_444_delivery,
};

/// 构造默认全部满足条件的静帧无损门控输入，便于逐项单独翻转验证四重护栏。
const fn healthy_still_lossless_input() -> StillLosslessGateInput {
    StillLosslessGateInput {
        target_fps: 60,
        preset: QualityPreset::Balanced,
        is_hdr10: false,
        is_relay: false,
        is_congested: false,
        peer_supports_still_lossless: true,
    }
}

/// 构造默认全部能力就绪的 4:4:4 交付模式仲裁输入，便于逐级验证降级链。
const fn full_444_arbitration_input() -> Chroma444ArbitrationInput {
    Chroma444ArbitrationInput {
        requested_chroma: ChromaSubsampling::Yuv444,
        is_hdr10: false,
        target_fps: 60,
        width: 2560,
        height: 1440,
        native_hw_444_supported: true,
        peer_supports_avc444v2: true,
        peer_supports_still_lossless: true,
        still_lossless_enabled: true,
    }
}

/// 验证 `EncodePreference` 紧凑字节往返、标签/副标题非空以及 `resolve_office_quality_priority` 帧率/档位仲裁。
#[test]
fn encode_preference_roundtrip_copy_and_office_quality_resolution() {
    assert_eq!(EncodePreference::default(), EncodePreference::Auto);

    for pref in [
        EncodePreference::Auto,
        EncodePreference::Quality,
        EncodePreference::LowLatency,
    ] {
        assert_eq!(EncodePreference::from_u8(pref.as_u8()), pref);
        assert!(!pref.label().is_empty());
        assert!(!pref.subtitle().is_empty());
    }
    assert_eq!(EncodePreference::from_u8(99), EncodePreference::Auto);
    assert_eq!(EncodePreference::Auto.label(), "自动");
    assert_eq!(EncodePreference::Quality.label(), "画质优先");
    assert_eq!(EncodePreference::LowLatency.label(), "低延迟");

    // Auto: <=60fps 非游戏档走高画质，游戏档或 >60fps 自动让位极速低延迟
    assert!(EncodePreference::Auto.resolve_office_quality_priority(60, QualityPreset::Balanced));
    assert!(
        EncodePreference::Auto.resolve_office_quality_priority(60, QualityPreset::OfficeTrueColor)
    );
    assert!(EncodePreference::Auto.resolve_office_quality_priority(30, QualityPreset::Custom));
    assert!(
        !EncodePreference::Auto.resolve_office_quality_priority(60, QualityPreset::LowLatencyGame)
    );
    assert!(!EncodePreference::Auto.resolve_office_quality_priority(90, QualityPreset::Balanced));
    assert!(!EncodePreference::Auto.resolve_office_quality_priority(144, QualityPreset::Balanced));

    // Quality: <=60fps 下即便是游戏档也尊重显式提质；>60fps 仍受高刷保护回退低延迟
    assert!(
        EncodePreference::Quality
            .resolve_office_quality_priority(60, QualityPreset::LowLatencyGame)
    );
    assert!(EncodePreference::Quality.resolve_office_quality_priority(60, QualityPreset::Balanced));
    assert!(
        !EncodePreference::Quality.resolve_office_quality_priority(90, QualityPreset::Balanced)
    );

    // LowLatency: 任意帧率与档位均锁死极速低延迟
    assert!(
        !EncodePreference::LowLatency.resolve_office_quality_priority(30, QualityPreset::Balanced)
    );
    assert!(
        !EncodePreference::LowLatency
            .resolve_office_quality_priority(60, QualityPreset::OfficeTrueColor)
    );
}

/// 验证 `ClarityEnhancementPolicy` 默认值、四重静帧无损护栏、CAS 自动避让以及虚拟屏 vs 物理屏 DPI 默认差异。
#[test]
fn clarity_policy_defaults_guardrails_cas_skip_and_dpi_rules() {
    let policy = ClarityEnhancementPolicy::default();
    assert!(policy.still_lossless_enabled);
    assert_eq!(policy.encode_preference, EncodePreference::Auto);
    assert!(policy.follow_local_dpi_virtual);
    assert!(!policy.follow_local_dpi_physical);

    // 虚拟屏默认自动跟随本机 DPI，物理屏默认关闭以免打乱远端桌面布局
    assert!(policy.should_auto_follow_dpi(true));
    assert!(!policy.should_auto_follow_dpi(false));
    let inverted_dpi = ClarityEnhancementPolicy {
        follow_local_dpi_virtual: false,
        follow_local_dpi_physical: true,
        ..policy
    };
    assert!(!inverted_dpi.should_auto_follow_dpi(true));
    assert!(inverted_dpi.should_auto_follow_dpi(false));

    // CAS 自动避让：无损补丁生效期必须跳过 CAS 防止过锐白边
    assert!(ClarityEnhancementPolicy::should_skip_cas_sharpen(true));
    assert!(!ClarityEnhancementPolicy::should_skip_cas_sharpen(false));

    // 健康办公基线：四重护栏全部放行
    let base = healthy_still_lossless_input();
    assert!(policy.should_emit_still_lossless(base));
    assert!(policy.should_emit_still_lossless(StillLosslessGateInput {
        target_fps: 89,
        preset: QualityPreset::OfficeTrueColor,
        ..base
    }));

    // 护栏 1：用户关闭开关或对端未宣告能力 -> 拦截
    let disabled_policy = ClarityEnhancementPolicy {
        still_lossless_enabled: false,
        ..policy
    };
    assert!(!disabled_policy.should_emit_still_lossless(base));
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        peer_supports_still_lossless: false,
        ..base
    }));

    // 护栏 2：10-bit HDR 互斥 -> 拦截
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        is_hdr10: true,
        ..base
    }));

    // 护栏 3：高刷 (>=90fps)、LowLatencyGame 档或 LowLatency 编码倾向 -> 拦截
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        target_fps: 90,
        ..base
    }));
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        target_fps: 144,
        ..base
    }));
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        preset: QualityPreset::LowLatencyGame,
        ..base
    }));
    let low_latency_policy = ClarityEnhancementPolicy {
        encode_preference: EncodePreference::LowLatency,
        ..policy
    };
    assert!(!low_latency_policy.should_emit_still_lossless(base));

    // 护栏 4：Relay 中继或链路拥塞 -> 拦截
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        is_relay: true,
        ..base
    }));
    assert!(!policy.should_emit_still_lossless(StillLosslessGateInput {
        is_congested: true,
        ..base
    }));
}

/// 验证 `EncodeLatencyGuard` 在 1080p/1440p/4K 下的延迟预算、连续 6 帧超预算触发退避、
/// 偶发尖刺不误触、异常值过滤与 300 帧冷却恢复。
#[test]
fn encode_latency_guard_budgets_six_frame_trigger_and_cooldown_recovery() {
    assert_eq!(EncodeLatencyGuard::for_resolution(1280, 720).budget_ms(), 10.0);
    assert_eq!(EncodeLatencyGuard::for_resolution(1920, 1080).budget_ms(), 10.0);
    assert_eq!(EncodeLatencyGuard::for_resolution(2560, 1440).budget_ms(), 12.0);
    assert_eq!(EncodeLatencyGuard::for_resolution(3840, 2160).budget_ms(), 14.0);
    assert_eq!(EncodeLatencyGuard::for_resolution(5120, 2880).budget_ms(), 14.0);

    let mut guard = EncodeLatencyGuard::for_resolution(2560, 1440);
    assert!(!guard.is_forced_low_latency());

    // 连续 5 帧超预算（12.5ms > 12.0ms）不触发，随后 1 帧回到预算内清零计数
    for _ in 0..5 {
        assert_eq!(guard.observe_encode_ms(12.5), None);
        assert!(!guard.is_forced_low_latency());
    }
    assert_eq!(guard.observe_encode_ms(12.0), None);
    assert_eq!(guard.observe_encode_ms(12.5), None);
    assert!(!guard.is_forced_low_latency());

    // 非法浮点样本（NaN / Inf / 负数）被安全忽略，不破坏连续计数
    assert_eq!(guard.observe_encode_ms(f32::NAN), None);
    assert_eq!(guard.observe_encode_ms(f32::INFINITY), None);
    assert_eq!(guard.observe_encode_ms(-3.0), None);

    // 再连续 5 帧超预算（合计连续 6 帧）立即切换进入自动退避低延迟状态
    for _ in 0..4 {
        assert_eq!(guard.observe_encode_ms(15.0), None);
    }
    assert_eq!(guard.observe_encode_ms(15.0), Some(true));
    assert!(guard.is_forced_low_latency());

    // 冷却期 300 帧内保持退避，第 301 帧返回 Some(false) 恢复高质量档
    for _ in 0..300 {
        assert_eq!(guard.observe_encode_ms(4.0), None);
        assert!(guard.is_forced_low_latency());
    }
    assert_eq!(guard.observe_encode_ms(4.0), Some(false));
    assert!(!guard.is_forced_low_latency());

    // 恢复后若再次持续超预算仍可重新触发退避
    for _ in 0..5 {
        assert_eq!(guard.observe_encode_ms(18.0), None);
    }
    assert_eq!(guard.observe_encode_ms(18.0), Some(true));
    assert!(guard.is_forced_low_latency());
}

/// 验证 `select_chroma_444_delivery` 按「原生硬编 4:4:4 → AVC444v2 双 4:2:0 → 4:2:0 + 静帧无损 → 标准 4:2:0」
/// 优先级仲裁，并验证 HDR 互斥与 AVC444v2 分辨率/帧率门禁。
#[test]
fn select_chroma_444_delivery_follows_strict_priority_chain() {
    for mode in [
        Chroma444DeliveryMode::Yuv420Standard,
        Chroma444DeliveryMode::NativeHardware444,
        Chroma444DeliveryMode::Avc444v2Dual420,
        Chroma444DeliveryMode::Yuv420StillLosslessFallback,
    ] {
        assert!(!mode.hud_label().is_empty());
    }

    let full = full_444_arbitration_input();

    // 未请求 4:4:4 或开启 HDR10 时直接走标准 4:2:0
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            requested_chroma: ChromaSubsampling::Yuv420,
            ..full
        }),
        Chroma444DeliveryMode::Yuv420Standard
    );
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            is_hdr10: true,
            ..full
        }),
        Chroma444DeliveryMode::Yuv420Standard
    );

    // 优先级 1：双端原生硬件 4:4:4（即便 4K / 120fps 也优先直走原生硬编）
    assert_eq!(
        select_chroma_444_delivery(full),
        Chroma444DeliveryMode::NativeHardware444
    );
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            width: 3840,
            height: 2160,
            target_fps: 120,
            ..full
        }),
        Chroma444DeliveryMode::NativeHardware444
    );

    // 优先级 2：无原生硬编 4:4:4 且 <=60fps、height <= 1440 时走 AVC444v2 双流合成
    let no_native = Chroma444ArbitrationInput {
        native_hw_444_supported: false,
        ..full
    };
    assert_eq!(
        select_chroma_444_delivery(no_native),
        Chroma444DeliveryMode::Avc444v2Dual420
    );

    // 4K (height > 1440) 或 >60fps 高刷跳过 AVC444v2，自动回落至优先级 3（4:2:0 + 静帧无损）
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            width: 3840,
            height: 2160,
            ..no_native
        }),
        Chroma444DeliveryMode::Yuv420StillLosslessFallback
    );
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            target_fps: 90,
            ..no_native
        }),
        Chroma444DeliveryMode::Yuv420StillLosslessFallback
    );

    // 对端不支持 AVC444v2 时同样落入优先级 3（4:2:0 + 静帧无损）
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            peer_supports_avc444v2: false,
            ..no_native
        }),
        Chroma444DeliveryMode::Yuv420StillLosslessFallback
    );

    // 优先级 4：静帧无损关闭或对端不支持时最终兜底标准 4:2:0
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            peer_supports_avc444v2: false,
            still_lossless_enabled: false,
            ..no_native
        }),
        Chroma444DeliveryMode::Yuv420Standard
    );
    assert_eq!(
        select_chroma_444_delivery(Chroma444ArbitrationInput {
            peer_supports_avc444v2: false,
            peer_supports_still_lossless: false,
            ..no_native
        }),
        Chroma444DeliveryMode::Yuv420Standard
    );
}

/// 补充验证 `StreamProfile` 分辨率感知局域网码率上限与办公质量档判定与清晰度策略协同一致。
#[test]
fn stream_profile_resolution_aware_caps_and_office_tier_match_policy() {
    let balanced = StreamProfile::balanced();
    assert_eq!(balanced.resolution_aware_max_bitrate_kbps(1920, 1080), 65_000);
    assert_eq!(balanced.resolution_aware_max_bitrate_kbps(2560, 1440), 100_000);
    assert_eq!(balanced.resolution_aware_max_bitrate_kbps(3840, 2160), 160_000);
    assert!(balanced.prefers_office_quality_tier());

    let office_444 = StreamProfile::office_true_color();
    assert_eq!(office_444.resolution_aware_max_bitrate_kbps(1920, 1080), 80_000);
    assert_eq!(office_444.resolution_aware_max_bitrate_kbps(2560, 1440), 130_000);
    assert_eq!(office_444.resolution_aware_max_bitrate_kbps(3840, 2160), 200_000);
    assert!(office_444.prefers_office_quality_tier());

    let game = StreamProfile::high_refresh_game();
    assert!(!game.prefers_office_quality_tier());

    let mut custom = StreamProfile::balanced();
    custom.quality_preset = QualityPreset::Custom;
    custom.max_bitrate_kbps = 30_000;
    assert_eq!(custom.resolution_aware_max_bitrate_kbps(3840, 2160), 30_000);
}
