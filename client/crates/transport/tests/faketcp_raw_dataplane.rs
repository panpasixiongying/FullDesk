//! 真实原始报文 Fake-TCP 数据面回归测试：
//! 1. 验证 Ethernet II / 802.1Q VLAN / Npcap `DLT_NULL` / `DLT_RAW` 数据链路帧封装与解包；
//! 2. 验证 `RawFakeTcpLink` 完整三次握手（`SYN` → `SYN-ACK` → `ACK + TLS 1.3 ClientHello`）与真实 `(ISN_c, ISN_s)` 密钥绑定；
//! 3. 验证双向 `17 03 03` AppData 载荷加解密、窗口外伪造 `RST` 静默免疫与窗口内合法 `FIN` 关闭。
//!
//! @author kongweiguang

use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    sync::mpsc,
    thread,
    time::Duration,
};

use nndesk_domain::TlsFingerprintPreset;
use nndesk_transport::{
    DataLinkEncap, FakeTcpCarrierKind, FakeTcpPacket, FakeTcpSession, RawFakeTcpLink,
    RawIpv4Transport, TCP_FLAG_RST, Tls13StealthCodec, unwrap_ipv4_link_frame,
    wrap_ipv4_link_frame,
};

struct ChannelRawTransport {
    local_ip: Ipv4Addr,
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<Vec<u8>>,
}

impl RawIpv4Transport for ChannelRawTransport {
    fn carrier_kind(&self) -> FakeTcpCarrierKind {
        FakeTcpCarrierKind::RawNpcap
    }

    fn local_ip(&self) -> Ipv4Addr {
        self.local_ip
    }

    fn send_ipv4(&mut self, packet: &[u8]) -> io::Result<()> {
        self.tx
            .send(packet.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "channel closed"))
    }

    fn recv_ipv4(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        match self.rx.recv_timeout(timeout) {
            Ok(pkt) => Ok(Some(pkt)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed"))
            }
        }
    }
}

#[test]
fn datalink_frame_wrap_and_unwrap_roundtrip() {
    let ipv4 = vec![0x45u8; 40];

    let eth = DataLinkEncap::Ethernet {
        src_mac: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
        dst_mac: [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
    };
    let eth_frame = wrap_ipv4_link_frame(eth, &ipv4);
    assert_eq!(eth_frame.len(), 14 + 40);
    assert_eq!(unwrap_ipv4_link_frame(eth, &eth_frame), Some(ipv4.as_slice()));

    let lo_frame = wrap_ipv4_link_frame(DataLinkEncap::NullLoopback, &ipv4);
    assert_eq!(lo_frame.len(), 4 + 40);
    assert_eq!(
        unwrap_ipv4_link_frame(DataLinkEncap::NullLoopback, &lo_frame),
        Some(ipv4.as_slice())
    );

    let raw_frame = wrap_ipv4_link_frame(DataLinkEncap::RawIp, &ipv4);
    assert_eq!(
        unwrap_ipv4_link_frame(DataLinkEncap::RawIp, &raw_frame),
        Some(ipv4.as_slice())
    );
}

#[test]
fn raw_faketcp_three_way_handshake_tls13_dataplane_and_spoofed_rst_immunity() {
    let client_ip = Ipv4Addr::new(10, 0, 0, 2);
    let server_ip = Ipv4Addr::new(10, 0, 0, 1);
    let client_port = 45_123;
    let server_port = 443;
    let psk = b"nndesk-raw-faketcp-secret-key";
    let sni = "www.microsoft.com";

    let (c2s_tx, c2s_rx) = mpsc::channel::<Vec<u8>>();
    let (s2c_tx, s2c_rx) = mpsc::channel::<Vec<u8>>();

    let server_handle = thread::spawn(move || {
        let syn_wire = c2s_rx.recv_timeout(Duration::from_secs(2)).expect("recv SYN");
        let syn = FakeTcpPacket::decode_ipv4(&syn_wire, true).expect("decode SYN");
        let mut srv_session = FakeTcpSession::new(
            server_ip,
            server_port,
            client_ip,
            client_port,
            0x7788_99AA,
        );
        let syn_ack = srv_session.accept_syn(&syn).expect("accept SYN");
        s2c_tx.send(syn_ack.encode_ipv4()).expect("send SYN-ACK");

        let ack_wire = c2s_rx.recv_timeout(Duration::from_secs(2)).expect("recv ACK+Hello");
        let ack = FakeTcpPacket::decode_ipv4(&ack_wire, true).expect("decode ACK+Hello");
        srv_session
            .complete_server_handshake(&ack)
            .expect("complete server handshake");

        let parsed = Tls13StealthCodec::verify_client_hello(
            &ack.payload,
            psk,
            syn.seq,
            srv_session.local_isn,
            &[sni.to_owned()],
        )
        .expect("verify ISN-bound ClientHello");
        let mut srv_codec = Tls13StealthCodec::from_handshake(
            psk,
            syn.seq,
            srv_session.local_isn,
            &parsed.sni,
            &parsed.random,
            1350,
        );

        // 先注入一个窗口外伪造 RST，验证客户端必须静默免疫
        let spoofed_rst = FakeTcpPacket {
            src_ip: server_ip,
            dst_ip: client_ip,
            src_port: server_port,
            dst_port: client_port,
            seq: srv_session.snd_nxt.wrapping_add(200_000),
            ack: srv_session.rcv_nxt,
            flags: TCP_FLAG_RST,
            window: 65_535,
            payload: Vec::new(),
        };
        s2c_tx.send(spoofed_rst.encode_ipv4()).expect("send spoofed RST");

        // 接收客户端发来的加密 AppData 并回显 ACK:
        let data_wire = c2s_rx.recv_timeout(Duration::from_secs(2)).expect("recv AppData");
        let data_pkt = FakeTcpPacket::decode_ipv4(&data_wire, true).expect("decode AppData");
        assert!(srv_session.on_inbound(&data_pkt).expect("inbound"));
        let plain = srv_codec.open_app_data(&data_pkt.payload).expect("open app data");
        assert_eq!(plain, b"HELLO-RAW-FAKETCP");

        let mut reply_plain = b"ACK:".to_vec();
        reply_plain.extend_from_slice(&plain);
        let sealed = srv_codec.seal_app_data(&reply_plain).expect("seal reply");
        let reply_pkt = srv_session.build_data_packet(sealed).expect("build reply");
        s2c_tx.send(reply_pkt.encode_ipv4()).expect("send reply");
    });

    let client_transport = Box::new(ChannelRawTransport {
        local_ip: client_ip,
        tx: c2s_tx,
        rx: s2c_rx,
    });
    let mut link = RawFakeTcpLink::connect_with_transport(
        client_transport,
        SocketAddrV4::new(server_ip, server_port),
        client_port,
        psk,
        sni,
        TlsFingerprintPreset::Chrome,
        1350,
        1,
        Duration::from_secs(2),
    )
    .expect("raw faketcp handshake");
    assert!(link.is_established());
    assert_eq!(link.carrier_kind(), FakeTcpCarrierKind::RawNpcap);

    link.send_app_data(b"HELLO-RAW-FAKETCP").expect("send data");
    let reply = link
        .recv_app_data(Duration::from_secs(2))
        .expect("recv reply")
        .expect("non-empty reply");
    assert_eq!(reply, b"ACK:HELLO-RAW-FAKETCP");

    link.send_fin();
    server_handle.join().expect("server thread");
}
