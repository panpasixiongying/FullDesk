//! P0-2：Fake-TCP TLS 1.3 客户端真实数据面双向隧道代理（`LocalFakeTcpTunnelProxy`）端到端测试。

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use nndesk_domain::TlsFingerprintPreset;
use nndesk_transport::{
    LocalFakeTcpConnectProxy, LocalFakeTcpTunnelProxy, RECOMMENDED_FAKETCP_MTU, TUNNEL_MAGIC,
    TUNNEL_OP_CLOSE, TUNNEL_OP_DATA, TUNNEL_OP_OPEN_RELAY, Tls13StealthCodec,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[tokio::test]
async fn local_faketcp_tunnel_proxy_bridges_encrypted_bidirectional_http_over_tls13() {
    let psk = "phase8-tunnel-secret-psk";
    let sni = "www.microsoft.com";

    // 启动模拟服务端 Fake-TCP TLS 1.3 隧道终点（校验 ClientHello -> OpenRelay -> 回显 HTTP 响应）
    let server_listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .expect("bind mock faketcp server");
    let server_addr = server_listener.local_addr().expect("server addr");

    let srv_task = tokio::spawn(async move {
        let (mut stream, _) = server_listener.accept().await.expect("accept");
        // 读 ClientHello
        let mut hdr = [0u8; 5];
        stream.read_exact(&mut hdr).await.expect("hello hdr");
        let body_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
        let mut hello = vec![0u8; 5 + body_len];
        hello[..5].copy_from_slice(&hdr);
        stream
            .read_exact(&mut hello[5..])
            .await
            .expect("hello body");

        let parsed =
            Tls13StealthCodec::verify_client_hello(&hello, psk.as_bytes(), 0, 0, &[sni.to_owned()])
                .expect("valid tls13 client hello");
        let mut codec = Tls13StealthCodec::from_handshake(
            psk.as_bytes(),
            0,
            0,
            &parsed.sni,
            &parsed.random,
            RECOMMENDED_FAKETCP_MTU,
        );

        // 读 OpenRelay 帧并回 OK
        let open_rec = read_record(&mut stream).await;
        let open_plain = codec.open_app_data(&open_rec).expect("open relay");
        assert_eq!(&open_plain[..4], TUNNEL_MAGIC);
        assert_eq!(open_plain[4], TUNNEL_OP_OPEN_RELAY);
        let mut ok_frame = Vec::new();
        ok_frame.extend_from_slice(TUNNEL_MAGIC);
        ok_frame.push(TUNNEL_OP_OPEN_RELAY);
        ok_frame.extend_from_slice(b"OK");
        stream
            .write_all(&codec.seal_app_data(&ok_frame).expect("seal ok"))
            .await
            .expect("write ok");

        // 读上行 HTTP 请求帧并回发下行 HTTP 200 响应 + Close
        let data_rec = read_record(&mut stream).await;
        let data_plain = codec.open_app_data(&data_rec).expect("open data");
        assert_eq!(&data_plain[..4], TUNNEL_MAGIC);
        assert_eq!(data_plain[4], TUNNEL_OP_DATA);
        assert!(
            std::str::from_utf8(&data_plain[5..])
                .expect("utf8 req")
                .starts_with("GET /api/v1/health")
        );

        let http_resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
        let mut resp_frame = Vec::new();
        resp_frame.extend_from_slice(TUNNEL_MAGIC);
        resp_frame.push(TUNNEL_OP_DATA);
        resp_frame.extend_from_slice(http_resp);
        stream
            .write_all(&codec.seal_app_data(&resp_frame).expect("seal resp"))
            .await
            .expect("write resp");

        let mut close_frame = Vec::new();
        close_frame.extend_from_slice(TUNNEL_MAGIC);
        close_frame.push(TUNNEL_OP_CLOSE);
        stream
            .write_all(&codec.seal_app_data(&close_frame).expect("seal close"))
            .await
            .expect("write close");
    });

    // 启动客户端本地透明 Fake-TCP 隧道代理
    let proxy = LocalFakeTcpTunnelProxy::start(
        server_addr,
        psk.to_owned(),
        sni.to_owned(),
        TlsFingerprintPreset::Chrome,
        1350,
    )
    .await
    .expect("start local tunnel proxy");

    let mut client = TcpStream::connect(proxy.local_addr())
        .await
        .expect("connect local proxy");
    client
        .write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .expect("send http through tunnel");

    let mut resp_buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), client.read_to_end(&mut resp_buf))
        .await
        .expect("read timeout")
        .expect("read ok");
    let resp_text = String::from_utf8(resp_buf).expect("utf8 http resp");
    assert!(resp_text.contains("HTTP/1.1 200 OK"));
    assert!(resp_text.ends_with("OK"));

    let stats = proxy.stats();
    assert!(stats.total_connections >= 1);
    assert!(stats.tx_bytes > 0);
    assert!(stats.rx_bytes > 0);

    proxy.shutdown().await;
    srv_task.await.expect("server task clean");
}

