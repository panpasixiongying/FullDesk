//! FullDesk「灵感工坊」舞台演示特效（聚光灯 / 激光笔 / 点击波纹 / 隐私脱敏按键弹幕 / 像素准星 / 光学滤镜）
//! 与全局模糊命令面板（`Ctrl+Alt+K`）外置回归测试。

use std::time::{Duration, Instant};

use gpui_kit::{Keystroke, Modifiers};
use nndesk_domain::DeviceOs;
use nndesk_ui::session::{
    command_palette::{PALETTE_COMMANDS, PaletteCommandId, filter_palette_commands},
    input_bridge::{InputBridge, LocalShortcutAction, format_shortcut_for_os},
    stage_fx::{
        CLICK_RIPPLE_TTL, ClickButtonKind, KEYSTROKE_HUD_TTL, LASER_TRAIL_TTL, LaserColor,
        MAX_LASER_TRAIL_POINTS, SpotlightRadius, StageFxState, VisualLensMode,
        format_keystroke_badge,
    },
};

fn keystroke(key: &str, control: bool, alt: bool, shift: bool, platform: bool) -> Keystroke {
    Keystroke {
        modifiers: Modifiers {
            control,
            alt,
            shift,
            platform,
            function: false,
        },
        key: key.to_owned(),
        key_char: None,
    }
}

/// 验证聚光灯档位轮转、激光笔采样去重/上限与 TTL 自动消散、点击波纹分色上限及一键重置。
#[test]
fn stage_fx_laser_ripples_and_spotlight_lifecycle() {
    let mut fx = StageFxState::default();
    assert!(!fx.has_any_active());
    assert!(!fx.has_live_animations());

    assert_eq!(fx.spotlight_radius, SpotlightRadius::Medium);
    fx.spotlight_radius = fx.spotlight_radius.cycle();
    assert_eq!(fx.spotlight_radius, SpotlightRadius::Wide);
    fx.spotlight_radius = fx.spotlight_radius.cycle();
    assert_eq!(fx.spotlight_radius, SpotlightRadius::Compact);

    assert_eq!(fx.laser_color, LaserColor::ElectricCyan);
    assert_eq!(fx.laser_color.cycle(), LaserColor::SolarGold);
    assert_eq!(fx.laser_color.cycle().cycle(), LaserColor::LavaOrange);

    let t0 = Instant::now();
    fx.laser_enabled = true;
    fx.click_ripples_enabled = true;
    assert!(fx.has_any_active());

    // 连续推送 40 个拉开的激光笔点，必须严格受限于 MAX_LASER_TRAIL_POINTS。
    for i in 0..40 {
        assert!(fx.on_pointer_move((i * 12) as f32, (i * 8) as f32, t0));
    }
    assert_eq!(fx.laser_trail.len(), MAX_LASER_TRAIL_POINTS);

    // 推送 16 个点击波纹，必须受限于 12 并发上限并记录按键类型。
    for i in 0..16 {
        let btn = match i % 3 {
            0 => ClickButtonKind::Left,
            1 => ClickButtonKind::Right,
            _ => ClickButtonKind::Middle,
        };
        assert!(fx.on_mouse_click(100.0 + i as f32, 200.0, btn, t0));
    }
    assert_eq!(fx.ripples.len(), 12);
    assert!(fx.has_live_animations());

    // 超过 CLICK_RIPPLE_TTL 后波纹清空，激光笔仍在有效期内。
    let t_mid = t0 + CLICK_RIPPLE_TTL + Duration::from_millis(10);
    assert!(fx.prune_expired(t_mid));
    assert!(fx.ripples.is_empty());
    assert!(!fx.laser_trail.is_empty());

    // 超过 LASER_TRAIL_TTL 后激光笔完全消散，动画循环可自动休眠。
    let t_end = t0 + LASER_TRAIL_TTL + Duration::from_millis(10);
    assert!(!fx.prune_expired(t_end));
    assert!(fx.laser_trail.is_empty());

    fx.visual_lens = VisualLensMode::NightWarm;
    fx.pixel_loupe_enabled = true;
    fx.reset_all();
    assert!(!fx.has_any_active());
    assert_eq!(fx.visual_lens, VisualLensMode::Standard);
}

