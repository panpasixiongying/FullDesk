//! 控制中心清晰度增强开关、HDR 互斥联动、CAS 避让规则与虚拟/物理屏 DPI 自动跟随单元测试。
//!
//! @author kongweiguang

use nndesk_domain::{ClarityEnhancementPolicy, EncodePreference, StreamProfile};
use nndesk_ui::session::{
    STILL_LOSSLESS_DEFAULT_SUBTITLE, STILL_LOSSLESS_HDR_MUTEX_NOTE,
    format_follow_local_dpi_subtitle, format_resolution_aware_auto_bitrate_hint,
    resolve_follow_local_dpi_state, resolve_local_dpi_scale_percent,
    resolve_still_lossless_switch, set_follow_local_dpi, should_skip_local_cas_for_lossless,
};

/// 验证清晰度策略默认开关态：编码倾向默认「自动」、静帧无损增强默认开启、虚拟屏默认跟随 DPI 而物理屏默认关闭。
#[test]
fn clarity_switch_defaults_match_office_out_of_box_experience() {
    let policy = ClarityEnhancementPolicy::default();
    assert_eq!(policy.encode_preference, EncodePreference::Auto);
    assert_eq!(policy.encode_preference.label(), "自动");
    assert!(policy.encode_preference.subtitle().contains("60fps"));

    let still_sdr = resolve_still_lossless_switch(policy, false);
    assert!(still_sdr.checked);
    assert!(!still_sdr.disabled);
    assert_eq!(still_sdr.subtitle, STILL_LOSSLESS_DEFAULT_SUBTITLE);

    // 虚拟屏默认开启「跟随本机缩放 (DPI)」，物理屏默认关闭
    assert!(resolve_follow_local_dpi_state(policy, true));
    assert!(!resolve_follow_local_dpi_state(policy, false));
}

/// 验证 10-bit HDR 生效时「静帧无损增强」开关强制禁用并展示 HDR 互斥副标题，且不破坏用户原有 SDR 偏好记忆。
#[test]
fn still_lossless_switch_enforces_hdr_mutex_without_losing_user_preference() {
    let mut policy = ClarityEnhancementPolicy::default();
    let hdr_vm = resolve_still_lossless_switch(policy, true);
    assert!(!hdr_vm.checked);
    assert!(hdr_vm.disabled);
    assert_eq!(hdr_vm.subtitle, STILL_LOSSLESS_HDR_MUTEX_NOTE);
    assert!(hdr_vm.subtitle.contains("HDR"));

    // 退出 HDR 后恢复用户原有开启态
    let recovered = resolve_still_lossless_switch(policy, false);
    assert!(recovered.checked);
    assert!(!recovered.disabled);

    // 用户显式关闭后，SDR 下保持关闭且不禁用
    policy.still_lossless_enabled = false;
    let manual_off = resolve_still_lossless_switch(policy, false);
    assert!(!manual_off.checked);
    assert!(!manual_off.disabled);
}

/// 验证无损补丁覆盖层生效期间本地 CAS 锐化自动避让，防止 100% 原始像素叠加锐化产生白边。
#[test]
fn cas_sharpen_skips_while_still_lossless_overlay_is_active() {
    assert!(should_skip_local_cas_for_lossless(true));
    assert!(!should_skip_local_cas_for_lossless(false));
}

/// 验证虚拟屏与物理屏 DPI 跟随状态独立切换、本机缩放倍率规范化以及副标题提示文案。
#[test]
fn virtual_and_physical_dpi_follow_helpers_and_scale_normalization_work() {
    let mut policy = ClarityEnhancementPolicy::default();

    // 单独开启物理屏跟随不影响虚拟屏默认值
    set_follow_local_dpi(&mut policy, false, true);
    assert!(resolve_follow_local_dpi_state(policy, false));
    assert!(resolve_follow_local_dpi_state(policy, true));

    // 单独关闭虚拟屏跟随不影响物理屏已切换状态
    set_follow_local_dpi(&mut policy, true, false);
    assert!(!resolve_follow_local_dpi_state(policy, true));
    assert!(resolve_follow_local_dpi_state(policy, false));

    // 主控端常见缩放倍率精确映射至标准 Windows/macOS DPI 档位，非法输入安全兜底 100%
    assert_eq!(resolve_local_dpi_scale_percent(1.0), 100);
    assert_eq!(resolve_local_dpi_scale_percent(1.25), 125);
    assert_eq!(resolve_local_dpi_scale_percent(1.5), 150);
    assert_eq!(resolve_local_dpi_scale_percent(1.75), 175);
    assert_eq!(resolve_local_dpi_scale_percent(2.0), 200);
    assert_eq!(resolve_local_dpi_scale_percent(2.5), 250);
    assert_eq!(resolve_local_dpi_scale_percent(3.0), 300);
    assert_eq!(resolve_local_dpi_scale_percent(0.0), 100);
    assert_eq!(resolve_local_dpi_scale_percent(f32::NAN), 100);
    assert_eq!(resolve_local_dpi_scale_percent(4.0), 300);

    // 副标题区分虚拟屏、物理屏与远端不支持三种场景
    let virtual_sub = format_follow_local_dpi_subtitle(true, 150, true);
    assert!(virtual_sub.contains("虚拟屏默认开启"));
    assert!(virtual_sub.contains("150%"));

    let physical_sub = format_follow_local_dpi_subtitle(false, 125, true);
    assert!(physical_sub.contains("物理屏默认关闭"));
    assert!(physical_sub.contains("125%"));

    let unsupported_sub = format_follow_local_dpi_subtitle(true, 150, false);
    assert!(unsupported_sub.contains("暂不支持"));
}

/// 验证码率策略自动档提示文案按 1080p / 2K / 4K 分辨率反映局域网 ABR 上限，彻底取代旧版硬编码 45 Mbps。
#[test]
fn bitrate_auto_cap_hint_reflects_resolution_aware_direct_lan_caps() {
    let balanced = StreamProfile::balanced();
    let hint_1080p = format_resolution_aware_auto_bitrate_hint(1920, 1080, &balanced);
    let hint_2k = format_resolution_aware_auto_bitrate_hint(2560, 1440, &balanced);
    let hint_4k = format_resolution_aware_auto_bitrate_hint(3840, 2160, &balanced);
    let hint_4k_444 =
        format_resolution_aware_auto_bitrate_hint(3840, 2160, &StreamProfile::office_true_color());

    for hint in [&hint_1080p, &hint_2k, &hint_4k, &hint_4k_444] {
        assert!(!hint.contains("45 Mbps"), "不应再硬编码旧版 45 Mbps 上限：{hint}");
        assert!(hint.contains("1080p") && hint.contains("2K") && hint.contains("4K"));
    }
    assert!(hint_1080p.contains("65 Mbps"));
    assert!(hint_2k.contains("100 Mbps"));
    assert!(hint_4k.contains("160 Mbps"));
    assert!(hint_4k_444.contains("200 Mbps"));
}
