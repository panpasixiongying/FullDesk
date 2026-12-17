//! 多机屏幕墙监控视图（2×2 4 机 / 3×3 9 机同屏运维监控，借鉴 KuKu-Remote 屏幕墙交互）：
//! - 在同一控制台窗口内同时展示 4 台或 9 台远端主机的实时状态画面槽位；
//! - 支持 2×2 ↔ 3×3 网格一键切换、仅看在线过滤、多页翻页；
//! - 点击任意设备卡片即刻发起全屏远程控制，并支持快捷“仅观看”与“免 SSH 远程终端”直达。

use std::sync::Arc;

use gpui_kit::{
    AnyElement, Context, FontWeight, Image, ImageFormat, ObjectFit, SharedString, assets::IconName,
    component::Icon, div, img, prelude::*, px,
};
use nndesk_domain::{AccessMode, Device, DeviceId, DeviceStatus};

use crate::{
    console::{ConsoleNav, MainConsoleView},
    theme::{
        ThemeTokens,
        ui_surface::{os_badge, status_dot},
    },
};

/// 刷新「多机屏幕墙」活跃会话缩略图缓存（仅在后台轮询或主动点击「刷新画面」时调用，
/// 严禁在 `render()` 热路径内同步 PNG 编码或重建 `Arc<Image>` 导致鼠标移动/悬停时卡顿闪屏）。
pub(crate) fn refresh_thumbnail_cache(view: &mut MainConsoleView) -> bool {
    let mut changed = false;
    let active_ids: std::collections::HashSet<DeviceId> = view
        .active_session_counts
        .iter()
        .filter_map(|(&id, &count)| (count > 0).then_some(id))
        .collect();
    let before_len = view.screen_wall_thumbs.len();
    view.screen_wall_thumbs
        .retain(|id, _| active_ids.contains(id));
    if view.screen_wall_thumbs.len() != before_len {
        changed = true;
    }
    for dev_id in active_ids {
        let Some(bytes) = view.bridge.device_live_thumbnail_png(&dev_id) else {
            if view.screen_wall_thumbs.remove(&dev_id).is_some() {
                changed = true;
            }
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let image = Image::from_bytes(ImageFormat::Png, bytes);
        let img_id = image.id();
        let unchanged = view
            .screen_wall_thumbs
            .get(&dev_id)
            .is_some_and(|(cached_id, _)| *cached_id == img_id);
        if !unchanged {
            view.screen_wall_thumbs
                .insert(dev_id, (img_id, Arc::new(image)));
            changed = true;
        }
    }
    changed
}

/// 屏幕墙网格布局规格（2×2 = 4 机 / 3×3 = 9 机）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ScreenWallGridMode {
    #[default]
    Grid2x2,
    Grid3x3,
}

impl ScreenWallGridMode {
    pub const fn cols(self) -> usize {
        match self {
            Self::Grid2x2 => 2,
            Self::Grid3x3 => 3,
        }
    }

    pub const fn rows(self) -> usize {
        self.cols()
    }

    pub const fn capacity(self) -> usize {
        self.cols() * self.rows()
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Grid2x2 => "2×2（4机）",
            Self::Grid3x3 => "3×3（9机）",
        }
    }
}

