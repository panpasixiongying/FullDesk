//! P2-7：Linux / macOS 跨平台对等后端（透明白板 SVG 矢量输出、AT-SPI/AXUIElement 语义树解析、Linux uinput 手柄映射）回归测试。

use nndesk_application::{WhiteboardEvent, WhiteboardPoint, WhiteboardToolKind};
use nndesk_infrastructure::{
    VirtualGamepadReport, WhiteboardOverlayModel, classify_unix_a11y_role,
    parse_unix_ui_tree_lines, plan_linux_uinput_events, render_whiteboard_svg_snapshot,
};

#[test]
fn whiteboard_svg_snapshot_serializes_enabled_strokes_and_clears_when_disabled() {
    let mut model = WhiteboardOverlayModel::default();
    model.apply(WhiteboardEvent::Stroke {
        stroke_id: 1,
        display_id: 0,
        tool: WhiteboardToolKind::Pen,
        color_argb: 0xFFFF_3B30,
        width_px: 4,
        points: vec![
            WhiteboardPoint {
                x_norm: 1000,
                y_norm: 2000,
            },
            WhiteboardPoint {
                x_norm: 5000,
                y_norm: 5000,
            },
        ],
    });
    let svg = render_whiteboard_svg_snapshot(&model, 1920, 1080);
    assert!(svg.contains("<polyline"));
    assert!(svg.contains("rgb(255,59,48)"));
    assert!(svg.contains("192.0,216.0 960.0,540.0"));

    model.apply(WhiteboardEvent::SetEnabled { enabled: false });
    let empty_svg = render_whiteboard_svg_snapshot(&model, 1920, 1080);
    assert!(!empty_svg.contains("<polyline"));
}

#[test]
fn unix_accessibility_parser_normalizes_macos_ax_and_linux_atspi_nodes() {
    assert_eq!(classify_unix_a11y_role("AXButton"), "button");
    assert_eq!(classify_unix_a11y_role("AXTextField"), "textbox");
    assert_eq!(classify_unix_a11y_role("push-button"), "button");
    assert_eq!(classify_unix_a11y_role("page-tab"), "tab");

    let raw = "\
AXButton|确定|100|200|80|32
AXTextField|搜索框|200|50|300|28
BAD_LINE_MISSING_FIELDS
AXStaticText|零宽无效|0|0|0|10
push-button|取消|200|200|80|32";
    let nodes = parse_unix_ui_tree_lines(raw, 2);
    assert_eq!(
        nodes.len(),
        2,
        "应严格按 max_nodes=2 截断并跳过畸形与零尺寸节点"
    );
    assert_eq!(nodes[0].role, "button");
    assert_eq!(nodes[0].name, "确定");
    assert_eq!((nodes[0].center_x, nodes[0].center_y), (140, 216));
    assert_eq!(nodes[1].role, "textbox");
    assert_eq!(nodes[1].name, "搜索框");
}

#[test]
fn linux_uinput_event_planner_maps_buttons_dpad_sticks_triggers_and_syn_report() {
    let report = VirtualGamepadReport {
        seq: 7,
        controller_index: 0,
        buttons: 0x1000 | 0x0008, // A + DPad Right
        left_trigger: 128,
        right_trigger: 255,
        thumb_lx: 16000,
        thumb_ly: -12000,
        thumb_rx: -8000,
        thumb_ry: 4000,
    };
    let events = plan_linux_uinput_events(&report);
    // 10 buttons + 2 hat + 4 stick + 2 trigger + 1 SYN_REPORT = 19 events
    assert_eq!(events.len(), 19);
    // BTN_SOUTH (304) pressed = 1
    assert!(
        events
            .iter()
            .any(|e| e.event_type == 1 && e.code == 304 && e.value == 1)
    );
    // ABS_HAT0X (16) = +1 (Right)
    assert!(
        events
            .iter()
            .any(|e| e.event_type == 3 && e.code == 16 && e.value == 1)
    );
    // ABS_RZ (5) = 255
    assert!(
        events
            .iter()
            .any(|e| e.event_type == 3 && e.code == 5 && e.value == 255)
    );
    // Last event must be EV_SYN / SYN_REPORT
    let last = events.last().expect("syn report");
    assert_eq!((last.event_type, last.code, last.value), (0, 0, 0));
}
