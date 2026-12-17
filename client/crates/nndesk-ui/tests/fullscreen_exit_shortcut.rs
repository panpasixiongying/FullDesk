//! 可配置全屏退出/切换快捷键（双击 Esc / 单击 Esc / F11 / 仅 Ctrl+Alt+F）状态机与偏好默认值测试。

use std::time::{Duration, Instant};

use nndesk_ui::{
    FULLSCREEN_ESC_DOUBLE_TAP_WINDOW, FullscreenExitShortcut, FullscreenShortcutDecision,
    UiExtraPreferences, evaluate_fullscreen_shortcut,
};

#[test]
fn default_preferences_enable_esc_double_tap_fullscreen_exit() {
    let prefs = UiExtraPreferences::default();
    assert_eq!(
        prefs.fullscreen_exit_shortcut,
        FullscreenExitShortcut::EscDoubleTap
    );
    assert_eq!(
        prefs.fullscreen_exit_shortcut.shortcut_badge(false),
        "双击 Esc / Ctrl+Alt+F"
    );
    assert_eq!(
        prefs.fullscreen_exit_shortcut.shortcut_badge(true),
        "双击 Esc / ⌃⌥F"
    );
}

#[test]
fn fullscreen_exit_shortcut_string_roundtrip_and_fallback() {
    for mode in FullscreenExitShortcut::ALL {
        assert_eq!(FullscreenExitShortcut::from_str_lossy(mode.as_str()), mode);
    }
    assert_eq!(
        FullscreenExitShortcut::from_str_lossy("esc"),
        FullscreenExitShortcut::EscSingle
    );
    assert_eq!(
        FullscreenExitShortcut::from_str_lossy("unknown_value"),
        FullscreenExitShortcut::EscDoubleTap
    );
}

#[test]
fn esc_double_tap_exits_only_on_rapid_second_tap_in_fullscreen() {
    let t0 = Instant::now();
    let mut last_tap = None;

    // 窗口模式下按 Esc 永不触发退出，也不写入连击锚点
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscDoubleTap,
            "escape",
            false,
            false,
            false,
            t0,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
    assert!(last_tap.is_none());

    // 全屏态第 1 次按 Esc：透传远端，同时记录锚点
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscDoubleTap,
            "escape",
            false,
            true,
            false,
            t0,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
    assert_eq!(last_tap, Some(t0));

    // 按住重复触发 (is_held = true) 不得误判为双击
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscDoubleTap,
            "escape",
            false,
            true,
            true,
            t0 + Duration::from_millis(80),
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );

    // 450ms 窗口内第 2 次按 Esc：立即退出全屏并清零锚点
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscDoubleTap,
            "escape",
            false,
            true,
            false,
            t0 + Duration::from_millis(220),
            &mut last_tap,
        ),
        FullscreenShortcutDecision::ExitFullscreen
    );
    assert!(last_tap.is_none());

    // 超过 450ms 后再次按 Esc 应重新计为第 1 次点击
    let t1 = t0 + Duration::from_secs(2);
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscDoubleTap,
            "esc",
            false,
            true,
            false,
            t1,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
    let t2 = t1 + FULLSCREEN_ESC_DOUBLE_TAP_WINDOW + Duration::from_millis(50);
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscDoubleTap,
            "esc",
            false,
            true,
            false,
            t2,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
    assert_eq!(last_tap, Some(t2));
}

#[test]
fn esc_single_f11_and_ctrl_alt_f_only_modes_behave_precisely() {
    let now = Instant::now();
    let mut last_tap = None;

    // EscSingle：全屏单击退出，窗口态不触发，带修饰键不触发
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscSingle,
            "escape",
            false,
            true,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::ExitFullscreen
    );
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscSingle,
            "escape",
            true,
            true,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::EscSingle,
            "escape",
            false,
            false,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );

    // F11：窗口态与全屏态均可一键切换，带修饰键不触发
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::F11,
            "f11",
            false,
            false,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::ToggleFullscreen
    );
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::F11,
            "f11",
            false,
            true,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::ToggleFullscreen
    );
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::F11,
            "f11",
            true,
            true,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );

    // CtrlAltFOnly：Esc 与 F11 全部透传远端
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::CtrlAltFOnly,
            "escape",
            false,
            true,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
    assert_eq!(
        evaluate_fullscreen_shortcut(
            FullscreenExitShortcut::CtrlAltFOnly,
            "f11",
            false,
            true,
            false,
            now,
            &mut last_tap,
        ),
        FullscreenShortcutDecision::None
    );
}