/// 渲染多机屏幕墙监控主内容区。
pub fn render(
    view: &MainConsoleView,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let local_endpoint = &view.node_status.endpoint_id;
    let mut devices: Vec<&Device> = view
        .devices
        .iter()
        .filter(|d| &d.endpoint_id != local_endpoint)
        .filter(|d| !view.screen_wall_online_only || d.status == DeviceStatus::Online)
        .collect();
    // 在线设备优先排前，便于运维一眼聚焦可操作主机。
    devices.sort_by_key(|d| (d.status != DeviceStatus::Online, d.name.to_lowercase()));

    let mode = view.screen_wall_mode;
    let cap = mode.capacity();
    let total_pages = devices.len().div_ceil(cap).max(1);
    let page = view.screen_wall_page.min(total_pages.saturating_sub(1));
    let start = page * cap;
    let slice: Vec<Option<&Device>> = (0..cap)
        .map(|slot| devices.get(start + slot).copied())
        .collect();
    let visible_ids: Vec<DeviceId> = slice.iter().flatten().map(|d| d.id).collect();

    let total_fleet = view
        .devices
        .iter()
        .filter(|d| &d.endpoint_id != local_endpoint)
        .count();
    let online_total = view
        .devices
        .iter()
        .filter(|d| &d.endpoint_id != local_endpoint && d.status == DeviceStatus::Online)
        .count();
    let active_sessions_total: usize = view.active_session_counts.values().copied().sum();
    let engine_label = view.settings_draft.uu_engine.effective_link_mode().label();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .pb(px(12.0))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(theme.text_heading)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(Icon::new(IconName::MonitorPlay).size(px(17.0)))
                        .child("多机屏幕墙监控"),
                )
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .text_color(theme.muted)
                        .child(format!(
                            "当前在线 {online_total} 台 · {} · 点击任意画面立即进入全屏控制",
                            mode.label()
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(wall_toggle_btn(
                    "screen-wall-mode-2x2",
                    ScreenWallGridMode::Grid2x2.label(),
                    mode == ScreenWallGridMode::Grid2x2,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.screen_wall_mode = ScreenWallGridMode::Grid2x2;
                        view.screen_wall_page = 0;
                        cx.notify();
                    }),
                ))
                .child(wall_toggle_btn(
                    "screen-wall-mode-3x3",
                    ScreenWallGridMode::Grid3x3.label(),
                    mode == ScreenWallGridMode::Grid3x3,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.screen_wall_mode = ScreenWallGridMode::Grid3x3;
                        view.screen_wall_page = 0;
                        cx.notify();
                    }),
                ))
                .child(wall_toggle_btn(
                    "screen-wall-filter-online",
                    if view.screen_wall_online_only {
                        "仅在线：开"
                    } else {
                        "全部设备"
                    },
                    view.screen_wall_online_only,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.screen_wall_online_only = !view.screen_wall_online_only;
                        view.screen_wall_page = 0;
                        cx.notify();
                    }),
                ))
                .child(wall_toggle_btn(
                    "screen-wall-refresh-thumbs",
                    "刷新画面",
                    false,
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        view.bridge
                            .request_screen_wall_thumbnails(visible_ids.clone());
                        refresh_thumbnail_cache(view);
                        cx.notify();
                    }),
                ))
                .when(total_pages > 1, |bar| {
                    bar.child(wall_toggle_btn(
                        "screen-wall-prev-page",
                        "上一页",
                        false,
                        theme,
                        cx.listener(|view, _, _, cx| {
                            view.screen_wall_page = view.screen_wall_page.saturating_sub(1);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .px(px(6.0))
                            .font_family(ThemeTokens::mono_font_family())
                            .text_size(theme.text_xs)
                            .text_color(theme.muted)
                            .child(format!("{}/{total_pages}", page + 1)),
                    )
                    .child(wall_toggle_btn(
                        "screen-wall-next-page",
                        "下一页",
                        false,
                        theme,
                        cx.listener(move |view, _, _, cx| {
                            if view.screen_wall_page + 1 < total_pages {
                                view.screen_wall_page += 1;
                                cx.notify();
                            }
                        }),
                    ))
                }),
        );

    let mut grid = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pt(px(12.0));
    let cols = mode.cols();
    for r in 0..mode.rows() {
        let mut row = div().flex_1().min_h_0().flex().flex_row().gap(px(10.0));
        for c in 0..cols {
            let idx = r * cols + c;
            let slot_dev = slice[idx];
            row = row.child(render_wall_slot(view, idx, slot_dev, theme, cx));
        }
        grid = grid.child(row);
    }

    // 运维舰队状态总览条（100% 不透明次级表面，无整行悬停重绘，兼顾信息密度与防闪屏）。
    let fleet_summary_bar = div()
        .mt(px(10.0))
        .px(px(12.0))
        .py(px(8.0))
        .rounded(theme.radius_ctrl)
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(fleet_metric_chip(
                    "在线设备",
                    format!("{online_total} / {total_fleet}"),
                    online_total > 0,
                    theme,
                ))
                .child(fleet_metric_chip(
                    "活跃远控",
                    format!("{active_sessions_total} 路"),
                    active_sessions_total > 0,
                    theme,
                ))
                .child(fleet_metric_chip(
                    "链路引擎",
                    engine_label.to_owned(),
                    false,
                    theme,
                )),
        )
        .child(wall_toggle_btn(
            "screen-wall-quick-connect",
            "+ 快速连接新主机",
            false,
            theme,
            cx.listener(|view, _, _, cx| {
                view.select_nav(ConsoleNav::QuickAssist, cx);
            }),
        ));

    div()
        .id("console-screen-wall")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .p(px(18.0))
        .flex()
        .flex_col()
        .bg(theme.background)
        .child(header)
        .child(fleet_summary_bar)
        .child(grid)
        .into_any_element()
}

