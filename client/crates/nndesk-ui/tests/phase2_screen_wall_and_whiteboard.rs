//! Phase 2 UI 与协议回归测试：多机屏幕墙（2×2 / 3×3）、屏幕白板状态机、远程打印控制帧与链路算法切换。

use nndesk_application::{
    ControlMessage, FEAT_REMOTE_PRINT, FEAT_WHITEBOARD_ANNOTATION, WhiteboardEvent,
    WhiteboardPoint, WhiteboardToolKind,
};
use nndesk_domain::{LinkAlgorithmMode, UuEngineConfig};
use nndesk_ui::{console::screen_wall::ScreenWallGridMode, session::whiteboard::WhiteboardState};

#[test]
fn screen_wall_grid_modes_cover_2x2_and_3x3() {
    assert_eq!(ScreenWallGridMode::Grid2x2.cols(), 2);
    assert_eq!(ScreenWallGridMode::Grid2x2.capacity(), 4);
    assert_eq!(ScreenWallGridMode::Grid3x3.cols(), 3);
    assert_eq!(ScreenWallGridMode::Grid3x3.capacity(), 9);
}

#[test]
fn whiteboard_state_machine_and_feature_bits_work() {
    let mut wb = WhiteboardState::default();
    assert!(!wb.enabled);

    let enable_ev = wb.set_enabled(true);
    assert!(wb.enabled);
    assert_eq!(
        ControlMessage::WhiteboardEvent(enable_ev.clone()).required_feature_bit(),
        FEAT_WHITEBOARD_ANNOTATION
    );

    wb.tool = WhiteboardToolKind::Arrow;
    wb.begin_stroke(
        0,
        WhiteboardPoint {
            x_norm: 1000,
            y_norm: 2000,
        },
    );
    wb.append_point(WhiteboardPoint {
        x_norm: 5000,
        y_norm: 6000,
    });
    let stroke_ev = wb.finish_stroke().expect("stroke emitted");
    assert_eq!(wb.strokes.len(), 1);

    let mut peer_wb = WhiteboardState::default();
    peer_wb.apply_remote_event(enable_ev);
    peer_wb.apply_remote_event(stroke_ev);
    assert_eq!(peer_wb.strokes.len(), 1);
    assert_eq!(peer_wb.strokes[0].tool, WhiteboardToolKind::Arrow);

    let undo_ev = wb.undo(0).expect("undo");
    peer_wb.apply_remote_event(undo_ev);
    assert!(wb.strokes.is_empty());
    assert!(peer_wb.strokes.is_empty());

    let clear_ev = wb.clear(0);
    assert!(matches!(clear_ev, WhiteboardEvent::Clear { display_id: 0 }));

    let print_msg = ControlMessage::RemotePrintRequest {
        job_id: 99,
        file_name: "invoice.pdf".to_owned(),
        mime_type: "application/pdf".to_owned(),
        payload: vec![1, 2, 3, 4],
    };
    assert_eq!(print_msg.required_feature_bit(), FEAT_REMOTE_PRINT);
}

#[test]
fn link_algorithm_mode_toggles_without_erasing_sub_switches() {
    let mut cfg = UuEngineConfig::weak_net_qos();
    assert_eq!(cfg.effective_link_mode(), LinkAlgorithmMode::UuEnhanced);
    assert!(cfg.effective_adaptive_rs_fec());
    assert!(cfg.active_algorithm_count() > 0);

    // 切换至经典原生模式：立刻停用所有 UU 数据面算法，同时保留用户勾选的子项配置
    cfg.link_mode = LinkAlgorithmMode::Classic;
    assert_eq!(cfg.effective_link_mode(), LinkAlgorithmMode::Classic);
    assert!(!cfg.effective_adaptive_rs_fec());
    assert_eq!(cfg.active_algorithm_count(), 0);
    assert!(cfg.adaptive_rs_fec, "user toggle preference preserved");

    // 切回 UU 增强模式：所有先前配置瞬间恢复生效
    cfg.link_mode = LinkAlgorithmMode::UuEnhanced;
    assert!(cfg.effective_adaptive_rs_fec());
    assert!(cfg.active_algorithm_count() > 0);
}
