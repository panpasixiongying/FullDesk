//! Fake-TCP TLS 1.3 隐蔽伪装承载服务端集成测试：
//! 验证配置门禁、`/api/v1/health` 端口通告、合法 TLS 1.3 ClientHello + AppData 往返，
//! 以及错误 PSK / 非法 SNI / 重放握手的抗主动探测静默丢弃（0 字节响应）。

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use nndesk_server::{
    RunningServer,
    config::ServerConfig,
    faketcp_stealth::{
        StealthRecordCodec, TUNNEL_MAGIC, TUNNEL_OP_CLOSE, TUNNEL_OP_DATA, TUNNEL_OP_OPEN_RELAY,
    },
    security::PasswordHashParams,
};
use tempfile::TempDir;
use tokio::net::TcpStream;

fn fast_params() -> PasswordHashParams {
    PasswordHashParams {
        memory_kib: 16 * 1024,
        iterations: 1,
        parallelism: 1,
    }
}

async fn write_all(stream: &TcpStream, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        stream.writable().await?;
        match stream.try_write(data) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "write zero")),
            Ok(n) => data = &data[n..],
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn read_to_end_bounded(stream: &TcpStream) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        stream.readable().await?;
        match stream.try_read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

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

#[test]
fn config_rejects_faketcp_bind_without_psk() {
    let cfg = ServerConfig {
        faketcp_bind: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        faketcp_psk: None,
        ..ServerConfig::default()
    };
    assert!(cfg.validate().is_err());
}

