//! 纯 Rust 洁净室 Fake-TCP + TLS 1.3 隐蔽伪装承载监听器（零额外依赖、抗主动探测静默丢弃）。
//!
//! 线协议与客户端 `nndesk_transport::faketcp_stealth::Tls13StealthCodec` 逐字节对齐：
//! 1. 首包为标准 RFC 8446 TLS 1.3 `ClientHello`（`16 03 01`），32 字节 `SessionID` 携带基于 PSK 派生的
//!    BLAKE3 认证标签，并与 `SNI + Random` 绑定；
//! 2. 服务端执行 SNI 白名单 + 常量时间 MAC + 握手随机数防重放三重校验，任一失败立即静默断连（0 字节响应）；
//! 3. 认证通过后进入 `17 03 03` TLS 1.3 Application Data 载荷通道，含 QUIC 风格序号头保护与 128 位滑动防重放窗。
//!
//! @author kongweiguang

use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
};
use tracing::{debug, info, warn};

const TLS_RECORD_HANDSHAKE: u8 = 0x16;
const TLS_RECORD_APP_DATA: u8 = 0x17;
const TLS_LEGACY_RECORD_VER: [u8; 2] = [0x03, 0x03];
const TLS_APP_DATA_OVERHEAD: usize = 5 + 8 + 16;
const MAX_CLIENT_HELLO_BYTES: usize = 4096;
const MAX_APP_DATA_RECORD_BYTES: usize = 2048;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const IDLE_READ_TIMEOUT: Duration = Duration::from_secs(15);
const REPLAY_CACHE_CAPACITY: usize = 1024;
const DEFAULT_FAKETCP_MTU: usize = 1350;
/// 认证通过后的双向数据面隧道帧魔数（仅允许桥接服务端配置好的本机白名单端口，绝不成为开放 SSRF 代理）。
pub const TUNNEL_MAGIC: &[u8; 4] = b"FTUN";
pub const TUNNEL_OP_OPEN_RELAY: u8 = 0x01;
pub const TUNNEL_OP_DATA: u8 = 0x02;
pub const TUNNEL_OP_CLOSE: u8 = 0x03;
pub const TUNNEL_OP_KEEPALIVE: u8 = 0x04;
const TUNNEL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// 128 位防重放滑动窗口（O(1) 时间、零堆分配）。
#[derive(Clone, Debug, Default)]
pub struct ReplayWindow128 {
    highest: u64,
    bitmap: u128,
}

impl ReplayWindow128 {
    pub const fn new() -> Self {
        Self {
            highest: 0,
            bitmap: 0,
        }
    }

    pub fn check_and_accept(&mut self, seq: u64) -> bool {
        if seq == 0 {
            return false;
        }
        if seq > self.highest {
            let shift = seq - self.highest;
            if shift >= 128 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.highest = seq;
            return true;
        }
        let diff = self.highest - seq;
        if diff >= 128 {
            return false;
        }
        let mask = 1u128 << diff;
        if (self.bitmap & mask) != 0 {
            return false;
        }
        self.bitmap |= mask;
        true
    }
}

/// 解析后的 TLS 1.3 `ClientHello` 认证视图。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedClientHello {
    pub sni: String,
    pub random: [u8; 32],
    pub session_id: [u8; 32],
}

/// 服务端/客户端通用的 TLS 1.3 AppData 隐蔽编解码器（与 `nndesk-transport` 算法逐字节一致）。
#[derive(Clone, Debug)]
pub struct StealthRecordCodec {
    enc_key: [u8; 32],
    mac_key: [u8; 32],
    hp_key: [u8; 32],
    mtu: usize,
    tx_seq: u64,
    rx_replay: ReplayWindow128,
}

impl StealthRecordCodec {
    pub fn from_handshake(
        psk: &[u8],
        isn_c: u32,
        isn_s: u32,
        sni: &str,
        client_random: &[u8; 32],
    ) -> Self {
        let mut master = blake3::Hasher::new();
        master.update(b"nndesk-faketcp-master-v1:");
        master.update(psk);
        master.update(&isn_c.to_be_bytes());
        master.update(&isn_s.to_be_bytes());
        master.update(sni.as_bytes());
        master.update(client_random);
        let root = *master.finalize().as_bytes();

        Self {
            enc_key: derive_subkey(&root, b"enc"),
            mac_key: derive_subkey(&root, b"mac"),
            hp_key: derive_subkey(&root, b"hp"),
            mtu: DEFAULT_FAKETCP_MTU,
            tx_seq: 0,
            rx_replay: ReplayWindow128::new(),
        }
    }

