//! 远程会话「快捷宏工坊（Smart Macro Deck）」与实时连招录制器：
//! - 内置 8 组高频跨端系统连招（任务管理器 / 锁屏 / 桌面 / 资源管理器 / 截图 / 运行框 / 切窗 / 全选复制），
//!   全部通过 USB HID Usage Page 0x07 成对合成 `Pressed -> Released` 并附带 `ReleaseAllModifiers` 防卡键收口；
//! - 内置实时宏录制器（最多 16 步）：点击「录制新宏」后自动捕获发往远端的组合键序列，保存后一键按序重放（步间 55ms 节拍）。

use std::time::Duration;

use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, Keystroke, Modifiers, MouseButton, SharedString, Window,
    div, prelude::*, px,
};
use nndesk_application::{KeyState, ModifierFlags, ReliableInputEvent, hid};
use nndesk_domain::AccessMode;

use crate::{
    session::{
        RemoteSessionView,
        capabilities::BannerTone,
        input_bridge::{
            hid_to_wire_scancode, is_modifier_hid, resolve_key_name_to_hid, to_modifier_flags,
        },
        stage_fx::format_keystroke_badge,
    },
    theme::ThemeTokens,
};

/// 单个自定义宏最多允许录制的按键步骤数。
pub const MAX_RECORDED_MACRO_STEPS: usize = 16;
/// 多步宏重放时的步间间隔，确保远端操作系统顺序处理每组组合键。
pub const MACRO_STEP_INTERVAL: Duration = Duration::from_millis(55);

/// 单步可重放 USB HID 组合键定义。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroStep {
    pub hid_usage: u16,
    pub modifiers: Modifiers,
    pub label: String,
}

/// 一条完整的快捷宏（内置预设或用户录制）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MacroEntry {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub steps: Vec<MacroStep>,
    pub builtin: bool,
}

fn mods(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
    Modifiers {
        control,
        alt,
        shift,
        platform,
        function: false,
    }
}

/// 返回 8 组开箱即用的高频远控系统连招宏。
pub fn builtin_macros() -> Vec<MacroEntry> {
    vec![
        MacroEntry {
            id: "builtin-taskmgr".to_owned(),
            name: "任务管理器".to_owned(),
            summary: "Ctrl + Shift + Esc".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x29, // Escape
                modifiers: mods(true, false, true, false),
                label: "Ctrl + Shift + Esc".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-lock".to_owned(),
            name: "远端锁屏".to_owned(),
            summary: "Win + L".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x0F, // L
                modifiers: mods(false, false, false, true),
                label: "Win + L".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-desktop".to_owned(),
            name: "显示桌面".to_owned(),
            summary: "Win + D".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x07, // D
                modifiers: mods(false, false, false, true),
                label: "Win + D".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-explorer".to_owned(),
            name: "资源管理器".to_owned(),
            summary: "Win + E".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x08, // E
                modifiers: mods(false, false, false, true),
                label: "Win + E".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-snip".to_owned(),
            name: "远端截图工具".to_owned(),
            summary: "Win + Shift + S".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x16, // S
                modifiers: mods(false, false, true, true),
                label: "Win + Shift + S".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-run".to_owned(),
            name: "打开运行框".to_owned(),
            summary: "Win + R".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x15, // R
                modifiers: mods(false, false, false, true),
                label: "Win + R".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-alttab".to_owned(),
            name: "切换远端窗口".to_owned(),
            summary: "Alt + Tab".to_owned(),
            steps: vec![MacroStep {
                hid_usage: 0x2B, // Tab
                modifiers: mods(false, true, false, false),
                label: "Alt + Tab".to_owned(),
            }],
            builtin: true,
        },
        MacroEntry {
            id: "builtin-select-copy".to_owned(),
            name: "全选并复制".to_owned(),
            summary: "Ctrl+A → Ctrl+C".to_owned(),
            steps: vec![
                MacroStep {
                    hid_usage: 0x04, // A
                    modifiers: mods(true, false, false, false),
                    label: "Ctrl + A".to_owned(),
                },
                MacroStep {
                    hid_usage: 0x06, // C
                    modifiers: mods(true, false, false, false),
                    label: "Ctrl + C".to_owned(),
                },
            ],
            builtin: true,
        },
    ]
}