fn render_wall_slot(
    view: &MainConsoleView,
    slot_idx: usize,
    device: Option<&Device>,
    theme: ThemeTokens,
    cx: &mut Context<MainConsoleView>,
) -> AnyElement {
    let Some(dev) = device else {
        // 空槽位使用 100% 不透明次级表面且不在整块大区域上挂载 `.hover(...)`：
        // 避免鼠标在 4/9 宫格间滑过时高频触发整窗重绘与 Windows D3D11 DirectComposition 闪烁。
        return div()
            .id(SharedString::from(format!("screen-wall-empty-{slot_idx}")))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(theme.radius_panel)
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_subtle)
            .cursor_pointer()
            .on_click(cx.listener(|view, _, _, cx| {
                view.select_nav(ConsoleNav::QuickAssist, cx);
            }))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .child(
                Icon::new(IconName::Plus)
                    .size(px(18.0))
                    .text_color(theme.subtle),
            )
            .child(
                div()
                    .text_size(theme.text_xs)
                    .text_color(theme.subtle)
                    .child(format!("槽位 #{} · 点击添加或快速连接", slot_idx + 1)),
            )
            .into_any_element();
    };

    let dev_id = dev.id;
    let online = dev.status == DeviceStatus::Online;
    let active_sessions = view
        .active_session_counts
        .get(&dev_id)
        .copied()
        .unwrap_or(0);
    let live_stats = if active_sessions > 0 {
        view.bridge.device_live_preview_stats(&dev_id)
    } else {
        None
    };
    let live_thumb = view
        .screen_wall_thumbs
        .get(&dev_id)
        .map(|(_, img)| Arc::clone(img));
    let link_mode_label = view.settings_draft.uu_engine.effective_link_mode().label();
    let short_ep = dev.endpoint_id.short_label();
    let name = SharedString::from(dev.name.clone());
    let live_metric_line = live_stats.map(|(w, h, fps_x10, rtt_ms)| {
        format!("{w}×{h} · {:.1} fps · {rtt_ms} ms", fps_x10 as f32 / 10.0)
    });
    // 监控画布采用 100% 不透明深色表面（与设备详情 Hero 画布一致）并对齐顶部圆角，
    // 彻底消除半透明 `hud_surface` + `.hover(opacity(0.92))` 在鼠标划过时引发的大面积灰白跳变与闪屏。
    let canvas_bg = if online {
        theme.hero_canvas_bg
    } else {
        theme.hero_canvas_offline_bg
    };
    let badge_bg = if online {
        theme.success_pill_bg
    } else {
        theme.hero_canvas_offline_bg
    };

    div()
        .id(SharedString::from(format!("screen-wall-tile-{dev_id}")))
        .flex_1()
        .min_w_0()
        .min_h_0()
        .rounded(theme.radius_panel)
        .when(active_sessions > 0, |tile| {
            tile.border_2().border_color(theme.accent)
        })
        .when(active_sessions == 0, |tile| {
            tile.border_1().border_color(theme.border)
        })
        .bg(theme.surface)
        .overflow_hidden()
        .flex()
        .flex_col()
        // 中央监控画布区域：点击即刻进入全屏远控
        .child(
            div()
                .id(SharedString::from(format!("screen-wall-open-{dev_id}")))
                .flex_1()
                .min_h_0()
                .relative()
                .rounded_t(theme.radius_panel)
                .cursor_pointer()
                .bg(canvas_bg)
                .on_click(cx.listener(move |view, _, _, cx| {
                    let profile = view.settings_draft.default_profile.clone();
                    view.launch_device_session(dev_id, AccessMode::FullControl, profile, None, cx);
                }))
                .p(px(10.0))
                .flex()
                .flex_col()
                .justify_between()
                .when_some(live_thumb.clone(), |canvas, preview| {
                    canvas.child(
                        div().absolute().inset_0().overflow_hidden().child(
                            img(preview)
                                .w_full()
                                .h_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                    )
                })
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(badge_bg)
                                .border_1()
                                .border_color(if online {
                                    theme.success
                                } else {
                                    theme.border_strong
                                })
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if online {
                                    theme.success_dot
                                } else {
                                    theme.subtle
                                })
                                .child(if active_sessions > 0 {
                                    format!("实时控制中 ({active_sessions})")
                                } else if online {
                                    "在线就绪 · 点击秒控".to_owned()
                                } else {
                                    "设备离线".to_owned()
                                }),
                        )
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(10.0))
                                .text_color(theme.subtle)
                                .child(link_mode_label),
                        ),
                )
                .child(if live_thumb.is_some() {
                    div().relative().flex().justify_end().child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme.hero_canvas_bg)
                            .font_family(ThemeTokens::mono_font_family())
                            .text_size(px(10.0))
                            .text_color(theme.hud_foreground)
                            .child(live_metric_line.unwrap_or(short_ep)),
                    )
                } else {
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .child(os_badge(theme, dev.os, online))
                        .child(
                            div()
                                .font_family(ThemeTokens::mono_font_family())
                                .text_size(px(10.5))
                                .text_color(theme.subtle)
                                .child(live_metric_line.unwrap_or(short_ep)),
                        )
                }),
        )
        // 底部设备信息与快捷操作栏
        .child(
            div()
                .px(px(10.0))
                .py(px(7.0))
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(status_dot(theme, online))
                        .child(
                            div()
                                .truncate()
                                .text_size(theme.text_xs)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(name),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .child(tile_mini_btn_accent(
                            SharedString::from(format!("wall-ctrl-{dev_id}")),
                            "控制",
                            theme,
                            cx.listener(move |view, _, _, cx| {
                                let profile = view.settings_draft.default_profile.clone();
                                view.launch_device_session(
                                    dev_id,
                                    AccessMode::FullControl,
                                    profile,
                                    None,
                                    cx,
                                );
                            }),
                        ))
                        .child(tile_mini_btn(
                            SharedString::from(format!("wall-view-{dev_id}")),
                            "观看",
                            theme,
                            cx.listener(move |view, _, _, cx| {
                                let profile = view.settings_draft.default_profile.clone();
                                view.launch_device_session(
                                    dev_id,
                                    AccessMode::ViewOnly,
                                    profile,
                                    None,
                                    cx,
                                );
                            }),
                        ))
                        .child(tile_mini_btn(
                            SharedString::from(format!("wall-term-{dev_id}")),
                            "终端",
                            theme,
                            cx.listener(move |view, _, _, cx| {
                                view.open_terminal_for(dev_id, cx);
                            }),
                        ))
                        .child(tile_mini_btn(
                            SharedString::from(format!("wall-files-{dev_id}")),
                            "文件",
                            theme,
                            cx.listener(move |view, _, _, cx| {
                                view.open_file_transfer_for(dev_id, cx);
                            }),
                        )),
                ),
        )
        .into_any_element()
}

fn wall_toggle_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(4.0))
        .rounded(theme.radius_ctrl)
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        .bg(if active { theme.accent } else { theme.surface })
        .text_size(theme.text_xs)
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active {
            theme.primary_foreground
        } else {
            theme.foreground
        })
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

fn tile_mini_btn_accent(
    id: SharedString,
    label: &'static str,
    theme: ThemeTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(theme.accent)
        .bg(theme.accent)
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.primary_foreground)
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

fn fleet_metric_chip(
    label: &'static str,
    value: String,
    highlight: bool,
    theme: ThemeTokens,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .text_size(theme.text_xs)
                .text_color(theme.muted)
                .child(label),
        )
        .child(
            div()
                .font_family(ThemeTokens::mono_font_family())
                .text_size(theme.text_xs)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if highlight {
                    theme.accent
                } else {
                    theme.foreground
                })
                .child(value),
        )
        .into_any_element()
}

fn tile_mini_btn(
    id: SharedString,
    label: &'static str,
    theme: ThemeTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .hover(move |s| s.bg(theme.hover))
        .text_size(px(10.5))
        .text_color(theme.muted)
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
        .into_any_element()
}