    pub const fn max_payload_bytes(&self) -> usize {
        self.mtu.saturating_sub(TLS_APP_DATA_OVERHEAD)
    }

    pub fn compute_session_id_tag(
        psk: &[u8],
        isn_c: u32,
        isn_s: u32,
        sni: &str,
        client_random: &[u8; 32],
    ) -> [u8; 32] {
        let psk_key = *blake3::hash(psk).as_bytes();
        let mut h = blake3::Hasher::new_keyed(&psk_key);
        h.update(b"nndesk-faketcp-auth-v1:");
        h.update(&isn_c.to_be_bytes());
        h.update(&isn_s.to_be_bytes());
        h.update(sni.as_bytes());
        h.update(client_random);
        *h.finalize().as_bytes()
    }

    pub fn build_client_hello(
        psk: &[u8],
        isn_c: u32,
        isn_s: u32,
        sni: &str,
        client_random: [u8; 32],
    ) -> Vec<u8> {
        let session_id = Self::compute_session_id_tag(psk, isn_c, isn_s, sni, &client_random);
        let mut body = Vec::with_capacity(256);
        body.extend_from_slice(&TLS_LEGACY_RECORD_VER);
        body.extend_from_slice(&client_random);
        body.push(32);
        body.extend_from_slice(&session_id);
        let suites: &[u16] = &[0x1301, 0x1302, 0x1303, 0xc02f, 0xc02b];
        body.extend_from_slice(&((suites.len() * 2) as u16).to_be_bytes());
        for s in suites {
            body.extend_from_slice(&s.to_be_bytes());
        }
        body.push(1);
        body.push(0);

        let mut exts = Vec::with_capacity(128);
        let name_bytes = sni.as_bytes();
        let list_len = 3 + name_bytes.len();
        let ext_len = 2 + list_len;
        exts.extend_from_slice(&0x0000u16.to_be_bytes());
        exts.extend_from_slice(&(ext_len as u16).to_be_bytes());
        exts.extend_from_slice(&(list_len as u16).to_be_bytes());
        exts.push(0x00);
        exts.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
        exts.extend_from_slice(name_bytes);
        // supported_versions = TLS 1.3
        exts.extend_from_slice(&[0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04]);

        body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
        body.extend_from_slice(&exts);

        let hs_len = body.len();
        let mut record = Vec::with_capacity(5 + 4 + hs_len);
        record.push(TLS_RECORD_HANDSHAKE);
        record.extend_from_slice(&[0x03, 0x01]);
        record.extend_from_slice(&((4 + hs_len) as u16).to_be_bytes());
        record.push(0x01);
        record.push(((hs_len >> 16) & 0xff) as u8);
        record.push(((hs_len >> 8) & 0xff) as u8);
        record.push((hs_len & 0xff) as u8);
        record.extend_from_slice(&body);
        record
    }

