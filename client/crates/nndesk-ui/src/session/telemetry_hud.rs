//! 右下角鼠标穿透双列性能遥测浮窗（HUD）：nnDesk 原创紧凑磨砂双列卡片设计。
//!
//! 视觉与交互契约：
//! - 顶部状态条：链路状态色点 + `P2P 直连` / `P2P 局域网` / `加密中转` + 右对齐等宽计时 `HH:MM:SS`；
//! - 中部 `2×3` 紧凑等宽网格（弱化微标签 + 等宽清晰数值）：`帧率` / `码率` / `延迟` / `帧耗时` / `丢包` / `分辨率 · 编码`；
//! - 严禁附加任何鼠标事件监听，保证指针点击与滚轮完全穿透到底层远程桌面画布，零硬编码色值。
//!
//! @author kongweiguang

use std::collections::VecDeque;

use gpui_kit::{AnyElement, FontWeight, Hsla, div, prelude::*, px};
use nndesk_domain::{
    ChromaSubsampling, FecTierKind, P2pUpgradePhase, TelemetrySnapshot, TrafficShapingVerdict,
    TransportPathKind, VideoCodecKind,
};

use crate::{
    session::network_popover::{format_bandwidth_label, format_resolution_label},
    theme::ThemeTokens,
};

/// 单帧编码+解码处理总耗时告警等级，用于驱动 HUD 文字语义色。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameDelaySeverity {
    /// `<= 25.0 ms`（正常流畅区间）：高对比前景字。
    Normal,
    /// `> 25.0 ms && <= 50.0 ms`（编解码耗时偏高预警）：明亮琥珀黄。
    Warning,
    /// `> 50.0 ms`（明显编解码瓶颈或积压）：清晰亮红告警。
    Critical,
}

/// 根据端到端单帧编解码总耗时（毫秒）判定 HUD 告警等级。
pub fn classify_frame_delay_severity(frame_ms: f32) -> FrameDelaySeverity {
    if !frame_ms.is_finite() || frame_ms <= 25.0 {
        FrameDelaySeverity::Normal
    } else if frame_ms <= 50.0 {
        FrameDelaySeverity::Warning
    } else {
        FrameDelaySeverity::Critical
    }
}

/// 从 `TelemetrySnapshot` 提取真实单帧处理总耗时（毫秒）：
/// 优先汇总 `encode_ms + decode_ms`，若尚未上报细分项但存在 `e2e_est_ms > rtt_ms` 则采用差值兜底。
pub fn compute_frame_delay_ms(telemetry: &TelemetrySnapshot) -> f32 {
    let sum = telemetry.encode_ms.max(0.0) + telemetry.decode_ms.max(0.0);
    if sum > 0.0 {
        return sum;
    }
    if telemetry.e2e_est_ms > telemetry.rtt_ms {
        return (telemetry.e2e_est_ms - telemetry.rtt_ms) as f32;
    }
    0.0
}

/// 格式化 HUD 分辨率与编解码摘要（如 `3840×2160 (4K) · HEVC HW`、`2560×1440 (2K) · HEVC HW 4:4:4`）。
///
/// 设计原因：当被控端 `PeerCapabilitiesExt` 权威上报 `host_hw_encode` 与本地解码加速态不一致时，
/// 诚实标注 `SW/HW`（软编/硬解）或 `HW/SW`（硬编/软解），杜绝单侧降级却笼统显示 `HW` 隐藏降级态。
pub fn format_hud_resolution_summary(
    effective_res: (u32, u32),
    telemetry: &TelemetrySnapshot,
) -> String {
    let res_label = format_resolution_label(effective_res, telemetry);

    let codec = match telemetry.codec {
        Some(VideoCodecKind::Hevc) => "HEVC",
        Some(VideoCodecKind::Av1) => "AV1",
        Some(VideoCodecKind::H264) => "H.264",
        None => "AUTO",
    };
    let accel = match (telemetry.host_hw_encode, telemetry.hw_accelerated) {
        (Some(true) | None, true) => "HW",
        (Some(false) | None, false) => "SW",
        (Some(false), true) => "SW/HW",
        (Some(true), false) => "HW/SW",
    };
    if telemetry.chroma == Some(ChromaSubsampling::Yuv444) {
        format!("{res_label} · {codec} {accel} 4:4:4")
    } else {
        format!("{res_label} · {codec} {accel}")
    }
}

