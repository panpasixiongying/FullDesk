//! 控制中心清晰度增强与「跟随本机缩放 (DPI)」辅助模块：
//! 收口「编码倾向」三态分段胶囊、「静帧无损增强」开关（含 HDR 互斥态）、「画面锐化 (CAS)」
//! 以及「跟随本机缩放 (DPI)」纯视图模型与 GPUI 渲染原语，避免膨胀 `control_center_quality.rs` 与 `control_center_display_window.rs`。
//!
//! @author kongweiguang

use gpui_kit::{AnyElement, Context, SharedString, div, prelude::*, px};
use nndesk_domain::{
    ClarityEnhancementPolicy, EncodePreference, QualityPreset, SharpnessMode, StreamProfile,
};

use crate::{
    session::{
        RemoteSessionView,
        capabilities::{BannerTone, SessionFeature},
        control_center_kit::{
            AppleSwitchRowSpec, apple_group_card, apple_section_header, apple_segment_item,
            apple_segmented_trough, apple_switch_row,
        },
    },
    theme::ThemeTokens,
};

/// 10-bit HDR 生效期间禁用「静帧无损增强」开关时的互斥说明文案。
pub const STILL_LOSSLESS_HDR_MUTEX_NOTE: &str =
    "与 10-bit HDR 互斥：已自动暂停静帧无损补丁，避免 SDR 补丁叠加导致色域与亮度跳变";

/// 常规 SDR 模式下「静帧无损增强」开关的默认说明文案。
pub const STILL_LOSSLESS_DEFAULT_SUBTITLE: &str =
    "画面静止约 0.25s 自动无损锐化细字；高刷游戏、中继弱网或 HDR 下自动让位";

/// 支持同步至远端操作系统的标准 DPI 缩放百分比阶梯。
const SUPPORTED_DPI_SCALE_STEPS: [u16; 8] = [100, 125, 150, 175, 200, 225, 250, 300];

/// 「静帧无损增强」开关行渲染视图模型，统一表达默认开启与 HDR 互斥禁用态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StillLosslessSwitchViewModel {
    pub checked: bool,
    pub disabled: bool,
    pub subtitle: &'static str,
}

/// 根据清晰度策略与当前是否生效 `10-bit HDR`，计算「静帧无损增强」开关的展示与禁用状态。
pub const fn resolve_still_lossless_switch(
    policy: ClarityEnhancementPolicy,
    eff_hdr: bool,
) -> StillLosslessSwitchViewModel {
    if eff_hdr {
        StillLosslessSwitchViewModel {
            checked: false,
            disabled: true,
            subtitle: STILL_LOSSLESS_HDR_MUTEX_NOTE,
        }
    } else {
        StillLosslessSwitchViewModel {
            checked: policy.still_lossless_enabled,
            disabled: false,
            subtitle: STILL_LOSSLESS_DEFAULT_SUBTITLE,
        }
    }
}

/// 判定客户端渲染层在静帧无损补丁覆盖期间是否应自动跳过本地 CAS 锐化。
pub const fn should_skip_local_cas_for_lossless(is_lossless_overlay_active: bool) -> bool {
    ClarityEnhancementPolicy::should_skip_cas_sharpen(is_lossless_overlay_active)
}

/// 按目标显示器是否为虚拟屏读取「跟随本机缩放 (DPI)」开关当前状态（虚拟屏默认开、物理屏默认关）。
pub const fn resolve_follow_local_dpi_state(
    policy: ClarityEnhancementPolicy,
    is_virtual_display: bool,
) -> bool {
    policy.should_auto_follow_dpi(is_virtual_display)
}

/// 按目标显示器是否为虚拟屏更新清晰度策略中的「跟随本机缩放 (DPI)」开关状态。
pub fn set_follow_local_dpi(
    policy: &mut ClarityEnhancementPolicy,
    is_virtual_display: bool,
    enabled: bool,
) {
    if is_virtual_display {
        policy.follow_local_dpi_virtual = enabled;
    } else {
        policy.follow_local_dpi_physical = enabled;
    }
}

/// 将主控端窗口缩放倍率（如 `1.25` / `1.5` / `2.0`）换算并吸附至远端受支持的系统 DPI 百分比（`100..=300`）。
pub fn resolve_local_dpi_scale_percent(scale_factor: f32) -> u16 {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return 100;
    }
    let raw = (scale_factor * 100.0).round().clamp(100.0, 300.0) as u16;
    SUPPORTED_DPI_SCALE_STEPS
        .iter()
        .copied()
        .min_by_key(|&step| step.abs_diff(raw))
        .unwrap_or(100)
}

