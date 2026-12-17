//! 纯 Rust 洁净室 Fake-TCP + TLS 1.3 隐蔽伪装承载模块集成测试。

use std::net::Ipv4Addr;

use nndesk_domain::TlsFingerprintPreset;
use nndesk_transport::{
    FakeTcpPacket, FakeTcpPhase, FakeTcpSession, ReplayWindow128, TCP_FLAG_RST, Tls13StealthCodec,
    rfc1071_checksum, tcp_ipv4_checksum, tcp_seq_lt,
};

#[test]
fn faketcp_ipv4_checksum_and_three_way_handshake_with_rst_window_guard() {
    let client_ip = Ipv4Addr::new(192, 168, 10, 5);
    let server_ip = Ipv4Addr::new(203, 0, 113, 42);

    // 故意选择接近 u32::MAX 的 ISN 以验证 RFC 1982 回绕语义
    let isn_c = u32::MAX - 2;
    let isn_s = u32::MAX - 5;
    assert!(tcp_seq_lt(u32::MAX - 2, 1));

    let mut client = FakeTcpSession::new(client_ip, 52001, server_ip, 443, isn_c);
    let mut server = FakeTcpSession::new(server_ip, 443, client_ip, 52001, isn_s);

    // 1. Client -> SYN
    let syn = client.start_handshake();
    assert_eq!(client.phase, FakeTcpPhase::SynSent);
    let syn_wire = syn.encode_ipv4();
    let decoded_syn = FakeTcpPacket::decode_ipv4(&syn_wire, true).expect("SYN 校验和与解析应通过");
    assert_eq!(decoded_syn.seq, isn_c);
    assert_eq!(decoded_syn.src_port, 52001);
    assert_eq!(decoded_syn.dst_port, 443);

    // 破坏校验和应被立即拒绝
    let mut corrupted = syn_wire.clone();
    corrupted[25] ^= 0xff;
    assert!(FakeTcpPacket::decode_ipv4(&corrupted, true).is_err());
    assert_eq!(rfc1071_checksum(&[0x00, 0x01, 0xf2, 0x03]), 0x0dfb);
    assert_eq!(tcp_ipv4_checksum(client_ip, server_ip, &syn_wire[20..]), 0);

    // 2. Server -> SYN-ACK
    let syn_ack = server
        .accept_syn(&decoded_syn)
        .expect("服务端应接受合法 SYN");
    assert_eq!(server.phase, FakeTcpPhase::SynReceived);
    let decoded_sa =
        FakeTcpPacket::decode_ipv4(&syn_ack.encode_ipv4(), true).expect("SYN-ACK 解析通过");

    // 3. Client -> ACK（支持 1-RTT 捎带首包）
    let ack = client
        .complete_client_handshake(&decoded_sa, Vec::new())
        .expect("客户端应完成三次握手");
    assert_eq!(client.phase, FakeTcpPhase::Established);
    server
        .complete_server_handshake(&ack)
        .expect("服务端应完成三次握手");
    assert_eq!(server.phase, FakeTcpPhase::Established);

    // 4. Data packet + Keepalive
    let data_pkt = client
        .build_data_packet(b"hello-faketcp".to_vec())
        .expect("Established 态应允许发包");
    let decoded_data =
        FakeTcpPacket::decode_ipv4(&data_pkt.encode_ipv4(), true).expect("数据包编码/解码通过");
    assert!(
        server
            .on_inbound(&decoded_data)
            .expect("入站数据包处理成功")
    );
    let ka = client.build_keepalive();
    assert!(ka.payload.is_empty());

    // 5. 窗口外伪造 RST 必须被静默忽略，维持 Established
    let forged_rst = FakeTcpPacket {
        src_ip: client_ip,
        dst_ip: server_ip,
        src_port: 52001,
        dst_port: 443,
        seq: server.rcv_nxt.wrapping_add(100_000),
        ack: 0,
        flags: TCP_FLAG_RST,
        window: 0,
        payload: Vec::new(),
    };
    assert!(
        server
            .on_inbound(&forged_rst)
            .expect("窗口外伪造 RST 不应报错")
    );
    assert_eq!(server.phase, FakeTcpPhase::Established);

    // 6. 窗口内合法 RST 正常关闭会话
    let valid_rst = FakeTcpPacket {
        seq: server.rcv_nxt,
        ..forged_rst
    };
    assert!(
        !server
            .on_inbound(&valid_rst)
            .expect("窗口内 RST 正常返回 false")
    );
    assert_eq!(server.phase, FakeTcpPhase::Closed);
}

