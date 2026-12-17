//! 传输协议「先建后切（Make-Before-Break）」平滑切换与失败自动回滚外部集成测试。

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nndesk_domain::{CarrierHandoffPhase, LinkAlgorithmMode, UuEngineConfig};
use nndesk_transport::{CarrierHandoffController, Tls13StealthCodec};
use tokio::net::{TcpListener, TcpStream};

async fn read_exact(stream: &TcpStream, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.readable().await?;
        match stream.try_read(buf) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
            Ok(n) => buf = &mut buf[n..],
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn write_all(stream: &TcpStream, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.writable().await?;
        match stream.try_write(buf) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "zero")),
            Ok(n) => buf = &buf[n..],
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[tokio::test]
async fn smooth_handoff_switches_across_all_three_modes_with_monotonic_epoch() {
    let controller = CarrierHandoffController::with_drain_duration(
        LinkAlgorithmMode::Classic,
        Duration::from_millis(5),
    );
    let mut cfg = UuEngineConfig::balanced();
    cfg.link_mode = LinkAlgorithmMode::Classic;

    let cutover_calls = Arc::new(AtomicUsize::new(0));

    // Classic -> UuEnhanced
    let calls_1 = Arc::clone(&cutover_calls);
    let snap1 = controller
        .execute_smooth_switch(&cfg, LinkAlgorithmMode::UuEnhanced, |next_uu, epoch| {
            assert_eq!(epoch, 2);
            assert_eq!(next_uu.effective_link_mode(), LinkAlgorithmMode::UuEnhanced);
            calls_1.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
        .expect("Classic -> UuEnhanced 平滑切换应成功");
    assert_eq!(snap1.active_mode, LinkAlgorithmMode::UuEnhanced);
    assert_eq!(snap1.epoch, 2);
    assert_eq!(snap1.phase, CarrierHandoffPhase::Idle);
    assert!(snap1.zero_frame_drop);

    cfg = CarrierHandoffController::build_target_config(&cfg, LinkAlgorithmMode::UuEnhanced);

    // UuEnhanced -> FakeTcpStealth（本地预演无远端地址）
    let calls_2 = Arc::clone(&cutover_calls);
    let snap2 = controller
        .execute_smooth_switch(&cfg, LinkAlgorithmMode::FakeTcpStealth, |next_uu, epoch| {
            assert_eq!(epoch, 3);
            assert!(next_uu.is_faketcp_active());
            assert!(!next_uu.effective_qos_port_scanner());
            assert!(!next_uu.effective_qos_first_packet_obfs());
            calls_2.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
        .expect("UuEnhanced -> FakeTcpStealth 平滑切换应成功");
    assert_eq!(snap2.active_mode, LinkAlgorithmMode::FakeTcpStealth);
    assert_eq!(snap2.epoch, 3);
    assert_eq!(cutover_calls.load(Ordering::SeqCst), 2);
    assert!(snap2.recent_events.len() >= 3);
}

#[tokio::test]
async fn smooth_handoff_rolls_back_zero_drop_when_faketcp_target_unreachable() {
    let controller = CarrierHandoffController::with_drain_duration(
        LinkAlgorithmMode::UuEnhanced,
        Duration::from_millis(5),
    );

    // 绑定后立即释放以拿到一个必然拒连的本机端口
    let temp = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let closed_addr = temp.local_addr().expect("local_addr");
    drop(temp);

    let mut cfg = UuEngineConfig::balanced();
    cfg.link_mode = LinkAlgorithmMode::UuEnhanced;
    cfg.fake_tcp.server_addr = closed_addr.to_string();
    cfg.fake_tcp.psk = "test-rollback-psk".to_owned();
    cfg.fake_tcp.sni = "www.microsoft.com".to_owned();
    cfg.fake_tcp.fallback_to_quic_secs = 1;

    let cutover_invoked = Arc::new(AtomicUsize::new(0));
    let invoked_clone = Arc::clone(&cutover_invoked);
    let err = controller
        .execute_smooth_switch(&cfg, LinkAlgorithmMode::FakeTcpStealth, move |_, _| {
            invoked_clone.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
        .expect_err("不可达的 Fake-TCP 目标必须触发自动回滚");

    assert!(
        err.contains("自动回滚"),
        "错误信息应明确提示自动回滚：{err}"
    );
    assert_eq!(
        cutover_invoked.load(Ordering::SeqCst),
        0,
        "握手未就绪绝不可调用 on_cutover 切流"
    );

    let snap = controller.snapshot();
    assert_eq!(snap.active_mode, LinkAlgorithmMode::UuEnhanced);
    assert_eq!(snap.epoch, 1, "回滚不应递增 Epoch");
    assert_eq!(snap.phase, CarrierHandoffPhase::RolledBack);
    assert!(snap.zero_frame_drop);
    assert!(snap.recent_events.first().is_some_and(|e| e.rolled_back));
}

#[tokio::test]
async fn smooth_handoff_verifies_live_tls13_faketcp_handshake_before_cutover() {
    let psk = "live-handoff-psk-2026";
    let sni = "www.microsoft.com";
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut hdr = [0u8; 5];
        read_exact(&stream, &mut hdr).await.expect("read hello hdr");
        let body_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
        let mut hello = vec![0u8; 5 + body_len];
        hello[..5].copy_from_slice(&hdr);
        read_exact(&stream, &mut hello[5..])
            .await
            .expect("read hello body");

        let parsed =
            Tls13StealthCodec::verify_client_hello(&hello, psk.as_bytes(), 0, 0, &[sni.to_owned()])
                .expect("服务端验证 ClientHello 应通过");

        let mut codec = Tls13StealthCodec::from_handshake(
            psk.as_bytes(),
            0,
            0,
            &parsed.sni,
            &parsed.random,
            1350,
        );
        read_exact(&stream, &mut hdr).await.expect("read app hdr");
        let app_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
        let mut app = vec![0u8; 5 + app_len];
        app[..5].copy_from_slice(&hdr);
        read_exact(&stream, &mut app[5..])
            .await
            .expect("read app body");
        let plain = codec.open_app_data(&app).expect("解密探活帧");
        let mut reply = b"ACK:".to_vec();
        reply.extend_from_slice(&plain);
        let sealed = codec.seal_app_data(&reply).expect("封装 ACK");
        write_all(&stream, &sealed).await.expect("写回 ACK");
    });

    let controller = CarrierHandoffController::with_drain_duration(
        LinkAlgorithmMode::UuEnhanced,
        Duration::from_millis(5),
    );
    let mut cfg = UuEngineConfig::balanced();
    cfg.link_mode = LinkAlgorithmMode::UuEnhanced;
    cfg.fake_tcp.server_addr = addr.to_string();
    cfg.fake_tcp.psk = psk.to_owned();
    cfg.fake_tcp.sni = sni.to_owned();

    let snap = controller
        .execute_smooth_switch(&cfg, LinkAlgorithmMode::FakeTcpStealth, |next_uu, epoch| {
            assert_eq!(epoch, 2);
            assert!(next_uu.is_faketcp_active());
            Ok(())
        })
        .await
        .expect("真实 TLS 1.3 探活通过后应平滑切入 FakeTcpStealth");

    server_task.await.expect("server task clean");
    assert_eq!(snap.active_mode, LinkAlgorithmMode::FakeTcpStealth);
    assert_eq!(snap.epoch, 2);
    assert!(snap.last_probe_rtt_ms.is_some());
    assert!(snap.zero_frame_drop);
}