/// 将单步宏编译为严格成对的 USB HID 按下/抬起可靠事件序列（杜绝修饰键粘连）。
pub fn compile_macro_step_events(step: &MacroStep) -> Vec<ReliableInputEvent> {
    let mut events = Vec::with_capacity(10);
    let mut mod_hids: Vec<u16> = Vec::with_capacity(4);
    if step.modifiers.control {
        mod_hids.push(hid::usage::CONTROL_LEFT);
    }
    if step.modifiers.shift {
        mod_hids.push(hid::usage::SHIFT_LEFT);
    }
    if step.modifiers.alt {
        mod_hids.push(hid::usage::ALT_LEFT);
    }
    if step.modifiers.platform {
        mod_hids.push(0xE3);
    }
    let flags = to_modifier_flags(step.modifiers);

    for &mh in &mod_hids {
        events.push(ReliableInputEvent::Key {
            scancode: hid_to_wire_scancode(mh),
            hid_usage: Some(mh),
            state: KeyState::Pressed,
            modifiers: flags,
        });
    }
    let key_sc = hid_to_wire_scancode(step.hid_usage);
    events.push(ReliableInputEvent::Key {
        scancode: key_sc,
        hid_usage: Some(step.hid_usage),
        state: KeyState::Pressed,
        modifiers: flags,
    });
    events.push(ReliableInputEvent::Key {
        scancode: key_sc,
        hid_usage: Some(step.hid_usage),
        state: KeyState::Released,
        modifiers: flags,
    });
    for &mh in mod_hids.iter().rev() {
        events.push(ReliableInputEvent::Key {
            scancode: hid_to_wire_scancode(mh),
            hid_usage: Some(mh),
            state: KeyState::Released,
            modifiers: ModifierFlags::default(),
        });
    }
    events
}

/// 会话级快捷宏面板与实时录制器状态机。
#[derive(Clone, Debug, Default)]
pub struct MacroDeckState {
    pub open: bool,
    pub recording: bool,
    pub draft_steps: Vec<MacroStep>,
    pub custom_macros: Vec<MacroEntry>,
    next_custom_seq: u32,
}

impl MacroDeckState {
    /// 开始录制新宏（清空草稿缓冲并收起抽屉以便用户直接操控远端）。
    pub fn start_recording(&mut self) {
        self.open = false;
        self.recording = true;
        self.draft_steps.clear();
    }

    /// 捕获一次发往远端的按键事件；忽略单独的修饰键与超过上限的步骤。
    pub fn record_keystroke(&mut self, keystroke: &Keystroke) -> bool {
        if !self.recording || self.draft_steps.len() >= MAX_RECORDED_MACRO_STEPS {
            return false;
        }
        let Some(hid_usage) = resolve_key_name_to_hid(&keystroke.key) else {
            return false;
        };
        if is_modifier_hid(hid_usage) {
            return false;
        }
        let label = format_keystroke_badge(keystroke, false)
            .unwrap_or_else(|| keystroke.key.to_ascii_uppercase());
        self.draft_steps.push(MacroStep {
            hid_usage,
            modifiers: keystroke.modifiers,
            label,
        });
        true
    }

    /// 结束录制；若有有效步骤则生成新的自定义宏并加入列表。
    pub fn finish_recording(&mut self) -> Option<MacroEntry> {
        self.recording = false;
        if self.draft_steps.is_empty() {
            return None;
        }
        self.next_custom_seq = self.next_custom_seq.saturating_add(1);
        let steps = std::mem::take(&mut self.draft_steps);
        let summary = steps
            .iter()
            .take(3)
            .map(|s| s.label.as_str())
            .collect::<Vec<_>>()
            .join(" → ");
        let summary = if steps.len() > 3 {
            format!("{summary} …（共 {} 步）", steps.len())
        } else {
            summary
        };
        let entry = MacroEntry {
            id: format!("custom-macro-{}", self.next_custom_seq),
            name: format!("自定义连招 #{}", self.next_custom_seq),
            summary,
            steps,
            builtin: false,
        };
        self.custom_macros.push(entry.clone());
        Some(entry)
    }

