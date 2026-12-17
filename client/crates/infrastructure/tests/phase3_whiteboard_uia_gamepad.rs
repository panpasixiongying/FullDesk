//! 被控端透明白板模型、Win32 无障碍语义树、PNG 缩略图编码与 ViGEmBus 虚拟手柄接收器集成测试。

use nndesk_application::{WhiteboardEvent, WhiteboardPoint, WhiteboardToolKind};
use nndesk_infrastructure::{
    VirtualGamepadHub, VirtualGamepadReport, WhiteboardOverlayModel, classify_win32_control_role,
    encode_pixels_to_thumbnail_png, inspect_foreground_ui_tree, probe_vigem_driver_status,
};

#[test]
fn host_whiteboard_overlay_model_tracks_strokes_undo_and_clear() {
    let mut model = WhiteboardOverlayModel::default();
    assert!(!model.should_show_window());

    model.apply(WhiteboardEvent::Stroke {
        stroke_id: 1,
        display_id: 0,
        tool: WhiteboardToolKind::Arrow,
        color_argb: 0xFFFF_3B30,
        width_px: 4,
        points: vec![
            WhiteboardPoint {
                x_norm: 1000,
                y_norm: 1000,
            },
            WhiteboardPoint {
                x_norm: 5000,
                y_norm: 4000,
            },
        ],
    });
    assert!(model.should_show_window());
    assert_eq!(model.strokes.len(), 1);

    model.apply(WhiteboardEvent::Undo { display_id: 0 });
    assert!(!model.should_show_window());
}

#[test]
fn vigem_gamepad_hub_rejects_stale_seq_and_resets_cleanly() {
    let status = probe_vigem_driver_status();
    assert!(!status.detail.is_empty());

    let mut hub = VirtualGamepadHub::new();
    let r1 = VirtualGamepadReport {
        seq: 10,
        controller_index: 0,
        buttons: 0x1000,
        left_trigger: 128,
        right_trigger: 255,
        thumb_lx: 12_000,
        thumb_ly: -8_000,
        thumb_rx: 0,
        thumb_ry: 0,
    };
    assert!(hub.submit(r1));
    // 迟到的旧 seq=9 报文必须丢弃
    assert!(!hub.submit(VirtualGamepadReport { seq: 9, ..r1 }));
    assert_eq!(hub.slot(0), Some(r1));

    hub.reset_all();
    assert_eq!(hub.slot(0), None);
}

#[test]
fn uia_tree_classifier_live_probe_and_thumbnail_png_work() {
    assert_eq!(classify_win32_control_role("Button"), "button");
    assert_eq!(classify_win32_control_role("Edit"), "textbox");
    assert_eq!(
        classify_win32_control_role("Chrome_RenderWidgetHostHWND"),
        "webview"
    );

    let (_title, sw, sh, _nodes) = inspect_foreground_ui_tree(32);
    assert!(sw >= 1 && sh >= 1);

    let bgra = vec![0x80u8; 320 * 180 * 4];
    let (tw, th, png) =
        encode_pixels_to_thumbnail_png(&bgra, 320, 180, true, 160).expect("encode png");
    assert_eq!((tw, th), (160, 90));
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
}