#[tokio::test]
async fn faketcp_stealth_listener_authenticates_valid_tls13_and_silently_drops_probes()
-> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = TempDir::new()?;
    let psk = "nndesk-pro-faketcp-integration-psk";
    let allowed_sni = "www.microsoft.com";

    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        data_dir: dir.path().to_path_buf(),
        disable_embedded_relay: true,
        disable_embedded_stun: true,
        faketcp_bind: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        faketcp_psk: Some(psk.to_owned()),
        faketcp_snis: vec![allowed_sni.to_owned()],
        ..ServerConfig::default()
    };

    let server = RunningServer::start_with_password_params(cfg, fast_params()).await?;
    let faketcp_addr = server
        .faketcp_addr()
        .expect("配置了 faketcp_bind 与 psk 后应成功启动隐蔽监听端口");

    // 1. /api/v1/health 应通告 faketcp_port
    let http = reqwest::Client::builder().no_proxy().build()?;
    let health: serde_json::Value = http
        .get(format!("{}/api/v1/health", server.http_base_url()))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(
        health["faketcp_port"].as_u64(),
        Some(u64::from(faketcp_addr.port()))
    );

    // 2. 合法 TLS 1.3 ClientHello + 加密 AppData 往返
    let random = [0x42u8; 32];
    let hello = StealthRecordCodec::build_client_hello(psk.as_bytes(), 0, 0, allowed_sni, random);
    let mut client_codec =
        StealthRecordCodec::from_handshake(psk.as_bytes(), 0, 0, allowed_sni, &random);

    let stream = TcpStream::connect(faketcp_addr).await?;
    write_all(&stream, &hello).await?;

    let req_frame = client_codec
        .seal_app_data(b"ping-stealth")
        .expect("封包应成功");
    write_all(&stream, &req_frame).await?;

    let mut hdr = [0u8; 5];
    tokio::time::timeout(Duration::from_secs(2), read_exact(&stream, &mut hdr)).await??;
    assert_eq!(&hdr[0..3], &[0x17, 0x03, 0x03]);
    let body_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
    let mut full = vec![0u8; 5 + body_len];
    full[..5].copy_from_slice(&hdr);
    tokio::time::timeout(Duration::from_secs(2), read_exact(&stream, &mut full[5..])).await??;

    let reply = client_codec.open_app_data(&full).expect("解包应成功");
    assert_eq!(reply, b"ACK:ping-stealth");
    drop(stream);

    // 3. 重放相同 ClientHello（相同 random）必须被静默断连且返回 0 字节
    let replay_stream = TcpStream::connect(faketcp_addr).await?;
    write_all(&replay_stream, &hello).await?;
    let replay_resp =
        tokio::time::timeout(Duration::from_secs(2), read_to_end_bounded(&replay_stream)).await??;
    assert!(
        replay_resp.is_empty(),
        "重放 ClientHello 应静默丢弃且返回 0 字节"
    );

    // 4. 错误 PSK 必须被静默断连且返回 0 字节
    let bad_psk_hello =
        StealthRecordCodec::build_client_hello(b"wrong-psk", 0, 0, allowed_sni, [0x77u8; 32]);
    let bad_psk_stream = TcpStream::connect(faketcp_addr).await?;
    write_all(&bad_psk_stream, &bad_psk_hello).await?;
    let bad_psk_resp =
        tokio::time::timeout(Duration::from_secs(2), read_to_end_bounded(&bad_psk_stream))
            .await??;
    assert!(bad_psk_resp.is_empty());

    // 5. 非白名单 SNI 必须被静默断连且返回 0 字节
    let bad_sni_hello = StealthRecordCodec::build_client_hello(
        psk.as_bytes(),
        0,
        0,
        "evil.untrusted.example",
        [0x88u8; 32],
    );
    let bad_sni_stream = TcpStream::connect(faketcp_addr).await?;
    write_all(&bad_sni_stream, &bad_sni_hello).await?;
    let bad_sni_resp =
        tokio::time::timeout(Duration::from_secs(2), read_to_end_bounded(&bad_sni_stream))
            .await??;
    assert!(bad_sni_resp.is_empty());

    // 6. P0-2：真实数据面双向隧道（FTUN OpenRelay -> HTTP GET /api/v1/health -> 加密回传 200 OK）
    let tunnel_random = [0x99u8; 32];
    let tunnel_hello =
        StealthRecordCodec::build_client_hello(psk.as_bytes(), 0, 0, allowed_sni, tunnel_random);
    let mut t_codec =
        StealthRecordCodec::from_handshake(psk.as_bytes(), 0, 0, allowed_sni, &tunnel_random);
    let t_stream = TcpStream::connect(faketcp_addr).await?;
    write_all(&t_stream, &tunnel_hello).await?;

    let mut open_req = Vec::from(&TUNNEL_MAGIC[..]);
    open_req.push(TUNNEL_OP_OPEN_RELAY);
    write_all(&t_stream, &t_codec.seal_app_data(&open_req).expect("open")).await?;

    let mut open_hdr = [0u8; 5];
    tokio::time::timeout(Duration::from_secs(2), read_exact(&t_stream, &mut open_hdr)).await??;
    let open_len = usize::from(u16::from_be_bytes([open_hdr[3], open_hdr[4]]));
    let mut open_full = vec![0u8; 5 + open_len];
    open_full[..5].copy_from_slice(&open_hdr);
    tokio::time::timeout(
        Duration::from_secs(2),
        read_exact(&t_stream, &mut open_full[5..]),
    )
    .await??;
    let open_plain = t_codec.open_app_data(&open_full).expect("open ack");
    assert_eq!(&open_plain, b"FTUN\x01OK");

    let mut data_req = Vec::from(&TUNNEL_MAGIC[..]);
    data_req.push(TUNNEL_OP_DATA);
    data_req.extend_from_slice(
        b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    write_all(&t_stream, &t_codec.seal_app_data(&data_req).expect("data")).await?;

    let mut http_bytes = Vec::new();
    for _ in 0..8 {
        let mut h = [0u8; 5];
        if tokio::time::timeout(Duration::from_secs(2), read_exact(&t_stream, &mut h))
            .await
            .is_err()
        {
            break;
        }
        let l = usize::from(u16::from_be_bytes([h[3], h[4]]));
        let mut rec = vec![0u8; 5 + l];
        rec[..5].copy_from_slice(&h);
        tokio::time::timeout(Duration::from_secs(2), read_exact(&t_stream, &mut rec[5..]))
            .await??;
        let plain = t_codec.open_app_data(&rec).expect("tunnel resp");
        assert_eq!(&plain[..4], TUNNEL_MAGIC);
        if plain[4] == TUNNEL_OP_DATA {
            http_bytes.extend_from_slice(&plain[5..]);
        } else if plain[4] == TUNNEL_OP_CLOSE {
            break;
        }
    }
    let tunneled_http = String::from_utf8_lossy(&http_bytes);
    assert!(
        tunneled_http.contains("200 OK") && tunneled_http.contains("faketcp_port"),
        "通过 Fake-TCP TLS 1.3 隧道应收到真实 /api/v1/health JSON，实际：{tunneled_http}"
    );
    drop(t_stream);

    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn faketcp_tunnel_forwards_to_embedded_relay_tcp_when_relay_enabled()
-> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = TempDir::new()?;
    let psk = "nndesk-pro-faketcp-relay-upstream-psk";
    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        relay_bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        data_dir: dir.path().to_path_buf(),
        disable_embedded_relay: false,
        disable_relay_quic: true,
        disable_embedded_stun: true,
        faketcp_bind: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        faketcp_psk: Some(psk.to_owned()),
        faketcp_snis: vec!["www.microsoft.com".to_owned()],
        ..ServerConfig::default()
    };
    let server = RunningServer::start_with_password_params(cfg, fast_params()).await?;
    let faketcp_addr = server.faketcp_addr().expect("fakeTCP listener address");
    let random = [0x5Au8; 32];
    let hello =
        StealthRecordCodec::build_client_hello(psk.as_bytes(), 0, 0, "www.microsoft.com", random);
    let mut codec =
        StealthRecordCodec::from_handshake(psk.as_bytes(), 0, 0, "www.microsoft.com", &random);
    let stream = TcpStream::connect(faketcp_addr).await?;
    write_all(&stream, &hello).await?;
    let mut open_req = Vec::from(&TUNNEL_MAGIC[..]);
    open_req.push(TUNNEL_OP_OPEN_RELAY);
    write_all(&stream, &codec.seal_app_data(&open_req).expect("seal open")).await?;
    let mut hdr = [0u8; 5];
    tokio::time::timeout(Duration::from_secs(2), read_exact(&stream, &mut hdr)).await??;
    let body_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
    let mut full = vec![0u8; 5 + body_len];
    full[..5].copy_from_slice(&hdr);
    tokio::time::timeout(Duration::from_secs(2), read_exact(&stream, &mut full[5..])).await??;
    let ack = codec.open_app_data(&full).expect("open ack");
    assert_eq!(&ack, b"FTUN\x01OK");

    let mut data_req = Vec::from(&TUNNEL_MAGIC[..]);
    data_req.push(TUNNEL_OP_DATA);
    data_req.extend_from_slice(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    write_all(&stream, &codec.seal_app_data(&data_req).expect("seal data")).await?;

    let mut http_bytes = Vec::new();
    for _ in 0..8 {
        let mut h = [0u8; 5];
        if tokio::time::timeout(Duration::from_secs(2), read_exact(&stream, &mut h))
            .await
            .is_err()
        {
            break;
        }
        let l = usize::from(u16::from_be_bytes([h[3], h[4]]));
        let mut rec = vec![0u8; 5 + l];
        rec[..5].copy_from_slice(&h);
        tokio::time::timeout(Duration::from_secs(2), read_exact(&stream, &mut rec[5..])).await??;
        let plain = codec.open_app_data(&rec).expect("tunnel record");
        if plain.len() >= 5 && &plain[..4] == TUNNEL_MAGIC {
            if plain[4] == TUNNEL_OP_DATA {
                http_bytes.extend_from_slice(&plain[5..]);
            } else if plain[4] == TUNNEL_OP_CLOSE {
                break;
            }
        }
        if http_bytes.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let relay_reply = String::from_utf8_lossy(&http_bytes);
    assert!(
        relay_reply.starts_with("HTTP/1.1") || relay_reply.starts_with("HTTP/1.0"),
        "Fake-TCP 隧道应直达内置中继 HTTP 服务并返回 HTTP 响应，实际：{relay_reply}"
    );
    drop(stream);
    server.shutdown().await?;
    Ok(())
}