/// 验证实时按键弹幕隐私护栏：默认过滤普通字母打字（防密码泄露），放行组合快捷键与特殊功能键。
#[test]
fn keystroke_hud_respects_privacy_filter_and_ttl() {
    let plain_a = keystroke("a", false, false, false, false);
    assert_eq!(format_keystroke_badge(&plain_a, true), None);
    assert_eq!(format_keystroke_badge(&plain_a, false).as_deref(), Some("A"));

    let mod_only = keystroke("Control", true, false, false, false);
    assert_eq!(format_keystroke_badge(&mod_only, false), None);

    let combo = keystroke("p", true, false, true, false);
    assert_eq!(
        format_keystroke_badge(&combo, true).as_deref(),
        Some("Ctrl + Shift + P")
    );

    let esc = keystroke("Escape", false, false, false, false);
    assert_eq!(format_keystroke_badge(&esc, true).as_deref(), Some("Esc"));

    let f5 = keystroke("f5", false, false, false, false);
    assert_eq!(format_keystroke_badge(&f5, true).as_deref(), Some("F5"));

    let mut fx = StageFxState::default();
    fx.keystroke_hud_enabled = true;
    fx.keystroke_shortcuts_only = true;
    let t0 = Instant::now();
    assert!(!fx.on_keystroke(&plain_a, t0));
    assert!(fx.on_keystroke(&combo, t0));
    assert_eq!(fx.keystrokes.len(), 1);
    assert!(!fx.prune_expired(t0 + KEYSTROKE_HUD_TTL + Duration::from_millis(10)));
    assert!(fx.keystrokes.is_empty());
}

/// 验证命令面板模糊检索支持中文、英文、拼音首字母与多词组合查询。
#[test]
fn command_palette_fuzzy_search_matches_chinese_english_and_pinyin() {
    assert_eq!(filter_palette_commands("").len(), PALETTE_COMMANDS.len());

    let spot = filter_palette_commands("jgd");
    assert!(spot.iter().any(|c| c.id == PaletteCommandId::ToggleSpotlight));

    let laser = filter_palette_commands("jiguang");
    assert!(laser.iter().any(|c| c.id == PaletteCommandId::ToggleLaserPointer));

    let warm = filter_palette_commands("画布 暖光");
    assert_eq!(warm.len(), 1);
    assert_eq!(warm[0].id, PaletteCommandId::VisualLensNightWarm);

    let wb = filter_palette_commands("bb");
    assert!(wb.iter().any(|c| c.id == PaletteCommandId::ToggleWhiteboard));

    let term = filter_palette_commands("zhongduan");
    assert!(term.iter().any(|c| c.id == PaletteCommandId::OpenRemoteTerminal));

    assert!(filter_palette_commands("definitely_not_a_real_command_xyz").is_empty());
}

/// 验证新增的 `Ctrl+Alt+K/S/L` 快捷键在跨平台 HID 映射与文案格式化中准确生效。
#[test]
fn new_stage_fx_and_palette_shortcuts_resolve_cleanly() {
    assert_eq!(
        InputBridge::match_local_shortcut(&keystroke("k", true, true, false, false)),
        Some(LocalShortcutAction::ToggleCommandPalette)
    );
    assert_eq!(
        InputBridge::match_local_shortcut(&keystroke("s", true, true, false, false)),
        Some(LocalShortcutAction::ToggleSpotlight)
    );
    assert_eq!(
        InputBridge::match_local_shortcut(&keystroke("l", true, true, false, false)),
        Some(LocalShortcutAction::ToggleLaserPointer)
    );
    assert_eq!(
        format_shortcut_for_os(LocalShortcutAction::ToggleCommandPalette, DeviceOs::Windows),
        "Ctrl+Alt+K"
    );
    assert_eq!(
        format_shortcut_for_os(LocalShortcutAction::ToggleCommandPalette, DeviceOs::MacOs),
        "⌃⌥K"
    );
    assert_eq!(
        format_shortcut_for_os(LocalShortcutAction::ToggleSpotlight, DeviceOs::MacOs),
        "⌃⌥S"
    );
    assert_eq!(
        format_shortcut_for_os(LocalShortcutAction::ToggleLaserPointer, DeviceOs::Windows),
        "Ctrl+Alt+L"
    );
}

