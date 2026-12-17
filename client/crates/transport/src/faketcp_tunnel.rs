//! Fake-TCP TLS 1.3 客户端真实数据面双向隧道代理（`LocalFakeTcpTunnelProxy`）。
//!
//! 当网络防火墙彻底封禁 UDP（QUIC / STUN 全部不可达）时，在本地回环 `127.0.0.1:0` 暴露透明 TCP 隧道入口，
//! 将上层 HTTP / WebSocket 中继流量封装进已鉴权的 RFC 8446 TLS 1.3 `17 03 03` AppData 记录（`FTUN` 帧协议）
//! 穿过 TCP/443 直达 `nndesk-server --faketcp-bind`，全程零 `unsafe`、无额外依赖。
//!
//! @author kongweiguang

use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nndesk_domain::TlsFingerprintPreset;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
};
use tracing::{debug, info};

use crate::{
    faketcp_raw::{FakeTcpCarrierKind, RawFakeTcpLink, probe_raw_faketcp_runtime},
    faketcp_stealth::{RECOMMENDED_FAKETCP_MTU, Tls13StealthCodec},
};

pub const TUNNEL_MAGIC: &[u8; 4] = b"FTUN";
pub const TUNNEL_OP_OPEN_RELAY: u8 = 0x01;
pub const TUNNEL_OP_DATA: u8 = 0x02;
pub const TUNNEL_OP_CLOSE: u8 = 0x03;
pub const TUNNEL_OP_KEEPALIVE: u8 = 0x04;
const MAX_TUNNEL_RECORD_BYTES: usize = 2048;
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
const RAW_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(1200);
const RAW_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const TUNNEL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// 客户端 Fake-TCP 隧道累计收发统计快照。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FakeTcpTunnelStats {
    pub active_connections: u64,
    pub total_connections: u64,
    pub raw_connections: u64,
    pub tcp_fallback_connections: u64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
}

#[derive(Default)]
struct AtomicTunnelStats {
    active_connections: AtomicU64,
    total_connections: AtomicU64,
    raw_connections: AtomicU64,
    tcp_fallback_connections: AtomicU64,
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
}

impl AtomicTunnelStats {
    fn snapshot(&self) -> FakeTcpTunnelStats {
        FakeTcpTunnelStats {
            active_connections: self.active_connections.load(Ordering::Relaxed),
            total_connections: self.total_connections.load(Ordering::Relaxed),
            raw_connections: self.raw_connections.load(Ordering::Relaxed),
            tcp_fallback_connections: self.tcp_fallback_connections.load(Ordering::Relaxed),
            tx_bytes: self.tx_bytes.load(Ordering::Relaxed),
            rx_bytes: self.rx_bytes.load(Ordering::Relaxed),
        }
    }
}