/// 生成「跟随本机缩放 (DPI)」开关行的可读中文副标题，区分虚拟屏默认开与物理屏默认关语义。
pub fn format_follow_local_dpi_subtitle(
    is_virtual_display: bool,
    local_scale_pct: u16,
    remote_supported: bool,
) -> String {
    if !remote_supported {
        return "远端暂不支持动态调整系统缩放比例".to_owned();
    }
    if is_virtual_display {
        format!("虚拟屏默认开启，自动同步主控端本机 {local_scale_pct}% 缩放")
    } else {
        format!("物理屏默认关闭以免改动对方桌面布局；开启后立即同步本机 {local_scale_pct}%")
    }
}

/// 根据当前协商/采集分辨率与色彩配置生成「码率策略」自动档分辨率感知局域网提示文案。
pub fn format_resolution_aware_auto_bitrate_hint(
    width: u32,
    height: u32,
    profile: &StreamProfile,
) -> String {
    let reference = StreamProfile {
        quality_preset: QualityPreset::Balanced,
        chroma: profile.chroma,
        ..StreamProfile::balanced()
    };
    let cap_mbps = reference.resolution_aware_max_bitrate_kbps(width, height) / 1_000;
    format!(
        "自动档按分辨率放开局域网 ABR 上限（1080p 65M / 2K 100M / 4K 160M，4:4:4 最高 200M；当前上限 {cap_mbps} Mbps）；流畅档固定 8 Mbps，公网与中继仍自动限流。"
    )
}

/// 渲染控制中心「画质」页内的「清晰度增强」分组卡片（编码倾向三态分段 + 静帧无损增强开关 + 画面锐化 CAS）。
pub(crate) fn render_clarity_enhancement_card(
    view: &RemoteSessionView,
    eff_hdr: bool,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let encode_pref = view.clarity_policy.encode_preference;
    let still_vm = resolve_still_lossless_switch(view.clarity_policy, eff_hdr);

    apple_group_card(theme)
        .child(apple_section_header(
            theme,
            "编码倾向",
            Some(SharedString::from(encode_pref.label())),
        ))
        .child(
            apple_segmented_trough(theme)
                .child(encode_preference_pill(
                    "cc-q-enc-auto",
                    EncodePreference::Auto,
                    encode_pref,
                    theme,
                    cx,
                ))
                .child(encode_preference_pill(
                    "cc-q-enc-quality",
                    EncodePreference::Quality,
                    encode_pref,
                    theme,
                    cx,
                ))
                .child(encode_preference_pill(
                    "cc-q-enc-lowlat",
                    EncodePreference::LowLatency,
                    encode_pref,
                    theme,
                    cx,
                )),
        )
        .child(
            div()
                .px(px(2.0))
                .text_size(px(10.5))
                .text_color(theme.muted)
                .line_height(px(16.0))
                .child(encode_pref.subtitle()),
        )
        .child(apple_switch_row(
            AppleSwitchRowSpec {
                id: "cc-q-still-lossless",
                label: SharedString::from("静帧无损增强"),
                subtitle: Some(SharedString::from(still_vm.subtitle)),
                checked: still_vm.checked,
                disabled: still_vm.disabled,
                disabled_badge: None,
            },
            theme,
            cx.listener(|view, checked: &bool, _, cx| {
                view.clarity_policy.still_lossless_enabled = *checked;
                view.show_banner_with_tone(
                    BannerTone::Info,
                    if *checked {
                        "已开启静帧无损增强（静止约 0.25s 自动无损锐化细字）"
                    } else {
                        "已关闭静帧无损增强"
                    },
                    cx,
                );
            }),
            Some(Box::new(cx.listener(|view, _, _, cx| {
                view.show_banner_with_tone(BannerTone::Info, STILL_LOSSLESS_HDR_MUTEX_NOTE, cx);
            }))),
        ))
        .child(apple_section_header(
            theme,
            "画面锐化 (CAS)",
            Some(SharedString::from(view.sharpness_mode.label())),
        ))
        .child(
            apple_segmented_trough(theme)
                .child(sharpness_pill(
                    "cc-q-sharp-off",
                    SharpnessMode::Off,
                    view.sharpness_mode,
                    theme,
                    cx,
                ))
                .child(sharpness_pill(
                    "cc-q-sharp-subtle",
                    SharpnessMode::Subtle,
                    view.sharpness_mode,
                    theme,
                    cx,
                ))
                .child(sharpness_pill(
                    "cc-q-sharp-crisp",
                    SharpnessMode::Crisp,
                    view.sharpness_mode,
                    theme,
                    cx,
                )),
        )
        .into_any_element()
}