/// 判定当前视口与弹层状态下是否应渲染右下角性能遥测浮窗（HUD）：
/// - 用户关闭 HUD 时不渲染；
/// - 展开菜单且视口处于紧凑小窗尺寸（`< 680×460`）时自动避让隐藏，菜单收起立即恢复。
pub fn should_render_telemetry_hud(
    hud_visible: bool,
    has_open_overlay: bool,
    viewport_width: f32,
    viewport_height: f32,
) -> bool {
    if !hud_visible {
        return false;
    }
    if has_open_overlay && (viewport_width < 680.0 || viewport_height < 460.0) {
        return false;
    }
    true
}

/// 性能遥测浮窗（HUD）在标准高度视口中预留给右下角卡片的垂直净空（卡片高度 + 底边距 + 呼吸间距）。
pub const TELEMETRY_HUD_BOTTOM_RESERVE_PX: f32 = 144.0;

/// 主标签始终表示实际承载画面的路径，只有中继探测需要同行补充进度。
pub const fn format_hud_path_badge(
    path_kind: TransportPathKind,
    phase: P2pUpgradePhase,
) -> (&'static str, Option<&'static str>) {
    match (path_kind, phase) {
        (TransportPathKind::Relay, P2pUpgradePhase::Probing) => ("加密中转", Some("· 穿透中")),
        (TransportPathKind::Relay, _) => ("加密中转", None),
        (TransportPathKind::DirectLan, _) => ("P2P 局域网", None),
        (TransportPathKind::DirectWan, _) => ("P2P 直连", None),
        (TransportPathKind::Connecting, _) => ("连接中…", None),
    }
}

/// 遥测 HUD 实时波形心电图滚动窗口容量（28 格紧凑柱状波）。
pub const SPARKLINE_CAPACITY: usize = 28;

/// 会话级实时 RTT / FPS 滚动采样环形缓冲，用于驱动 HUD 底部心电图迷你波形条。
#[derive(Clone, Debug, Default)]
pub struct TelemetrySparklineHistory {
    pub rtt_samples: VecDeque<u32>,
    pub fps_samples: VecDeque<u32>,
}

impl TelemetrySparklineHistory {
    /// 追加一次最新遥测快照（超过容量时淘汰最旧采样，严格 O(1) 内存）。
    pub fn push(&mut self, rtt_ms: u32, fps: f32) {
        if self.rtt_samples.len() >= SPARKLINE_CAPACITY {
            self.rtt_samples.pop_front();
        }
        self.rtt_samples.push_back(rtt_ms);
        if self.fps_samples.len() >= SPARKLINE_CAPACITY {
            self.fps_samples.pop_front();
        }
        let fps_u = if fps.is_finite() && fps > 0.0 {
            fps.round() as u32
        } else {
            0
        };
        self.fps_samples.push_back(fps_u);
    }

    /// 清空历史样本（断线重建或切换会话时重置）。
    pub fn clear(&mut self) {
        self.rtt_samples.clear();
        self.fps_samples.clear();
    }