/// 运行中的本机回环 Fake-TCP TLS 1.3 隧道代理句柄。
pub struct LocalFakeTcpTunnelProxy {
    local_addr: SocketAddr,
    remote_addr: SocketAddr,
    stats: Arc<AtomicTunnelStats>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl LocalFakeTcpTunnelProxy {
    /// 启动本机 `127.0.0.1:0` 透明隧道入口，将每个入站流封装为 TLS 1.3 Fake-TCP 隧道发往 `remote_addr`。
    pub async fn start(
        remote_addr: SocketAddr,
        psk: String,
        sni: String,
        preset: TlsFingerprintPreset,
        mtu: u16,
    ) -> io::Result<Self> {
        let trimmed_psk = psk.trim();
        if trimmed_psk.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Fake-TCP 隧道需要非空 PSK",
            ));
        }
        let clean_sni = if sni.trim().is_empty() {
            "www.microsoft.com".to_owned()
        } else {
            sni.trim().to_owned()
        };
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
        let local_addr = listener.local_addr()?;
        let stats = Arc::new(AtomicTunnelStats::default());
        let stats_loop = Arc::clone(&stats);
        let psk_bytes = Arc::new(trimmed_psk.as_bytes().to_vec());
        let sni_arc = Arc::new(clean_sni);
        let eff_mtu = usize::from(mtu).clamp(1200, usize::from(RECOMMENDED_FAKETCP_MTU));
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let task = tokio::spawn(async move {
            let mut nonce_counter = 1u64;
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((local_stream, _)) = accepted else {
                            break;
                        };
                        nonce_counter = nonce_counter.wrapping_add(1);
                        let psk_c = Arc::clone(&psk_bytes);
                        let sni_c = Arc::clone(&sni_arc);
                        let stats_c = Arc::clone(&stats_loop);
                        tokio::spawn(async move {
                            stats_c.active_connections.fetch_add(1, Ordering::Relaxed);
                            stats_c.total_connections.fetch_add(1, Ordering::Relaxed);
                            if let Err(err) = bridge_single_stream(
                                local_stream,
                                remote_addr,
                                &psk_c,
                                &sni_c,
                                preset,
                                eff_mtu,
                                nonce_counter,
                                &stats_c,
                            )
                            .await
                            {
                                debug!(%remote_addr, %err, "Fake-TCP 单条隧道会话结束");
                            }
                            stats_c.active_connections.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }
            }
        });

        info!(
            local_proxy = %local_addr,
            %remote_addr,
            "Fake-TCP TLS 1.3 本地数据面隧道代理已启动"
        );
        Ok(Self {
            local_addr,
            remote_addr,
            stats,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub const fn remote_addr(&self) -> SocketAddr {
        self.remote_addr
    }

    pub fn local_http_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub fn stats(&self) -> FakeTcpTunnelStats {
        self.stats.snapshot()
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

/// 供 Iroh/HTTP 栈使用的本机 HTTP CONNECT 代理：`proxy_url` 指向本机回环后，
/// 普通模式直连目标 TCP，Fake-TCP 模式则把 CONNECT 承载的 TLS 字节流经
/// `LocalFakeTcpTunnelProxy` 的 FTUN 隧道送到服务端内置 Relay。
pub struct LocalFakeTcpConnectProxy {
    local_addr: SocketAddr,
    remote_addr: SocketAddr,
    active: Arc<AtomicBool>,
    stats: Arc<AtomicTunnelStats>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl LocalFakeTcpConnectProxy {
    /// 启动本机 CONNECT 代理；`fake_tcp_active` 为 false 时仅做普通直连转发，供模式热切换。
    pub async fn start(
        remote_addr: SocketAddr,
        psk: String,
        sni: String,
        preset: TlsFingerprintPreset,
        mtu: u16,
        fake_tcp_active: bool,
    ) -> io::Result<Self> {
        let trimmed_psk = psk.trim();
        if trimmed_psk.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Fake-TCP CONNECT 代理需要非空 PSK",
            ));
        }
        let clean_sni = if sni.trim().is_empty() {
            "www.microsoft.com".to_owned()
        } else {
            sni.trim().to_owned()
        };
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
        let local_addr = listener.local_addr()?;
        let active = Arc::new(AtomicBool::new(fake_tcp_active));
        let stats = Arc::new(AtomicTunnelStats::default());
        let ctx = Arc::new(ConnectProxyContext {
            remote_addr,
            psk: Arc::new(trimmed_psk.as_bytes().to_vec()),
            sni: Arc::new(clean_sni),
            preset,
            mtu: usize::from(mtu).clamp(1200, usize::from(RECOMMENDED_FAKETCP_MTU)),
            active: Arc::clone(&active),
            stats: Arc::clone(&stats),
        });
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let mut nonce_counter = 1u64;
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((local_stream, _)) = accepted else {
                            break;
                        };
                        nonce_counter = nonce_counter.wrapping_add(1);
                        let ctx_c = Arc::clone(&ctx);
                        tokio::spawn(async move {
                            if let Err(err) =
                                handle_connect_proxy_client(local_stream, ctx_c, nonce_counter).await
                            {
                                debug!(%err, "Fake-TCP CONNECT 代理连接结束");
                            }
                        });
                    }
                }
            }
        });
        Ok(Self {
            local_addr,
            remote_addr,
            active,
            stats,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub const fn remote_addr(&self) -> SocketAddr {
        self.remote_addr
    }

    /// 供 `iroh::Endpoint::builder().proxy_url(...)` 使用的本机 HTTP 代理地址。
    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    /// 热切换代理转发路径：true 走 Fake-TCP 隧道，false 走普通直连。
    pub fn set_fake_tcp_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    pub fn stats(&self) -> FakeTcpTunnelStats {
        self.stats.snapshot()
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for LocalFakeTcpConnectProxy {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct ConnectProxyContext {
    remote_addr: SocketAddr,
    psk: Arc<Vec<u8>>,
    sni: Arc<String>,
    preset: TlsFingerprintPreset,
    mtu: usize,
    active: Arc<AtomicBool>,
    stats: Arc<AtomicTunnelStats>,
}

async fn handle_connect_proxy_client(
    local_stream: TcpStream,
    ctx: Arc<ConnectProxyContext>,
    salt: u64,
) -> io::Result<()> {
    let header = read_connect_header(&local_stream).await?;
    let text = String::from_utf8_lossy(&header);
    let first_line = text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let authority = parts.next().unwrap_or("");
    if !method.eq_ignore_ascii_case("CONNECT")
        || authority.is_empty()
        || authority.len() > 255
        || authority.chars().any(char::is_whitespace)
    {
        let _ = write_all_stream(
            &local_stream,
            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        return Ok(());
    }
    write_all_stream(
        &local_stream,
        b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: nndesk-faketcp\r\n\r\n",
    )
    .await?;
    if ctx.active.load(Ordering::Acquire) {
        ctx.stats.total_connections.fetch_add(1, Ordering::Relaxed);
        ctx.stats.active_connections.fetch_add(1, Ordering::Relaxed);
        let result = bridge_single_stream(
            local_stream,
            ctx.remote_addr,
            &ctx.psk,
            &ctx.sni,
            ctx.preset,
            ctx.mtu,
            salt,
            &ctx.stats,
        )
        .await;
        ctx.stats.active_connections.fetch_sub(1, Ordering::Relaxed);
        return result;
    }
    let mut upstream = tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(authority))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "CONNECT 直连目标超时"))??;
    let _ = upstream.set_nodelay(true);
    let mut local = local_stream;
    tokio::io::copy_bidirectional(&mut local, &mut upstream).await?;
    Ok(())
}

async fn read_connect_header(stream: &TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(256);
    loop {
        if buf.len() >= 8192 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "CONNECT 请求头超过 8 KiB 上限",
            ));
        }
        stream.readable().await?;
        let mut byte = [0u8; 1];
        match stream.try_read(&mut byte) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "CONNECT 客户端提前关闭连接",
                ));
            }
            Ok(_) => {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    return Ok(buf);
                }
            }
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(err),
        }
    }
}