/// 验证演示/专注倒计时状态机与快捷键速查表分组完整性。
#[test]
fn demo_timer_and_shortcut_cheatsheet_behave_accurately() {
    use nndesk_ui::session::shortcut_cheatsheet::{
        DemoTimerState, build_shortcut_cheatsheet_groups,
    };

    let mut timer = DemoTimerState::default();
    let t0 = Instant::now();
    assert!(!timer.is_active());
    assert_eq!(timer.format_mm_ss(t0), None);

    timer.start_minutes(5, t0);
    assert!(timer.is_active());
    assert_eq!(timer.remaining_secs(t0), Some(300));
    assert_eq!(timer.format_mm_ss(t0).as_deref(), Some("05:00"));
    assert!(!timer.is_urgent(t0));

    let t_urgent = t0 + Duration::from_secs(245);
    assert_eq!(timer.remaining_secs(t_urgent), Some(55));
    assert!(timer.is_urgent(t_urgent));
    assert!(!timer.is_expired(t_urgent));

    let t_done = t0 + Duration::from_secs(305);
    assert!(timer.is_expired(t_done));
    assert_eq!(timer.format_mm_ss(t_done).as_deref(), Some("00:00"));

    timer.extend_minutes(5, t_done);
    assert_eq!(timer.remaining_secs(t_done), Some(300));
    timer.stop();
    assert!(!timer.is_active());

    let win_groups = build_shortcut_cheatsheet_groups(DeviceOs::Windows);
    let mac_groups = build_shortcut_cheatsheet_groups(DeviceOs::MacOs);
    assert_eq!(win_groups.len(), 3);
    assert_eq!(mac_groups.len(), 3);
    assert!(win_groups[0].1.iter().any(|(_, k)| *k == "Ctrl+Alt+K"));
    assert!(mac_groups[0].1.iter().any(|(_, k)| *k == "⌃⌥K"));
    assert!(win_groups[0].1.iter().any(|(_, k)| *k == "Ctrl+Alt+J"));
}

/// 验证快捷宏工坊内置连招、对称防卡键 HID 编译、实时录制与上限保护，以及遥测心电图环形缓冲与激光笔微插值。
#[test]
fn macro_deck_recording_compilation_and_sparkline_history() {
    use nndesk_application::{KeyState, ReliableInputEvent};
    use nndesk_ui::session::{
        macro_deck::{
            MAX_RECORDED_MACRO_STEPS, MacroDeckState, builtin_macros, compile_macro_step_events,
        },
        telemetry_hud::{
            SPARKLINE_CAPACITY, TelemetrySparklineHistory, sparkline_bar_height_px,
        },
    };

    assert_eq!(
        InputBridge::match_local_shortcut(&keystroke("j", true, true, false, false)),
        Some(LocalShortcutAction::ToggleMacroDeck)
    );
    assert_eq!(
        format_shortcut_for_os(LocalShortcutAction::ToggleMacroDeck, DeviceOs::MacOs),
        "⌃⌥J"
    );

    let presets = builtin_macros();
    assert_eq!(presets.len(), 8);
    // 验证 Ctrl+Shift+Esc 编译出严格对称的 3 修饰键/主键 Pressed + 3 Released（共 6 事件）。
    let events = compile_macro_step_events(&presets[0].steps[0]);
    assert_eq!(events.len(), 6);
    let pressed = events
        .iter()
        .filter(|e| matches!(e, ReliableInputEvent::Key { state: KeyState::Pressed, .. }))
        .count();
    let released = events
        .iter()
        .filter(|e| matches!(e, ReliableInputEvent::Key { state: KeyState::Released, .. }))
        .count();
    assert_eq!(pressed, released);

    let mut deck = MacroDeckState::default();
    deck.start_recording();
    // 单独修饰键必须被忽略。
    assert!(!deck.record_keystroke(&keystroke("Control", true, false, false, false)));
    for _ in 0..(MAX_RECORDED_MACRO_STEPS + 5) {
        deck.record_keystroke(&keystroke("c", true, false, false, false));
    }
    assert_eq!(deck.draft_steps.len(), MAX_RECORDED_MACRO_STEPS);
    let saved = deck.finish_recording().expect("must save recorded macro");
    assert_eq!(saved.steps.len(), MAX_RECORDED_MACRO_STEPS);
    assert_eq!(deck.custom_macros.len(), 1);
    assert!(deck.remove_custom(&saved.id));
    assert!(deck.custom_macros.is_empty());

    // 激光笔高速长距离移动自动微插值。
    let mut fx = StageFxState::default();
    fx.laser_enabled = true;
    let t0 = Instant::now();
    assert!(fx.on_pointer_move(10.0, 10.0, t0));
    assert!(fx.on_pointer_move(110.0, 10.0, t0));
    assert!(
        fx.laser_trail.len() >= 4,
        "高速扫动 100px 应自动插入中间点形成连贯霓虹光带"
    );

    // 遥测心电图环形缓冲与柱高映射验证。
    let mut hist = TelemetrySparklineHistory::default();
    for i in 0..(SPARKLINE_CAPACITY + 10) {
        hist.push((i as u32) * 3 + 5, 60.0);
    }
    assert_eq!(hist.rtt_samples.len(), SPARKLINE_CAPACITY);
    let (lo, hi) = hist.rtt_min_max().expect("non-empty history");
    assert!(hi > lo);
    assert!(sparkline_bar_height_px(0, hi, 15.0) >= 2.0);
    assert!(sparkline_bar_height_px(hi * 2, hi, 15.0) <= 15.0);
}