/// 渲染「系统缩放 (DPI)」卡片内的「跟随本机缩放 (DPI)」开关行。
pub(crate) fn render_follow_local_dpi_row(
    view: &RemoteSessionView,
    active_id: u16,
    is_virtual: bool,
    scale_enabled: bool,
    disabled_reason: String,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let local_pct = resolve_local_dpi_scale_percent(view.window_scale_factor);
    let checked = resolve_follow_local_dpi_state(view.clarity_policy, is_virtual);
    let subtitle = format_follow_local_dpi_subtitle(is_virtual, local_pct, scale_enabled);

    apple_switch_row(
        AppleSwitchRowSpec {
            id: "cc-scale-follow-local-dpi",
            label: SharedString::from("跟随本机缩放 (DPI)"),
            subtitle: Some(SharedString::from(subtitle)),
            checked,
            disabled: !scale_enabled,
            disabled_badge: None,
        },
        theme,
        cx.listener(move |view, next: &bool, _, cx| {
            view.toggle_follow_local_dpi(active_id, is_virtual, *next, cx);
        }),
        Some(Box::new(cx.listener(move |view, _, _, cx| {
            view.show_banner_with_tone(BannerTone::Info, disabled_reason.clone(), cx);
        }))),
    )
}

/// 渲染「编码倾向」三态分段胶囊按钮（自动 / 画质优先 / 低延迟）。
fn encode_preference_pill(
    id: &'static str,
    pref: EncodePreference,
    active: EncodePreference,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    apple_segment_item(
        id,
        pref.label(),
        pref == active,
        false,
        theme,
        cx.listener(move |view, _, _, cx| {
            view.clarity_policy.encode_preference = pref;
            view.show_banner_with_tone(
                BannerTone::Info,
                format!("编码倾向已切换为「{}」", pref.label()),
                cx,
            );
        }),
    )
}

/// 渲染本地 AMD FidelityFX CAS 对比度自适应锐化三态分段项（关 / 轻度 / 清晰）。
fn sharpness_pill(
    id: &'static str,
    mode: SharpnessMode,
    active: SharpnessMode,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    apple_segment_item(
        id,
        mode.label(),
        mode == active,
        false,
        theme,
        cx.listener(move |view, _, _, cx| {
            view.sharpness_mode = mode;
            view.bridge.set_sharpness_mode(mode);
            view.show_banner_with_tone(
                BannerTone::Info,
                match mode {
                    SharpnessMode::Off => "已关闭本地画面锐化（原始像素直出）",
                    SharpnessMode::Subtle => "已开启轻度 CAS 画面锐化（零光晕增强文字边缘）",
                    SharpnessMode::Crisp => "已开启清晰 CAS 画面锐化（增强缩放与 4:2:0 细字锐度）",
                },
                cx,
            );
        }),
    )
}

impl RemoteSessionView {
    /// 切换当前活跃显示器的「跟随本机缩放 (DPI)」策略：
    /// 开启且远端支持缩放切换时，立即将主控端本机缩放百分比同步至远端显示器。
    pub(crate) fn toggle_follow_local_dpi(
        &mut self,
        display_id: u16,
        is_virtual: bool,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        set_follow_local_dpi(&mut self.clarity_policy, is_virtual, enabled);
        if enabled && self.feature_capability(SessionFeature::DisplayScaleSwitch).enabled {
            let local_pct = resolve_local_dpi_scale_percent(self.window_scale_factor);
            self.apply_remote_display_scale(display_id, local_pct, cx);
        } else {
            self.show_banner_with_tone(
                BannerTone::Info,
                if enabled {
                    "已开启跟随本机缩放 (DPI)"
                } else {
                    "已关闭跟随本机缩放 (DPI)"
                },
                cx,
            );
        }
    }
}