    /// 返回当前窗口内的最小 / 最大 RTT 摘要。
    pub fn rtt_min_max(&self) -> Option<(u32, u32)> {
        let first = *self.rtt_samples.front()?;
        let (mut lo, mut hi) = (first, first);
        for &v in &self.rtt_samples {
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        Some((lo, hi))
    }
}

/// 将单点 RTT 数值映射为柱状波像素高度（最低 2px 保证局域网 1ms 亦有清晰基线）。
pub fn sparkline_bar_height_px(val: u32, max_val: u32, max_px: f32) -> f32 {
    let denom = max_val.max(20) as f32;
    let ratio = (val as f32 / denom).clamp(0.0, 1.0);
    (2.0 + ratio * (max_px - 2.0)).clamp(2.0, max_px)
}

fn sparkline_rtt_color(rtt_ms: u32) -> Hsla {
    if rtt_ms <= 25 {
        Hsla {
            h: 0.40,
            s: 0.85,
            l: 0.56,
            a: 0.92,
        }
    } else if rtt_ms <= 60 {
        Hsla {
            h: 0.54,
            s: 0.94,
            l: 0.58,
            a: 0.92,
        }
    } else if rtt_ms <= 120 {
        Hsla {
            h: 0.11,
            s: 0.96,
            l: 0.58,
            a: 0.94,
        }
    } else {
        Hsla {
            h: 0.02,
            s: 0.92,
            l: 0.60,
            a: 0.96,
        }
    }
}

/// 渲染位于画布右下角的 nnDesk 原创紧凑磨砂双列性能遥测卡片（鼠标事件完全穿透）。
///
/// 始终稳固锚定在画布右下角（`right: 12px`, `bottom: 18px`），绝不因控制中心展开而漂移至屏幕中央。
pub fn render(
    elapsed_text: String,
    effective_res: (u32, u32),
    telemetry: &TelemetrySnapshot,
    theme: ThemeTokens,
) -> AnyElement {
    render_with_history(elapsed_text, effective_res, telemetry, None, theme)
}

/// 渲染携带实时 RTT 心电图迷你波形条的增强版性能遥测浮窗（鼠标事件完全穿透）。
pub fn render_with_history(
    elapsed_text: String,
    effective_res: (u32, u32),
    telemetry: &TelemetrySnapshot,
    history: Option<&TelemetrySparklineHistory>,
    theme: ThemeTokens,
) -> AnyElement {
    let (path_text, suffix) =
        format_hud_path_badge(telemetry.path_kind, telemetry.p2p_upgrade_phase);
    let path_color = match telemetry.path_kind {
        TransportPathKind::DirectLan | TransportPathKind::DirectWan => theme.hud_accent,
        TransportPathKind::Relay => theme.hud_warning,
        TransportPathKind::Connecting => theme.subtle,
    };

    let is_connecting = telemetry.path_kind == TransportPathKind::Connecting;
    let fps_text = if is_connecting {
        "--".to_owned()
    } else {
        format!("{:.0} fps", telemetry.fps.max(0.0))
    };
    let bitrate_text = if is_connecting {
        "--".to_owned()
    } else {
        format_bandwidth_label(telemetry.bitrate_kbps)
    };
    let rtt_text = if is_connecting {
        "--".to_owned()
    } else {
        format!("{} ms", telemetry.rtt_ms)
    };

    let frame_ms = compute_frame_delay_ms(telemetry);
    let frm_text = if is_connecting {
        "--".to_owned()
    } else {
        format!("{frame_ms:.1} ms")
    };
    let frm_color = if is_connecting {
        theme.hud_foreground
    } else {
        match classify_frame_delay_severity(frame_ms) {
            FrameDelaySeverity::Normal => theme.hud_foreground,
            FrameDelaySeverity::Warning => theme.hud_warning,
            FrameDelaySeverity::Critical => theme.hud_danger,
        }
    };

    let loss_pct = telemetry.packet_loss_pct.max(0.0);
    let loss_text = if is_connecting {
        "--".to_owned()
    } else {
        format!("{loss_pct:.1}%")
    };
    let loss_color = if is_connecting {
        theme.hud_foreground
    } else if loss_pct >= 5.0 {
        theme.hud_danger
    } else if loss_pct >= 2.0 {
        theme.hud_warning
    } else {
        theme.hud_foreground
    };

    let mode_text = if is_connecting {
        "--".to_owned()
    } else {
        format_hud_resolution_summary(effective_res, telemetry)
    };
    let label_color = theme.hud_foreground.opacity(0.62);

    let uu = &telemetry.uu_engine;
    let uu_strip = uu.enabled.then(|| {
        let score_tag = if uu.experience_score > 0 {
            format!("{}分", uu.experience_score)
        } else {
            format!("{}/12", uu.active_count)
        };
        let mode_badge = match uu.link_mode {
            nndesk_domain::LinkAlgorithmMode::FakeTcpStealth => {
                let mtu = if uu.fake_tcp_mtu > 0 {
                    uu.fake_tcp_mtu
                } else {
                    nndesk_domain::DEFAULT_FAKETCP_MTU
                };
                format!("Fake-TCP TLS1.3 · MTU {mtu}")
            }
            nndesk_domain::LinkAlgorithmMode::UuEnhanced => format!("FF 护航 {score_tag}"),
            nndesk_domain::LinkAlgorithmMode::Classic => format!("原生 {}/12", uu.active_count),
        };
        let mut parts = vec![mode_badge];
        if uu.fake_tcp_active && uu.fake_tcp_suppressed_conflicts > 0 {
            parts.push(format!("已避让{}冲突", uu.fake_tcp_suppressed_conflicts));
        }
        if uu.fec_recovered_packets > 0 {
            parts.push(format!("救回{}包", uu.fec_recovered_packets));
        } else if uu.raw_loss_pct_x10 > uu.residual_loss_pct_x10 && uu.raw_loss_pct_x10 > 0 {
            parts.push(format!(
                "丢包{:.1}%→{:.1}%",
                f32::from(uu.raw_loss_pct_x10) / 10.0,
                f32::from(uu.residual_loss_pct_x10) / 10.0
            ));
        }
        if uu.drop_window_lo > 0 && uu.drop_window_hi >= uu.drop_window_lo {
            parts.push(format!("绕黑洞[{}-{}B]", uu.drop_window_lo, uu.drop_window_hi));
        }
        if uu.ecmp_active_paths > 1 {
            parts.push(format!("ECMP {}路", uu.ecmp_active_paths));
        }
        if uu.alr_fast_probing {
            parts.push("ALR 2×".to_owned());
        } else if uu.alr_frozen {
            parts.push("ALR 冻结".to_owned());
        }
        if uu.shaping_verdict != TrafficShapingVerdict::Healthy {
            parts.push(uu.shaping_verdict.label().to_owned());
        }
        if uu.fec_tier != FecTierKind::Disabled {
            parts.push(format!("FEC:{}", uu.fec_tier.label()));
        }
        if let Some(score) = uu.selected_relay_score {
            parts.push(format!("R:{score}分"));
        }
        if let Some(port) = uu.active_qos_port {
            parts.push(format!("P:{port}"));
        }
        let strip_color = match uu.shaping_verdict {
            TrafficShapingVerdict::IspTrafficShaping => theme.hud_warning,
            TrafficShapingVerdict::NetworkCongestion => theme.hud_danger,
            TrafficShapingVerdict::Healthy => theme.hud_accent,
        };
        (parts.join(" · "), strip_color)
    });

    div()
        .id("session-telemetry-hud")
        .absolute()
        .right(px(12.0))
        .bottom(px(18.0))
        .w(px(296.0))
        .px(px(11.0))
        .py(px(8.0))
        .rounded(theme.radius_panel)
        .border_1()
        .border_color(theme.hud_border)
        .bg(theme.hud_surface)
        .text_color(theme.hud_foreground)
        .flex()
        .flex_col()
        .gap(px(5.0))
        // 顶部状态条：链路状态色点 + 路径标签 + 右对齐等宽计时
        .child(
            div()
                .pb(px(5.0))
                .border_b_1()
                .border_color(theme.hud_border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w(px(6.5))
                                .h(px(6.5))
                                .rounded_full()
                                .bg(path_color)
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(path_color)
                                .child(path_text),
                        )
                        .when_some(suffix, |row, suffix| {
                            row.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(label_color)
                                    .child(suffix),
                            )
                        }),
                )
                .child(
                    div()
                        .font_family(ThemeTokens::mono_font_family())
                        .text_size(px(11.0))
                        .text_color(theme.hud_foreground.opacity(0.88))
                        .child(elapsed_text),
                ),
        )
        // 中部 2×3 紧凑等宽网格
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(hud_metric_cell(
                    "帧率",
                    fps_text,
                    label_color,
                    theme.hud_foreground,
                ))
                .child(hud_metric_cell(
                    "码率",
                    bitrate_text,
                    label_color,
                    theme.hud_foreground,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(hud_metric_cell(
                    "延迟",
                    rtt_text,
                    label_color,
                    theme.hud_foreground,
                ))
                .child(hud_metric_cell("帧耗时", frm_text, label_color, frm_color)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(74.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(label_color)
                                .child("丢包"),
                        )
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(11.0))
                                .text_color(loss_color)
                                .child(loss_text),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_end()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(10.5))
                                .text_color(theme.hud_foreground.opacity(0.92))
                                .child(mode_text),
                        ),
                ),
        )
        .when_some(
            history.filter(|h| h.rtt_samples.len() >= 2),
            |card, hist| {
                let (lo, hi) = hist.rtt_min_max().unwrap_or((0, 20));
                let mut bars = div()
                    .flex()
                    .items_end()
                    .gap(px(2.0))
                    .h(px(16.0))
                    .flex_1()
                    .min_w_0();
                for &rtt in &hist.rtt_samples {
                    let h = sparkline_bar_height_px(rtt, hi, 15.0);
                    bars = bars.child(
                        div()
                            .flex_1()
                            .min_w(px(2.0))
                            .h(px(h))
                            .rounded(px(1.5))
                            .bg(sparkline_rtt_color(rtt)),
                    );
                }
                card.child(
                    div()
                        .pt(px(4.0))
                        .border_t_1()
                        .border_color(theme.hud_border)
                        .flex()
                        .items_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(9.5))
                                .text_color(theme.hud_foreground.opacity(0.68))
                                .child(format!("RTT {lo}–{hi}ms")),
                        )
                        .child(bars),
                )
            },
        )
        .when_some(uu_strip, |card, (text, color)| {
            card.child(
                div()
                    .pt(px(4.0))
                    .border_t_1()
                    .border_color(theme.hud_border)
                    .font_family(ThemeTokens::mono_font_family())
                    .text_size(px(10.0))
                    .text_color(color)
                    .truncate()
                    .child(text),
            )
        })
        .into_any_element()
}

/// 渲染双列遥测网格中的单个指标单元格（左弱化微标签 + 右等宽清晰数值）。
fn hud_metric_cell(
    label: &'static str,
    value: String,
    label_color: Hsla,
    value_color: Hsla,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(10.0))
                .text_color(label_color)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(ThemeTokens::mono_font_family())
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(value_color)
                .child(value),
        )
        .into_any_element()
}