#[test]
fn tls13_stealth_client_hello_fingerprints_auth_and_appdata_replay_protection() {
    let psk = b"enterprise-nndesk-faketcp-psk-2026";
    let isn_c = 0x1122_3344;
    let isn_s = 0x5566_7788;
    let sni = "www.microsoft.com";
    let random = [0x5Au8; 32];
    let allowed = vec!["www.microsoft.com".to_owned(), "cdn.example.com".to_owned()];

    // 三种浏览器 TLS 1.3 指纹扩展顺序不同，但均可通过服务端认证
    let mut records = Vec::new();
    for preset in [
        TlsFingerprintPreset::Chrome,
        TlsFingerprintPreset::Firefox,
        TlsFingerprintPreset::Safari,
    ] {
        let hello = Tls13StealthCodec::build_client_hello(psk, isn_c, isn_s, sni, random, preset);
        assert_eq!(hello[0], 0x16);
        assert_eq!(&hello[1..3], &[0x03, 0x01]);
        let parsed = Tls13StealthCodec::verify_client_hello(&hello, psk, isn_c, isn_s, &allowed)
            .expect("合法 ClientHello 应认证通过");
        assert_eq!(parsed.sni, sni);
        assert_eq!(parsed.random, random);
        records.push(hello);
    }
    assert_ne!(records[0], records[1], "Chrome 与 Firefox 扩展顺序应不同");
    assert_ne!(records[1], records[2], "Firefox 与 Safari 扩展顺序应不同");

    // 错误 PSK 或非白名单 SNI 必须返回 None（供服务端静默丢弃）
    assert!(
        Tls13StealthCodec::verify_client_hello(&records[0], b"wrong-psk", isn_c, isn_s, &allowed)
            .is_none()
    );
    assert!(
        Tls13StealthCodec::verify_client_hello(
            &records[0],
            psk,
            isn_c,
            isn_s,
            &["other.example.net".to_owned()]
        )
        .is_none()
    );

    // 双向 TLS 1.3 AppData 封装/解封 + MAC 篡改检测 + 128 位防重放 + MTU 校验
    let mut tx = Tls13StealthCodec::from_handshake(psk, isn_c, isn_s, sni, &random, 1350);
    let mut rx = Tls13StealthCodec::from_handshake(psk, isn_c, isn_s, sni, &random, 1350);

    let msg = b"nndesk-h264-idr-keyframe-slice";
    let sealed = tx.seal_app_data(msg).expect("合法载荷应封装成功");
    assert_eq!(&sealed[0..3], &[0x17, 0x03, 0x03]);
    let opened = rx.open_app_data(&sealed).expect("合法帧应解封成功");
    assert_eq!(opened, msg);

    // 重放同一帧必须被拒绝
    assert!(rx.open_app_data(&sealed).is_err());

    // 篡改密文或 MAC 必须被拒绝
    let mut tampered = tx.seal_app_data(b"tamper-check").expect("封包成功");
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    assert!(rx.open_app_data(&tampered).is_err());

    // 超过 MTU 的载荷必须直接拒绝防 IP 分片
    let oversized = vec![0xABu8; tx.max_payload_bytes() + 1];
    assert!(tx.seal_app_data(&oversized).is_err());

    // 128 位滑动窗口乱序与重放语义验证
    let mut wnd = ReplayWindow128::new();
    assert!(!wnd.check_and_accept(0));
    assert!(wnd.check_and_accept(10));
    assert!(wnd.check_and_accept(5));
    assert!(!wnd.check_and_accept(5));
    assert!(wnd.check_and_accept(200));
    assert!(!wnd.check_and_accept(50)); // 超出 128 窗
}