    pub fn verify_client_hello(
        record: &[u8],
        psk: &[u8],
        isn_c: u32,
        isn_s: u32,
        allowed_snis: &[String],
    ) -> Option<ParsedClientHello> {
        let parsed = parse_client_hello(record)?;
        if !allowed_snis.is_empty()
            && !allowed_snis
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&parsed.sni))
        {
            return None;
        }
        let expected = Self::compute_session_id_tag(psk, isn_c, isn_s, &parsed.sni, &parsed.random);
        if !ct_eq(&expected, &parsed.session_id) {
            return None;
        }
        Some(parsed)
    }

    pub fn seal_app_data(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        if plaintext.len() > self.max_payload_bytes() {
            return Err("Fake-TCP 服务端封装载荷超过 MTU 上限".to_owned());
        }
        self.tx_seq = self.tx_seq.saturating_add(1);
        let seq = self.tx_seq;
        let inner_len = 8 + plaintext.len() + 16;

        let mut out = Vec::with_capacity(5 + inner_len);
        out.push(TLS_RECORD_APP_DATA);
        out.extend_from_slice(&TLS_LEGACY_RECORD_VER);
        out.extend_from_slice(&(inner_len as u16).to_be_bytes());

        let mut cipher = plaintext.to_vec();
        apply_blake3_stream(&self.enc_key, seq, &mut cipher);

        let mac = compute_record_mac(&self.mac_key, &out[0..5], seq, &cipher);
        let hp_mask = compute_hp_mask(&self.hp_key, &mac);
        let mut masked_seq = seq.to_be_bytes();
        for i in 0..8 {
            masked_seq[i] ^= hp_mask[i];
        }

        out.extend_from_slice(&masked_seq);
        out.extend_from_slice(&cipher);
        out.extend_from_slice(&mac);
        Ok(out)
    }

    pub fn open_app_data(&mut self, record: &[u8]) -> Result<Vec<u8>, String> {
        if record.len() < TLS_APP_DATA_OVERHEAD {
            return Err("TLS 1.3 AppData 记录过短".to_owned());
        }
        if record[0] != TLS_RECORD_APP_DATA || record[1..3] != TLS_LEGACY_RECORD_VER {
            return Err("非法 TLS 1.3 AppData 记录头".to_owned());
        }
        let body_len = usize::from(u16::from_be_bytes([record[3], record[4]]));
        if 5 + body_len != record.len() || body_len < 24 {
            return Err("TLS 1.3 记录长度不匹配".to_owned());
        }
        let masked_seq = &record[5..13];
        let mac_start = record.len() - 16;
        let cipher = &record[13..mac_start];
        let mac = &record[mac_start..];

        let hp_mask = compute_hp_mask(&self.hp_key, mac);
        let mut seq_bytes = [0u8; 8];
        for i in 0..8 {
            seq_bytes[i] = masked_seq[i] ^ hp_mask[i];
        }
        let seq = u64::from_be_bytes(seq_bytes);

        let expected_mac = compute_record_mac(&self.mac_key, &record[0..5], seq, cipher);
        if !ct_eq(&expected_mac, mac) {
            return Err("TLS 1.3 记录认证 MAC 校验失败".to_owned());
        }
        if !self.rx_replay.check_and_accept(seq) {
            return Err("检测到重放或超窗过期 Fake-TCP 帧".to_owned());
        }

        let mut plain = cipher.to_vec();
        apply_blake3_stream(&self.enc_key, seq, &mut plain);
        Ok(plain)
    }
}

/// 进程内有限容量 `ClientHello.random` 防重放缓存。
#[derive(Default)]
struct HandshakeReplayGuard {
    seen: Mutex<VecDeque<[u8; 32]>>,
}

impl HandshakeReplayGuard {
    fn accept_once(&self, random: [u8; 32]) -> bool {
        let mut guard = self
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.iter().any(|item| ct_eq(item, &random)) {
            return false;
        }
        if guard.len() >= REPLAY_CACHE_CAPACITY {
            guard.pop_front();
        }
        guard.push_back(random);
        true
    }
}

/// 运行中的嵌入式 Fake-TCP TLS 1.3 隐蔽承载监听器句柄（支持 Linux `SOCK_RAW` 原始帧监听 + 标准 TCP 兜底）。
pub struct EmbeddedFakeTcpStealth {
    bound_addr: Option<SocketAddr>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
    raw_listener: Option<crate::faketcp_raw::EmbeddedFakeTcpRawListener>,
}

impl EmbeddedFakeTcpStealth {
    /// 按可选绑定地址与预共享密钥启动隐蔽监听器（无上游桥接目标，适用于单测与纯探活模式）。
    pub async fn start(
        bind_addr: Option<SocketAddr>,
        psk: Option<&str>,
        allowed_snis: &[String],
    ) -> Self {
        Self::start_with_upstream(bind_addr, psk, allowed_snis, None).await
    }

