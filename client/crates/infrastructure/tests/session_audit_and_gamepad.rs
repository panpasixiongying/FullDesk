use nndesk_domain::McpControlLevel;
use nndesk_infrastructure::{
    HumanPauseTracker, SessionAuditLog, ViGemInjector, VirtualGamepadHub, VirtualGamepadReport,
    infer_print_mime_type, verify_audit_log_chain,
};

#[test]
fn session_audit_log_hash_chain_detects_tampering() {
    let dir = std::env::temp_dir().join(format!("nndesk-audit-test-{}", uuid::Uuid::new_v4()));
    let path = dir.join("session_audit.jsonl");
    let log = SessionAuditLog::open(path.clone());
    let e1 = log
        .record("sess-1", "alice", "remote_print", "invoice.pdf")
        .expect("record 1");
    let e2 = log
        .record("sess-1", "alice", "power_action", "lock_screen")
        .expect("record 2");
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 2);
    assert_eq!(e2.prev_hash, e1.entry_hash);
    assert_eq!(verify_audit_log_chain(&path).expect("valid chain"), 2);

    // 篡改日志内容应被哈希链立刻检出
    let content = std::fs::read_to_string(&path).expect("read");
    let tampered = content.replace("invoice.pdf", "secret.pdf");
    std::fs::write(&path, tampered).expect("write tampered");
    assert!(verify_audit_log_chain(&path).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn human_pause_tracker_auto_pauses_on_operate_activity() {
    let tracker = HumanPauseTracker::new();
    // View 只读模式下不误触发暂停
    tracker.record_human_activity();
    assert!(!tracker.is_paused());

    // 人工授出 Operate 后，任意人类键鼠活动立即触发动鼠即停熔断
    tracker.set_authorized_mode(McpControlLevel::Operate);
    tracker.record_human_activity();
    assert!(tracker.is_paused());
    assert!(tracker.last_human_input_ms() > 0);

    // 仅人工恢复可解冻
    tracker.human_resume();
    assert!(!tracker.is_paused());
}

#[test]
fn gamepad_hub_and_vigem_injector_graceful_and_mime_inference() {
    let mut hub = VirtualGamepadHub::new();
    let mut injector = ViGemInjector::new();
    let r1 = VirtualGamepadReport {
        seq: 10,
        controller_index: 0,
        buttons: 0x1000,
        left_trigger: 128,
        right_trigger: 0,
        thumb_lx: 5000,
        thumb_ly: -5000,
        thumb_rx: 0,
        thumb_ry: 0,
    };
    assert!(hub.submit(r1));
    // 落后序号报文被静默过滤
    let stale = VirtualGamepadReport { seq: 9, ..r1 };
    assert!(!hub.submit(stale));
    // 无驱动环境下 apply 绝不崩溃，断线 reset_all 归零所有槽位
    let _ = injector.apply(r1);
    hub.reset_all();
    injector.reset_all();
    assert!(hub.slot(0).is_none());

    assert_eq!(infer_print_mime_type("doc.PDF"), "application/pdf");
    assert_eq!(infer_print_mime_type("shot.png"), "image/png");
    assert_eq!(infer_print_mime_type("photo.jpeg"), "image/jpeg");
    assert_eq!(infer_print_mime_type("note.txt"), "text/plain");
}
