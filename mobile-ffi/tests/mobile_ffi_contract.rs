use fulldesk_mobile_ffi::{
    MobileEngine,
    hid_map::{android_keycode_to_hid_usage, named_key_to_hid_usage},
    parse_mobile_target_text,
};
use nndesk_application::ports::transport::PeerAddress;
use nndesk_domain::{DeviceOs, EndpointIdentity};
use nndesk_transport::build_share_ticket;

#[test]
fn maps_android_keycodes_and_virtual_gaming_names_to_hid_usages() {
    // WASD + Space + Shift + Escape + Enter + F5
    assert_eq!(android_keycode_to_hid_usage(51), Some(0x1A)); // W
    assert_eq!(android_keycode_to_hid_usage(29), Some(0x04)); // A
    assert_eq!(android_keycode_to_hid_usage(47), Some(0x16)); // S
    assert_eq!(android_keycode_to_hid_usage(32), Some(0x07)); // D
    assert_eq!(android_keycode_to_hid_usage(62), Some(0x2C)); // SPACE
    assert_eq!(android_keycode_to_hid_usage(59), Some(0xE1)); // SHIFT_LEFT
    assert_eq!(android_keycode_to_hid_usage(111), Some(0x29)); // ESCAPE

    assert_eq!(named_key_to_hid_usage("w"), Some(0x1A));
    assert_eq!(named_key_to_hid_usage("SHIFT"), Some(0xE1));
    assert_eq!(named_key_to_hid_usage("SPACE"), Some(0x2C));
    assert_eq!(named_key_to_hid_usage("F5"), Some(0x3E));
    assert_eq!(named_key_to_hid_usage("unknown_key"), None);
}

#[test]
fn extracts_share_ticket_and_pin_from_multiline_wechat_message() {
    let ep_id =
        EndpointIdentity::parse("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
            .expect("valid hex endpoint id");
    let peer = PeerAddress {
        endpoint_id: ep_id.clone(),
        direct_addrs: vec!["192.168.1.50:4433".to_owned()],
        relay_url: Some("https://relay.example.com".to_owned()),
    };
    let ticket = build_share_ticket(peer, Some("My-Gaming-PC".to_owned()), Some(DeviceOs::Windows))
        .expect("encode share ticket");

    let pasted = format!(
        "【FullDesk 满血远控】\n协助票据：{ticket}\n临时验证码：842916\n请打开 FullDesk 手机端一键连接"
    );
    let (addr, parsed) = parse_mobile_target_text(&pasted).expect("parse pasted share message");
    assert_eq!(addr.endpoint_id, ep_id);
    assert_eq!(parsed.device_name.as_deref(), Some("My-Gaming-PC"));
    assert_eq!(parsed.extracted_pin.as_deref(), Some("842916"));
    assert_eq!(parsed.direct_addr_count, 1);
}

#[test]
fn mobile_engine_initializes_reports_idle_stats_and_version() {
    let engine = MobileEngine::new().expect("create mobile engine");
    let stats = engine.stats_snapshot();
    assert_eq!(stats.phase, "idle");
    assert!(!stats.connected);
    assert!(MobileEngine::version_string().contains("FullDesk"));
    engine.disconnect();
}