    /// 启动带本机白名单上游（仅允许回环地址，杜绝 SSRF）的 Fake-TCP TLS 1.3 真实数据面隧道监听器。
    pub async fn start_with_upstream(
        bind_addr: Option<SocketAddr>,
        psk: Option<&str>,
        allowed_snis: &[String],
        local_upstream: Option<SocketAddr>,
    ) -> Self {
        let (Some(addr), Some(psk_str)) = (bind_addr, psk.map(str::trim).filter(|s| !s.is_empty()))
        else {
            return Self {
                bound_addr: None,
                shutdown_tx: None,
                task: None,
                raw_listener: None,
            };
        };

        // 严格防 SSRF 不变量：只允许桥接本机回环地址，绝不允许转发任意外网/内网 IP。
        let safe_upstream = local_upstream.filter(|u| u.ip().is_loopback());

        let listener = match TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(err) => {
                warn!(%addr, %err, "绑定 Fake-TCP TLS 1.3 隐蔽监听端口失败，已降级跳过");
                return Self {
                    bound_addr: None,
                    shutdown_tx: None,
                    task: None,
                    raw_listener: None,
                };
            }
        };
        let local_addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => {
                warn!(%err, "读取 Fake-TCP 隐蔽监听端口失败，已降级跳过");
                return Self {
                    bound_addr: None,
                    shutdown_tx: None,
                    task: None,
                    raw_listener: None,
                };
            }
        };

        let psk_bytes = Arc::new(psk_str.as_bytes().to_vec());
        let snis = Arc::new(if allowed_snis.is_empty() {
            vec!["www.microsoft.com".to_owned()]
        } else {
            allowed_snis.to_vec()
        });
        let replay_guard = Arc::new(HandshakeReplayGuard::default());
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let raw_listener = crate::faketcp_raw::EmbeddedFakeTcpRawListener::try_start(
            local_addr.port(),
            Arc::clone(&psk_bytes),
            Arc::clone(&snis),
            safe_upstream,
        );

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, peer)) => {
                                let psk_c = Arc::clone(&psk_bytes);
                                let snis_c = Arc::clone(&snis);
                                let replay_c = Arc::clone(&replay_guard);
                                tokio::spawn(async move {
                                    handle_stealth_connection(
                                        stream,
                                        peer,
                                        &psk_c,
                                        &snis_c,
                                        &replay_c,
                                        safe_upstream,
                                    )
                                    .await;
                                });
                            }
                            Err(err) => {
                                debug!(%err, "Fake-TCP 隐蔽监听器 accept 忽略瞬态错误");
                            }
                        }
                    }
                }
            }
        });

        info!(
            faketcp_bind = %local_addr,
            relay_upstream = ?safe_upstream,
            "Fake-TCP TLS 1.3 隐蔽伪装承载监听器已就绪（抗主动探测静默丢弃 + 数据面隧道转发）"
        );
        Self {
            bound_addr: Some(local_addr),
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
            raw_listener: Some(raw_listener),
        }
    }

    pub fn bound_addr(&self) -> Option<SocketAddr> {
        self.bound_addr
    }

    pub fn port(&self) -> Option<u16> {
        self.bound_addr.map(|addr| addr.port())
    }

    pub async fn shutdown(mut self) {
        if let Some(raw) = self.raw_listener.take() {
            raw.shutdown().await;
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

async fn handle_stealth_connection(
    stream: TcpStream,
    peer: SocketAddr,
    psk: &[u8],
    allowed_snis: &[String],
    replay_guard: &HandshakeReplayGuard,
    local_upstream: Option<SocketAddr>,
) {
    let _ = stream.set_nodelay(true);
    let Ok(Ok(hello_record)) = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        read_tls_record(&stream, MAX_CLIENT_HELLO_BYTES),
    )
    .await
    else {
        debug!(%peer, "Fake-TCP 首包握手超时或畸形，已静默断连");
        return;
    };

    let Some(parsed) =
        StealthRecordCodec::verify_client_hello(&hello_record, psk, 0, 0, allowed_snis)
    else {
        debug!(%peer, "Fake-TCP TLS 1.3 ClientHello 鉴权或 SNI 门禁未通过，已静默断连");
        return;
    };

    if !replay_guard.accept_once(parsed.random) {
        debug!(%peer, "检测到 Fake-TCP ClientHello 重放攻击，已静默断连");
        return;
    }

    let mut codec = StealthRecordCodec::from_handshake(psk, 0, 0, &parsed.sni, &parsed.random);

    loop {
        let Ok(Ok(record)) = tokio::time::timeout(
            IDLE_READ_TIMEOUT,
            read_tls_record(&stream, MAX_APP_DATA_RECORD_BYTES),
        )
        .await
        else {
            break;
        };
        let Ok(plain) = codec.open_app_data(&record) else {
            debug!(%peer, "Fake-TCP AppData MAC 校验失败或重放，已静默断连");
            break;
        };

        if plain.len() >= 5 && &plain[..4] == TUNNEL_MAGIC {
            match plain[4] {
                TUNNEL_OP_OPEN_RELAY => {
                    let Some(target) = local_upstream else {
                        let _ =
                            send_tunnel_frame(&stream, &mut codec, TUNNEL_OP_CLOSE, b"NO_UPSTREAM")
                                .await;
                        break;
                    };
                    let Ok(upstream) = TcpStream::connect(target).await else {
                        let _ =
                            send_tunnel_frame(&stream, &mut codec, TUNNEL_OP_CLOSE, b"DIAL_FAILED")
                                .await;
                        break;
                    };
                    let _ = upstream.set_nodelay(true);
                    if send_tunnel_frame(&stream, &mut codec, TUNNEL_OP_OPEN_RELAY, b"OK")
                        .await
                        .is_err()
                    {
                        break;
                    }
                    run_bidirectional_tunnel(stream, upstream, codec, peer).await;
                    return;
                }
                TUNNEL_OP_KEEPALIVE => {
                    if send_tunnel_frame(&stream, &mut codec, TUNNEL_OP_KEEPALIVE, &[])
                        .await
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                TUNNEL_OP_CLOSE => break,
                _ => break,
            }
        }

        let mut reply_plain = Vec::with_capacity((4 + plain.len()).min(codec.max_payload_bytes()));
        reply_plain.extend_from_slice(b"ACK:");
        let take = codec.max_payload_bytes().saturating_sub(4).min(plain.len());
        reply_plain.extend_from_slice(&plain[..take]);
        let Ok(sealed) = codec.seal_app_data(&reply_plain) else {
            break;
        };
        if write_all_stream(&stream, &sealed).await.is_err() {
            break;
        }
    }
}

async fn send_tunnel_frame(
    stream: &TcpStream,
    codec: &mut StealthRecordCodec,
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

/// 认证后的全双工 Fake-TCP TLS 1.3 数据面转发环（严格隔离在服务端白名单回环目标内）。
async fn run_bidirectional_tunnel(
    client_stream: TcpStream,
    upstream: TcpStream,
    mut codec: StealthRecordCodec,
    peer: SocketAddr,
) {
    let max_chunk = codec.max_payload_bytes().saturating_sub(5).max(256);
    let mut up_buf = vec![0u8; max_chunk];

    loop {
        tokio::select! {
            client_res = tokio::time::timeout(
                TUNNEL_IDLE_TIMEOUT,
                read_tls_record(&client_stream, MAX_APP_DATA_RECORD_BYTES),
            ) => {
                let Ok(Ok(record)) = client_res else {
                    break;
                };
                let Ok(plain) = codec.open_app_data(&record) else {
                    debug!(%peer, "Fake-TCP 隧道下行帧 MAC 校验失败，终止连接");
                    break;
                };
                if plain.len() < 5 || &plain[..4] != TUNNEL_MAGIC {
                    break;
                }
                match plain[4] {
                    TUNNEL_OP_DATA => {
                        if write_all_stream(&upstream, &plain[5..]).await.is_err() {
                            let _ = send_tunnel_frame(&client_stream, &mut codec, TUNNEL_OP_CLOSE, b"UP_EOF").await;
                            break;
                        }
                    }
                    TUNNEL_OP_KEEPALIVE => {
                        if send_tunnel_frame(&client_stream, &mut codec, TUNNEL_OP_KEEPALIVE, &[]).await.is_err() {
                            break;
                        }
                    }
                    TUNNEL_OP_CLOSE => break,
                    _ => break,
                }
            }
            up_res = upstream.readable() => {
                if up_res.is_err() {
                    let _ = send_tunnel_frame(&client_stream, &mut codec, TUNNEL_OP_CLOSE, b"UP_ERR").await;
                    break;
                }
                match upstream.try_read(&mut up_buf) {
                    Ok(0) => {
                        let _ = send_tunnel_frame(&client_stream, &mut codec, TUNNEL_OP_CLOSE, b"EOF").await;
                        break;
                    }
                    Ok(n) => {
                        if send_tunnel_frame(&client_stream, &mut codec, TUNNEL_OP_DATA, &up_buf[..n])
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(_) => {
                        let _ = send_tunnel_frame(&client_stream, &mut codec, TUNNEL_OP_CLOSE, b"UP_ERR").await;
                        break;
                    }
                }
            }
        }
    }
}

async fn read_tls_record(stream: &TcpStream, max_body: usize) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 5];
    read_exact_stream(stream, &mut header).await?;
    let body_len = usize::from(u16::from_be_bytes([header[3], header[4]]));
    if body_len == 0 || body_len > max_body {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TLS record length out of bounds",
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
            Ok(n) => {
                buf = &mut buf[n..];
            }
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
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "write zero bytes to stream",
                ));
            }
            Ok(n) => {
                buf = &buf[n..];
            }
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn derive_subkey(root: &[u8; 32], label: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_keyed(root);
    h.update(label);
    *h.finalize().as_bytes()
}

fn apply_blake3_stream(key: &[u8; 32], seq: u64, buf: &mut [u8]) {
    let mut h = blake3::Hasher::new_keyed(key);
    h.update(b"nndesk-faketcp-stream-v1:");
    h.update(&seq.to_be_bytes());
    let mut reader = h.finalize_xof();
    let mut mask = vec![0u8; buf.len()];
    reader.fill(&mut mask);
    for (b, m) in buf.iter_mut().zip(mask.iter()) {
        *b ^= *m;
    }
}

fn compute_record_mac(mac_key: &[u8; 32], header: &[u8], seq: u64, cipher: &[u8]) -> [u8; 16] {
    let mut h = blake3::Hasher::new_keyed(mac_key);
    h.update(b"nndesk-faketcp-mac-v1:");
    h.update(header);
    h.update(&seq.to_be_bytes());
    h.update(cipher);
    let full = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full.as_bytes()[..16]);
    out
}