fn generate_handshake_random(salt: u64) -> [u8; 32] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(b"nndesk-faketcp-tunnel-random-v1:");
    h.update(&nanos.to_le_bytes());
    h.update(&salt.to_le_bytes());
    h.update(&std::process::id().to_le_bytes());
    *h.finalize().as_bytes()
}

#[allow(clippy::too_many_arguments)]
async fn bridge_single_stream(
    local_stream: TcpStream,
    remote_addr: SocketAddr,
    psk: &[u8],
    sni: &str,
    preset: TlsFingerprintPreset,
    mtu: usize,
    salt: u64,
    stats: &AtomicTunnelStats,
) -> io::Result<()> {
    let _ = local_stream.set_nodelay(true);

    // 优先尝试真实原始报文 Fake-TCP（Windows Npcap / Linux SOCK_RAW，零内核 TCP 重传）；
    // 本机未安装 Npcap/无 CAP_NET_RAW 或对端未监听原始端口时自动无感回退至 TLS 1.3 over TCP 隧道。
    if probe_raw_faketcp_runtime().is_ok() {
        let psk_owned = psk.to_vec();
        let sni_owned = sni.to_owned();
        let mtu_u16 = u16::try_from(mtu).unwrap_or(u16::MAX);
        let raw_attempt = tokio::task::spawn_blocking(move || {
            let mut link = RawFakeTcpLink::connect_live(
                remote_addr,
                &psk_owned,
                &sni_owned,
                preset,
                mtu_u16,
                salt,
                RAW_HANDSHAKE_TIMEOUT,
            )?;
            let mut open_frame = Vec::with_capacity(5);
            open_frame.extend_from_slice(TUNNEL_MAGIC);
            open_frame.push(TUNNEL_OP_OPEN_RELAY);
            link.send_app_data(&open_frame)?;
            let Some(ack_plain) = link.recv_app_data(RAW_HANDSHAKE_TIMEOUT)? else {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "原始 Fake-TCP 隧道打开回执超时",
                ));
            };
            if ack_plain.len() < 7
                || &ack_plain[..4] != TUNNEL_MAGIC
                || ack_plain[4] != TUNNEL_OP_OPEN_RELAY
                || &ack_plain[5..7] != b"OK"
            {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    "原始 Fake-TCP 服务端拒绝打开中继隧道",
                ));
            }
            Ok::<RawFakeTcpLink, io::Error>(link)
        })
        .await;

        match raw_attempt {
            Ok(Ok(link)) => {
                stats.raw_connections.fetch_add(1, Ordering::Relaxed);
                info!(
                    %remote_addr,
                    carrier = link.carrier_kind().label(),
                    "已建立真实原始报文 Fake-TCP 双向数据面隧道"
                );
                return bridge_raw_faketcp_stream(local_stream, link, stats).await;
            }
            Ok(Err(err)) => {
                debug!(
                    %remote_addr,
                    %err,
                    fallback = FakeTcpCarrierKind::TlsOverTcpFallback.label(),
                    "原始报文 Fake-TCP 建链未命中，自动无感回退至 TLS-over-TCP 隧道"
                );
            }
            Err(err) => {
                debug!(%remote_addr, %err, "原始报文 Fake-TCP 任务异常，回退 TLS-over-TCP");
            }
        }
    }

    stats
        .tcp_fallback_connections
        .fetch_add(1, Ordering::Relaxed);
    let remote = tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(remote_addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Fake-TCP 服务端建连超时"))??;
    let _ = remote.set_nodelay(true);

    let random = generate_handshake_random(salt);
    let mtu_u16 = u16::try_from(mtu).unwrap_or(u16::MAX);
    let mut codec = Tls13StealthCodec::from_handshake(psk, 0, 0, sni, &random, mtu_u16);
    let hello = Tls13StealthCodec::build_client_hello(psk, 0, 0, sni, random, preset);
    write_all_stream(&remote, &hello).await?;

    // 发送 FTUN OpenRelay 并校验服务端回执
    send_tunnel_frame(&remote, &mut codec, TUNNEL_OP_OPEN_RELAY, &[]).await?;
    let ack_rec = tokio::time::timeout(DIAL_TIMEOUT, read_tls_record(&remote))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Fake-TCP 隧道打开回执超时"))??;
    let ack_plain = codec
        .open_app_data(&ack_rec)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if ack_plain.len() < 7
        || &ack_plain[..4] != TUNNEL_MAGIC
        || ack_plain[4] != TUNNEL_OP_OPEN_RELAY
        || &ack_plain[5..7] != b"OK"
    {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "Fake-TCP 服务端拒绝打开中继隧道",
        ));
    }

    let max_chunk = codec.max_payload_bytes().saturating_sub(5).max(256);
    let mut local_buf = vec![0u8; max_chunk];

    loop {
        tokio::select! {
            remote_res = tokio::time::timeout(TUNNEL_IDLE_TIMEOUT, read_tls_record(&remote)) => {
                let Ok(Ok(rec)) = remote_res else {
                    break;
                };
                let Ok(plain) = codec.open_app_data(&rec) else {
                    break;
                };
                if plain.len() < 5 || &plain[..4] != TUNNEL_MAGIC {
                    break;
                }
                match plain[4] {
                    TUNNEL_OP_DATA => {
                        let payload = &plain[5..];
                        stats.rx_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
                        if write_all_stream(&local_stream, payload).await.is_err() {
                            let _ = send_tunnel_frame(&remote, &mut codec, TUNNEL_OP_CLOSE, &[]).await;
                            break;
                        }
                    }
                    TUNNEL_OP_KEEPALIVE => {}
                    TUNNEL_OP_CLOSE => break,
                    _ => break,
                }
            }
            local_res = local_stream.readable() => {
                if local_res.is_err() {
                    let _ = send_tunnel_frame(&remote, &mut codec, TUNNEL_OP_CLOSE, &[]).await;
                    break;
                }
                match local_stream.try_read(&mut local_buf) {
                    Ok(0) => {
                        let _ = send_tunnel_frame(&remote, &mut codec, TUNNEL_OP_CLOSE, &[]).await;
                        break;
                    }
                    Ok(n) => {
                        stats.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                        if send_tunnel_frame(&remote, &mut codec, TUNNEL_OP_DATA, &local_buf[..n])
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(_) => {
                        let _ = send_tunnel_frame(&remote, &mut codec, TUNNEL_OP_CLOSE, &[]).await;
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// 在真实原始报文 Fake-TCP 链路（`RawFakeTcpLink`）与本机回环 `TcpStream` 之间全双工桥接 `FTUN` 帧。
async fn bridge_raw_faketcp_stream(
    local_stream: TcpStream,
    link: RawFakeTcpLink,
    stats: &AtomicTunnelStats,
) -> io::Result<()> {
    let max_chunk = link.max_app_payload_bytes().saturating_sub(5).max(256);
    let (tx_to_raw, mut rx_to_raw) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let (tx_from_raw, mut rx_from_raw) = tokio::sync::mpsc::channel::<Vec<u8>>(64);

    let raw_worker = tokio::task::spawn_blocking(move || {
        let mut link = link;
        let mut last_activity = std::time::Instant::now();
        loop {
            while let Ok(payload) = rx_to_raw.try_recv() {
                if payload.is_empty() {
                    let mut close_frame = Vec::with_capacity(5);
                    close_frame.extend_from_slice(TUNNEL_MAGIC);
                    close_frame.push(TUNNEL_OP_CLOSE);
                    let _ = link.send_app_data(&close_frame);
                    link.send_fin();
                    return;
                }
                let mut frame = Vec::with_capacity(5 + payload.len());
                frame.extend_from_slice(TUNNEL_MAGIC);
                frame.push(TUNNEL_OP_DATA);
                frame.extend_from_slice(&payload);
                if link.send_app_data(&frame).is_err() {
                    return;
                }
                last_activity = std::time::Instant::now();
            }
            if link.maybe_send_keepalive(RAW_KEEPALIVE_INTERVAL).is_err() {
                return;
            }
            match link.recv_app_data(Duration::from_millis(8)) {
                Ok(Some(plain)) => {
                    last_activity = std::time::Instant::now();
                    if plain.len() < 5 || &plain[..4] != TUNNEL_MAGIC {
                        continue;
                    }
                    match plain[4] {
                        TUNNEL_OP_DATA => {
                            if tx_from_raw.blocking_send(plain[5..].to_vec()).is_err() {
                                link.send_fin();
                                return;
                            }
                        }
                        TUNNEL_OP_KEEPALIVE => {}
                        TUNNEL_OP_CLOSE => return,
                        _ => {}
                    }
                }
                Ok(None) => {
                    if last_activity.elapsed() >= TUNNEL_IDLE_TIMEOUT {
                        link.send_fin();
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });

    let mut local_buf = vec![0u8; max_chunk];
    loop {
        tokio::select! {
            incoming = rx_from_raw.recv() => {
                let Some(payload) = incoming else {
                    break;
                };
                stats.rx_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
                if write_all_stream(&local_stream, &payload).await.is_err() {
                    let _ = tx_to_raw.send(Vec::new()).await;
                    break;
                }
            }
            local_res = local_stream.readable() => {
                if local_res.is_err() {
                    let _ = tx_to_raw.send(Vec::new()).await;
                    break;
                }
                match local_stream.try_read(&mut local_buf) {
                    Ok(0) => {
                        let _ = tx_to_raw.send(Vec::new()).await;
                        break;
                    }
                    Ok(n) => {
                        stats.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                        if tx_to_raw.send(local_buf[..n].to_vec()).await.is_err() {
                            break;
                        }
                    }
                    Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(_) => {
                        let _ = tx_to_raw.send(Vec::new()).await;
                        break;
                    }
                }
            }
        }
    }
    drop(tx_to_raw);
    let _ = raw_worker.await;
    Ok(())
}

async fn send_tunnel_frame(
    stream: &TcpStream,
    codec: &mut Tls13StealthCodec,
    op: u8,
    payload: &[u8],
) -> io::Result<()> {
    let mut frame = Vec::with_capacity(5 + payload.len());
    frame.extend_from_slice(TUNNEL_MAGIC);
    frame.push(op);
    frame.extend_from_slice(payload);
    let sealed = codec
        .seal_app_data(&frame)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    write_all_stream(stream, &sealed).await
}

async fn read_tls_record(stream: &TcpStream) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 5];
    read_exact_stream(stream, &mut header).await?;
    let body_len = usize::from(u16::from_be_bytes([header[3], header[4]]));
    if body_len == 0 || body_len > MAX_TUNNEL_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Fake-TCP TLS record length out of bounds",
        ));
    }
    let mut record = vec![0u8; 5 + body_len];
    record[..5].copy_from_slice(&header);
    read_exact_stream(stream, &mut record[5..]).await?;
    Ok(record)
}

async fn read_exact_stream(stream: &TcpStream, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.readable().await?;
        match stream.try_read(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "peer closed connection",
                ));
            }
            Ok(n) => buf = &mut buf[n..],
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

async fn write_all_stream(stream: &TcpStream, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.writable().await?;
        match stream.try_write(buf) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "write zero bytes"));
            }
            Ok(n) => buf = &buf[n..],
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}
