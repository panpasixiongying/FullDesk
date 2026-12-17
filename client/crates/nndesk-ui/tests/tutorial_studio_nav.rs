//! 图文教程工作室（对标 ToDesk 录制→AI 生成→四格式导出）UI 桥接与导航回归测试。
//!
//! @author kongweiguang

use nndesk_domain::{TutorialExportFormat, TutorialRecordingState};
use nndesk_ui::{
    InMemoryUiBridge, UiAppBridge,
    console::{ConsoleNav, actions::clear_transient_overlays_for_nav},
    fork::TutorialAnnotateTool,
};

#[test]
fn console_nav_supports_tutorial_studio_and_clears_overlays() {
    let nav = ConsoleNav::TutorialStudio;
    assert_ne!(nav, ConsoleNav::QuickAssist);
    assert_ne!(nav, ConsoleNav::Settings);

    let mut active_modal: Option<&str> = Some("rename");
    let mut modal_open = true;
    let mut menu_open = true;
    let mut device_popover = true;
    clear_transient_overlays_for_nav(
        &mut active_modal,
        &mut modal_open,
        &mut menu_open,
        &mut device_popover,
    );
    assert!(active_modal.is_none());
    assert!(!modal_open);
    assert!(!menu_open);
    assert!(!device_popover);
}

#[test]
fn in_memory_bridge_exposes_safe_tutorial_defaults() {
    let bridge = InMemoryUiBridge::demo();
    let snap = bridge.tutorial_studio_snapshot();
    assert_eq!(snap.recording_state, TutorialRecordingState::Idle);
    assert!(snap.active_tutorial.is_none());
    assert!(snap.saved_tutorials.is_empty());

    assert!(bridge.tutorial_start_recording(None).is_err());
    assert!(bridge.tutorial_capture_manual_step(Some("说明")).is_err());
    assert!(
        bridge
            .tutorial_update_step_text(uuid::Uuid::nil(), "标题", "说明")
            .is_err()
    );
    assert!(
        bridge
            .tutorial_export(TutorialExportFormat::WordDocx)
            .is_err()
    );
    assert!(bridge.tutorial_reveal_export("C:/temp/x.docx").is_err());
    assert!(
        bridge
            .tutorial_step_screenshot_png(uuid::Uuid::nil(), "step_001.png")
            .is_none()
    );
    assert!(bridge.fork_bridge().is_none());
    assert_eq!(TutorialAnnotateTool::ALL.len(), 4);
    for tool in TutorialAnnotateTool::ALL {
        assert!(!tool.label().is_empty());
        assert!(!tool.short_tip().is_empty());
    }
}