fn compute_hp_mask(hp_key: &[u8; 32], mac: &[u8]) -> [u8; 8] {
    let mut h = blake3::Hasher::new_keyed(hp_key);
    h.update(b"nndesk-faketcp-hp-v1:");
    h.update(mac);
    let full = h.finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&full.as_bytes()[..8]);
    out
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_client_hello(record: &[u8]) -> Option<ParsedClientHello> {
    if record.len() < 5 + 4 + 34 {
        return None;
    }
    if record[0] != TLS_RECORD_HANDSHAKE || record[1] != 0x03 {
        return None;
    }
    let rec_len = usize::from(u16::from_be_bytes([record[3], record[4]]));
    if 5 + rec_len != record.len() || rec_len < 4 {
        return None;
    }
    let hs = &record[5..];
    if hs[0] != 0x01 {
        return None;
    }
    let hs_len = (usize::from(hs[1]) << 16) | (usize::from(hs[2]) << 8) | usize::from(hs[3]);
    if 4 + hs_len != hs.len() {
        return None;
    }
    let body = &hs[4..];
    if body.len() < 35 {
        return None;
    }
    let mut pos = 2;
    let mut random = [0u8; 32];
    random.copy_from_slice(&body[pos..pos + 32]);
    pos += 32;

    let sid_len = usize::from(*body.get(pos)?);
    pos += 1;
    if sid_len != 32 || pos + 32 > body.len() {
        return None;
    }
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&body[pos..pos + 32]);
    pos += 32;

    let cs_len = usize::from(u16::from_be_bytes([*body.get(pos)?, *body.get(pos + 1)?]));
    pos += 2 + cs_len;
    let comp_len = usize::from(*body.get(pos)?);
    pos += 1 + comp_len;
    let ext_total = usize::from(u16::from_be_bytes([*body.get(pos)?, *body.get(pos + 1)?]));
    pos += 2;
    let ext_end = pos + ext_total;
    if ext_end > body.len() {
        return None;
    }

    let mut sni = None;
    while pos + 4 <= ext_end {
        let ext_type = u16::from_be_bytes([body[pos], body[pos + 1]]);
        let ext_len = usize::from(u16::from_be_bytes([body[pos + 2], body[pos + 3]]));
        pos += 4;
        if pos + ext_len > ext_end {
            return None;
        }
        if ext_type == 0x0000 && ext_len >= 5 {
            let name_type = body[pos + 2];
            let name_len = usize::from(u16::from_be_bytes([body[pos + 3], body[pos + 4]]));
            if name_type == 0x00
                && 5 + name_len <= ext_len
                && let Ok(host) = std::str::from_utf8(&body[pos + 5..pos + 5 + name_len])
            {
                sni = Some(host.to_owned());
            }
        }
        pos += ext_len;
    }
    Some(ParsedClientHello {
        sni: sni?,
        random,
        session_id,
    })
}