    /// 删除指定自定义宏。
    pub fn remove_custom(&mut self, id: &str) -> bool {
        let before = self.custom_macros.len();
        self.custom_macros.retain(|m| m.id != id);
        self.custom_macros.len() != before
    }
}

impl RemoteSessionView {
    /// 打开或关闭快捷宏工坊面板（`Ctrl+Alt+J`）。
    pub(crate) fn toggle_macro_deck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.macro_deck.open {
            self.macro_deck.open = false;
            self.restore_canvas_capture_state(window, cx);
        } else {
            self.close_topbar_popovers();
            if self.control_center.open {
                self.control_center.close_menu();
                self.fullscreen_hud.set_menu_open(false);
            }
            if self.command_palette.open {
                self.command_palette.open = false;
            }
            self.release_input_guard(cx);
            self.reset_os_input_hooks();
            self.macro_deck.open = true;
            self.sync_local_cursor_visibility();
            cx.notify();
        }
    }

    /// 按序向远端重放指定快捷宏（带步间延迟与最终 `ReleaseAllModifiers` 防卡键收口）。
    pub(crate) fn trigger_macro_entry(
        &mut self,
        entry: MacroEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.macro_deck.open = false;
        self.restore_canvas_capture_state(window, cx);
        if !self.is_streaming() || self.snapshot.access_mode != AccessMode::FullControl {
            self.show_banner_with_tone(
                BannerTone::Info,
                "当前为观看模式或尚未建立远控画面，无法执行快捷宏",
                cx,
            );
            return;
        }
        let bridge = std::sync::Arc::clone(&self.bridge);
        let name = entry.name.clone();
        let steps = entry.steps;
        self.show_banner_with_tone(
            BannerTone::Success,
            format!("正在执行快捷宏「{name}」（{} 步）", steps.len()),
            cx,
        );
        cx.spawn(async move |_, cx| {
            for (idx, step) in steps.iter().enumerate() {
                if idx > 0 {
                    cx.background_executor().timer(MACRO_STEP_INTERVAL).await;
                }
                for ev in compile_macro_step_events(step) {
                    let _ = bridge.send_reliable_input(ev);
                }
            }
            let _ = bridge.send_reliable_input(ReliableInputEvent::ReleaseAllModifiers);
        })
        .detach();
    }
}

/// 渲染录制中的顶部红色脉冲胶囊（不遮挡远端画面，点击即保存宏）。
pub(crate) fn render_macro_recording_pill(
    view: &RemoteSessionView,
    cx: &mut Context<RemoteSessionView>,
) -> Option<AnyElement> {
    if !view.macro_deck.recording {
        return None;
    }
    let count = view.macro_deck.draft_steps.len();
    let label = format!("🔴 录制快捷宏中 ({count}/{MAX_RECORDED_MACRO_STEPS} 步)");
    Some(
        div()
            .id("macro-recording-pill")
            .absolute()
            .top(px(10.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(999.0))
                    .bg(Hsla {
                        h: 0.0,
                        s: 0.72,
                        l: 0.16,
                        a: 0.90,
                    })
                    .border_1()
                    .border_color(Hsla {
                        h: 0.0,
                        s: 0.92,
                        l: 0.58,
                        a: 0.92,
                    })
                    .text_size(px(11.0))
                    .text_color(Hsla::white())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(label)),
                    )
                    .child(
                        div()
                            .id("macro-recording-save")
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(Hsla {
                                h: 0.38,
                                s: 0.75,
                                l: 0.42,
                                a: 0.95,
                            })
                            .font_weight(FontWeight::SEMIBOLD)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, window, cx| {
                                    if let Some(saved) = view.macro_deck.finish_recording() {
                                        view.show_banner_with_tone(
                                            BannerTone::Success,
                                            format!(
                                                "已保存「{}」（{}）",
                                                saved.name, saved.summary
                                            ),
                                            cx,
                                        );
                                        view.toggle_macro_deck(window, cx);
                                    } else {
                                        view.show_banner_note("未录到按键步骤，已取消录制", cx);
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .child("⏹ 保存宏"),
                    ),
            )
            .into_any_element(),
    )
}