async fn read_record(stream: &mut TcpStream) -> Vec<u8> {
    let mut hdr = [0u8; 5];
    stream.read_exact(&mut hdr).await.expect("rec hdr");
    let len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
    let mut out = vec![0u8; 5 + len];
    out[..5].copy_from_slice(&hdr);
    stream.read_exact(&mut out[5..]).await.expect("rec body");
    out
}

#[tokio::test]
async fn connect_proxy_supports_direct_and_faketcp_tunnel_routes() {
    // 1) 普通直连模式：CONNECT 后直接透传到目标 TCP 回显服务。
    let echo_listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .expect("bind echo");
    let echo_addr = echo_listener.local_addr().expect("echo addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = echo_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let direct_proxy = LocalFakeTcpConnectProxy::start(
        echo_addr,
        "unused-psk".to_owned(),
        "www.microsoft.com".to_owned(),
        TlsFingerprintPreset::Chrome,
        1350,
        false,
    )
    .await
    .expect("start direct connect proxy");
    let mut client = TcpStream::connect(direct_proxy.local_addr())
        .await
        .expect("connect direct proxy");
    client
        .write_all(format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n").as_bytes())
        .await
        .expect("write CONNECT");
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    while !header.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte).await.expect("read header");
        header.push(byte[0]);
    }
    assert!(String::from_utf8_lossy(&header).starts_with("HTTP/1.1 200"));
    client.write_all(b"direct-ping").await.expect("write ping");
    let mut echoed = [0u8; 11];
    client.read_exact(&mut echoed).await.expect("read echo");
    assert_eq!(&echoed, b"direct-ping");
    direct_proxy.shutdown().await;

    // 2) Fake-TCP 模式：CONNECT 后 TLS 字节经 FTUN 隧道送出。
    let psk = "connect-proxy-faketcp-psk";
    let sni = "www.microsoft.com";
    let fake_listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .expect("bind fake server");
    let fake_addr = fake_listener.local_addr().expect("fake addr");
    let server_task = tokio::spawn(async move {
        let (mut stream, _) = fake_listener.accept().await.expect("accept fake");
        let mut hdr = [0u8; 5];
        stream.read_exact(&mut hdr).await.expect("hello hdr");
        let body_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
        let mut hello = vec![0u8; 5 + body_len];
        hello[..5].copy_from_slice(&hdr);
        stream
            .read_exact(&mut hello[5..])
            .await
            .expect("hello body");
        let parsed =
            Tls13StealthCodec::verify_client_hello(&hello, psk.as_bytes(), 0, 0, &[sni.to_owned()])
                .expect("verify hello");
        let mut codec = Tls13StealthCodec::from_handshake(
            psk.as_bytes(),
            0,
            0,
            &parsed.sni,
            &parsed.random,
            RECOMMENDED_FAKETCP_MTU,
        );
        let open = codec
            .open_app_data(&read_record(&mut stream).await)
            .expect("open frame");
        assert_eq!(&open[..4], TUNNEL_MAGIC);
        assert_eq!(open[4], TUNNEL_OP_OPEN_RELAY);
        stream
            .write_all(&codec.seal_app_data(b"FTUN\x01OK").expect("seal open ack"))
            .await
            .expect("write open ack");
        let payload = codec
            .open_app_data(&read_record(&mut stream).await)
            .expect("data frame");
        assert_eq!(&payload[..4], TUNNEL_MAGIC);
        assert_eq!(payload[4], TUNNEL_OP_DATA);
        assert_eq!(&payload[5..], b"tunnel-ping");
        let mut reply = Vec::from(&TUNNEL_MAGIC[..]);
        reply.push(TUNNEL_OP_DATA);
        reply.extend_from_slice(b"tunnel-pong");
        stream
            .write_all(&codec.seal_app_data(&reply).expect("seal reply"))
            .await
            .expect("write reply");
        let mut close = Vec::from(&TUNNEL_MAGIC[..]);
        close.push(TUNNEL_OP_CLOSE);
        stream
            .write_all(&codec.seal_app_data(&close).expect("seal close"))
            .await
            .expect("write close");
    });
    let tunnel_proxy = LocalFakeTcpConnectProxy::start(
        fake_addr,
        psk.to_owned(),
        sni.to_owned(),
        TlsFingerprintPreset::Chrome,
        1350,
        true,
    )
    .await
    .expect("start fake connect proxy");
    let mut client = TcpStream::connect(tunnel_proxy.local_addr())
        .await
        .expect("connect fake proxy");
    client
        .write_all(b"CONNECT relay.example:443 HTTP/1.1\r\nHost: relay.example\r\n\r\n")
        .await
        .expect("write CONNECT");
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte).await.expect("read header");
        header.push(byte[0]);
    }
    assert!(String::from_utf8_lossy(&header).starts_with("HTTP/1.1 200"));
    client
        .write_all(b"tunnel-ping")
        .await
        .expect("write tunnel ping");
    let mut reply_buf = [0u8; 11];
    client
        .read_exact(&mut reply_buf)
        .await
        .expect("read tunnel pong");
    assert_eq!(&reply_buf, b"tunnel-pong");
    server_task.await.expect("fake server task");
    tunnel_proxy.shutdown().await;
}