/// 渲染居中快捷宏工坊弹窗。
pub(crate) fn render_macro_deck_modal(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let presets = builtin_macros();
    let custom = &view.macro_deck.custom_macros;

    let mut preset_grid = div().flex().flex_wrap().gap(px(8.0));
    for entry in presets {
        let e_clone = entry.clone();
        preset_grid = preset_grid.child(
            div()
                .id(SharedString::from(entry.id.clone()))
                .cursor_pointer()
                .w(px(156.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(9.0))
                .bg(theme.surface_subtle)
                .border_1()
                .border_color(theme.border)
                .hover(|s| s.bg(theme.hover).border_color(theme.accent))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        view.trigger_macro_entry(e_clone.clone(), window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .text_size(theme.text_xs)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(SharedString::from(entry.name)),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.muted)
                        .child(SharedString::from(entry.summary)),
                ),
        );
    }

    let mut custom_section = div().flex().flex_col().gap(px(6.0));
    if custom.is_empty() {
        custom_section = custom_section.child(
            div()
                .px(px(10.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .bg(theme.surface_subtle)
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child("尚未录制自定义连招：点右上「🔴 录制新宏」，在远端敲一组快捷键即可一键保存重放。"),
        );
    } else {
        for entry in custom {
            let e_run = entry.clone();
            let id_del = entry.id.clone();
            custom_section = custom_section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(theme.surface_subtle)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .id(SharedString::from(format!("run-{}", entry.id)))
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    view.trigger_macro_entry(e_run.clone(), window, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .text_size(theme.text_xs)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(SharedString::from(entry.name.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme.muted)
                                    .child(SharedString::from(entry.summary.clone())),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("del-{}", entry.id)))
                            .cursor_pointer()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(theme.surface)
                            .text_size(px(10.0))
                            .text_color(theme.muted)
                            .hover(|s| s.bg(theme.danger).text_color(Hsla::white()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, _, cx| {
                                    view.macro_deck.remove_custom(&id_del);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                            .child("删除"),
                    ),
            );
        }
    }

    div()
        .id("macro-deck-backdrop")
        .absolute()
        .inset_0()
        .bg(Hsla {
            h: 0.62,
            s: 0.30,
            l: 0.04,
            a: 0.44,
        })
        .flex()
        .items_center()
        .justify_center()
        .px(px(16.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, window, cx| {
                view.macro_deck.open = false;
                view.restore_canvas_capture_state(window, cx);
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .id("macro-deck-card")
                .w(px(536.0))
                .max_w_full()
                .max_h(px(540.0))
                .overflow_y_scroll()
                .rounded(px(14.0))
                .bg(theme.popup_surface)
                .border_1()
                .border_color(theme.border_strong)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(14.0))
                        .py(px(10.0))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(theme.text_sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("⚡ FullDesk 快捷宏工坊（Ctrl+Alt+J）"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("macro-deck-start-record")
                                        .cursor_pointer()
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(Hsla {
                                            h: 0.0,
                                            s: 0.80,
                                            l: 0.50,
                                            a: 0.90,
                                        })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(Hsla::white())
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|view, _, window, cx| {
                                                view.macro_deck.start_recording();
                                                view.restore_canvas_capture_state(window, cx);
                                                view.show_banner_note(
                                                    "开始录制快捷宏：请直接向远端敲击快捷键，完成后点顶部「保存宏」",
                                                    cx,
                                                );
                                                cx.stop_propagation();
                                                cx.notify();
                                            }),
                                        )
                                        .child("🔴 录制新宏"),
                                )
                                .child(
                                    div()
                                        .id("macro-deck-close")
                                        .cursor_pointer()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(theme.surface_subtle)
                                        .text_size(px(11.0))
                                        .text_color(theme.muted)
                                        .hover(|s| s.bg(theme.hover).text_color(theme.foreground))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|view, _, window, cx| {
                                                view.macro_deck.open = false;
                                                view.restore_canvas_capture_state(window, cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Esc 关闭"),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .p(px(14.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .child("常用系统连招（点击立即向远端发送）"),
                                )
                                .child(preset_grid),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .child("已录制的自定义连招"),
                                )
                                .child(custom_section),
                        ),
                ),
        )
        .into_any_element()
}
