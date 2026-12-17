//! 服务端真实原始报文 Fake-TCP（`AF_INET` + `SOCK_RAW` + `IPPROTO_TCP` + `IP_HDRINCL`）监听器：
//! - 与客户端 `nndesk_transport::faketcp_raw` / `faketcp_stealth` 逐字节对齐；
//! - 响应真实 `SYN` → 下发 `SYN-ACK` → 校验绑定 `(ISN_c, ISN_s)` 的 `ACK + TLS 1.3 ClientHello`；
//! - 认证通过后进入 `17 03 03` TLS 1.3 AppData 双向隧道，支持 `ACK:` 探活与 `FTUN OpenRelay` 转发至本机回环 Relay；
//! - 非 Linux 或未授予 `CAP_NET_RAW` 权限时静默跳过，由同端口标准 TLS-over-TCP 监听器无缝兜底。
//!
//! @author kongweiguang

#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(target_os = "linux")]
use std::time::Duration;

use tokio::{sync::oneshot, task::JoinHandle};
#[cfg(target_os = "linux")]
use tracing::{debug, info};

use crate::faketcp_stealth::StealthRecordCodec;
#[cfg(target_os = "linux")]
use crate::faketcp_stealth::{
    TUNNEL_MAGIC, TUNNEL_OP_CLOSE, TUNNEL_OP_DATA, TUNNEL_OP_KEEPALIVE, TUNNEL_OP_OPEN_RELAY,
};

#[cfg(target_os = "linux")]
const TCP_FLAG_FIN: u8 = 0x01;
const TCP_FLAG_SYN: u8 = 0x02;
#[cfg(target_os = "linux")]
const TCP_FLAG_RST: u8 = 0x04;
const TCP_FLAG_PSH: u8 = 0x08;
const TCP_FLAG_ACK: u8 = 0x10;
#[cfg(target_os = "linux")]
const RAW_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// 解析或编码的 IPv4 + TCP 原始报文（与客户端 `FakeTcpPacket` 逐字节兼容）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerRawTcpPacket {
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub payload: Vec<u8>,
}

impl ServerRawTcpPacket {
    pub fn encode_ipv4(&self) -> Vec<u8> {
        let is_syn = (self.flags & TCP_FLAG_SYN) != 0;
        let tcp_options: &[u8] = if is_syn {
            &[
                0x02, 0x04, 0x05, 0xb4, 0x04, 0x02, 0x01, 0x03, 0x03, 0x07, 0x01, 0x01,
            ]
        } else {
            &[]
        };
        let tcp_hdr_len = 20 + tcp_options.len();
        let total_len = 20 + tcp_hdr_len + self.payload.len();
        let mut buf = vec![0u8; total_len];
        buf[0] = 0x45;
        buf[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
        buf[4..6].copy_from_slice(&((self.seq & 0xffff) as u16).to_be_bytes());
        buf[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
        buf[8] = 64;
        buf[9] = 6;
        buf[12..16].copy_from_slice(&self.src_ip.octets());
        buf[16..20].copy_from_slice(&self.dst_ip.octets());
        let ip_csum = rfc1071_checksum(&buf[0..20]);
        buf[10..12].copy_from_slice(&ip_csum.to_be_bytes());

        let tcp = &mut buf[20..];
        tcp[0..2].copy_from_slice(&self.src_port.to_be_bytes());
        tcp[2..4].copy_from_slice(&self.dst_port.to_be_bytes());
        tcp[4..8].copy_from_slice(&self.seq.to_be_bytes());
        tcp[8..12].copy_from_slice(&self.ack.to_be_bytes());
        tcp[12] = ((tcp_hdr_len / 4) as u8) << 4;
        tcp[13] = self.flags;
        tcp[14..16].copy_from_slice(&self.window.to_be_bytes());
        if !tcp_options.is_empty() {
            tcp[20..20 + tcp_options.len()].copy_from_slice(tcp_options);
        }
        tcp[tcp_hdr_len..].copy_from_slice(&self.payload);
        let tcp_csum = tcp_ipv4_checksum(self.src_ip, self.dst_ip, tcp);
        tcp[16..18].copy_from_slice(&tcp_csum.to_be_bytes());
        buf
    }

    pub fn decode_ipv4(frame: &[u8]) -> Option<Self> {
        if frame.len() < 40 || (frame[0] >> 4) != 4 || frame[9] != 6 {
            return None;
        }
        let ihl = usize::from(frame[0] & 0x0f) * 4;
        let ip_total_len = usize::from(u16::from_be_bytes([frame[2], frame[3]]));
        if ihl < 20 || ip_total_len < ihl + 20 || ip_total_len > frame.len() {
            return None;
        }
        let src_ip = Ipv4Addr::new(frame[12], frame[13], frame[14], frame[15]);
        let dst_ip = Ipv4Addr::new(frame[16], frame[17], frame[18], frame[19]);
        let tcp = &frame[ihl..ip_total_len];
        let tcp_hdr_len = usize::from(tcp[12] >> 4) * 4;
        if tcp_hdr_len < 20 || tcp_hdr_len > tcp.len() {
            return None;
        }
        Some(Self {
            src_ip,
            dst_ip,
            src_port: u16::from_be_bytes([tcp[0], tcp[1]]),
            dst_port: u16::from_be_bytes([tcp[2], tcp[3]]),
            seq: u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]),
            ack: u32::from_be_bytes([tcp[8], tcp[9], tcp[10], tcp[11]]),
            flags: tcp[13],
            window: u16::from_be_bytes([tcp[14], tcp[15]]),
            payload: tcp[tcp_hdr_len..].to_vec(),
        })
    }
}

fn rfc1071_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0usize;
    while i + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    if i < data.len() {
        sum += u32::from(data[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn tcp_ipv4_checksum(src_ip: Ipv4Addr, dst_ip: Ipv4Addr, tcp: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let s = src_ip.octets();
    let d = dst_ip.octets();
    sum += u32::from(u16::from_be_bytes([s[0], s[1]]));
    sum += u32::from(u16::from_be_bytes([s[2], s[3]]));
    sum += u32::from(u16::from_be_bytes([d[0], d[1]]));
    sum += u32::from(u16::from_be_bytes([d[2], d[3]]));
    sum += 6u32 + tcp.len() as u32;
    let mut i = 0usize;
    while i + 1 < tcp.len() {
        sum += u32::from(u16::from_be_bytes([tcp[i], tcp[i + 1]]));
        i += 2;
    }
    if i < tcp.len() {
        sum += u32::from(tcp[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// 单个原始 Fake-TCP 服务端连接状态机（支持测试直接驱动与 Linux `SOCK_RAW` 运行时复用）。
pub struct RawServerPeerState {
    pub local_ip: Ipv4Addr,
    pub local_port: u16,
    pub peer_ip: Ipv4Addr,
    pub peer_port: u16,
    pub client_isn: u32,
    pub server_isn: u32,
    pub snd_nxt: u32,
    pub rcv_nxt: u32,
    pub codec: Option<StealthRecordCodec>,
    pub last_seen: Instant,
    pub upstream_tx: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
}

impl RawServerPeerState {
    pub fn on_syn(syn: &ServerRawTcpPacket, server_isn: u32) -> (Self, ServerRawTcpPacket) {
        let state = Self {
            local_ip: syn.dst_ip,
            local_port: syn.dst_port,
            peer_ip: syn.src_ip,
            peer_port: syn.src_port,
            client_isn: syn.seq,
            server_isn,
            snd_nxt: server_isn.wrapping_add(1),
            rcv_nxt: syn.seq.wrapping_add(1),
            codec: None,
            last_seen: Instant::now(),
            upstream_tx: None,
        };
        let syn_ack = ServerRawTcpPacket {
            src_ip: state.local_ip,
            dst_ip: state.peer_ip,
            src_port: state.local_port,
            dst_port: state.peer_port,
            seq: server_isn,
            ack: state.rcv_nxt,
            flags: TCP_FLAG_SYN | TCP_FLAG_ACK,
            window: 65_535,
            payload: Vec::new(),
        };
        (state, syn_ack)
    }

    pub fn try_authenticate_hello(
        &mut self,
        pkt: &ServerRawTcpPacket,
        psk: &[u8],
        allowed_snis: &[String],
    ) -> bool {
        if (pkt.flags & TCP_FLAG_ACK) == 0 || pkt.ack != self.snd_nxt || pkt.payload.is_empty() {
            return false;
        }
        let Some(parsed) = StealthRecordCodec::verify_client_hello(
            &pkt.payload,
            psk,
            self.client_isn,
            self.server_isn,
            allowed_snis,
        ) else {
            return false;
        };
        self.rcv_nxt = pkt.seq.wrapping_add(pkt.payload.len() as u32);
        self.codec = Some(StealthRecordCodec::from_handshake(
            psk,
            self.client_isn,
            self.server_isn,
            &parsed.sni,
            &parsed.random,
        ));
        self.last_seen = Instant::now();
        true
    }

    pub fn seal_reply_packet(&mut self, plaintext: &[u8]) -> Option<ServerRawTcpPacket> {
        let sealed = self.codec.as_mut()?.seal_app_data(plaintext).ok()?;
        let seq = self.snd_nxt;
        self.snd_nxt = self.snd_nxt.wrapping_add(sealed.len() as u32);
        Some(ServerRawTcpPacket {
            src_ip: self.local_ip,
            dst_ip: self.peer_ip,
            src_port: self.local_port,
            dst_port: self.peer_port,
            seq,
            ack: self.rcv_nxt,
            flags: TCP_FLAG_PSH | TCP_FLAG_ACK,
            window: 65_535,
            payload: sealed,
        })
    }
}

/// 服务端原始报文 Fake-TCP 监听器句柄（仅在具备 `CAP_NET_RAW` 的 Linux 宿主机激活）。
pub struct EmbeddedFakeTcpRawListener {
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl EmbeddedFakeTcpRawListener {
    pub fn try_start(
        listen_port: u16,
        psk: Arc<Vec<u8>>,
        allowed_snis: Arc<Vec<String>>,
        safe_upstream: Option<SocketAddr>,
    ) -> Self {
        #[cfg(target_os = "linux")]
        {
            linux_raw::try_start_linux(listen_port, psk, allowed_snis, safe_upstream)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (listen_port, psk, allowed_snis, safe_upstream);
            Self {
                shutdown_tx: None,
                task: None,
            }
        }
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

#[allow(dead_code)]
fn next_server_isn(salt: u64) -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(b"nndesk-faketcp-srv-isn-v1:");
    h.update(&nanos.to_le_bytes());
    h.update(&salt.to_le_bytes());
    let b = h.finalize();
    let raw = b.as_bytes();
    u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) | 0x0001_0001
}

#[cfg(target_os = "linux")]
mod linux_raw {
    use super::*;
    use std::{ffi::c_void, mem::size_of};
    use tokio::net::TcpStream;

    const AF_INET: i32 = 2;
    const SOCK_RAW: i32 = 3;
    const IPPROTO_IP: i32 = 0;
    const IPPROTO_TCP: i32 = 6;
    const IP_HDRINCL: i32 = 3;
    const SOL_SOCKET: i32 = 1;
    const SO_RCVTIMEO: i32 = 20;

    #[repr(C)]
    struct TimeVal {
        tv_sec: i64,
        tv_usec: i64,
    }

    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: u32,
        sin_zero: [u8; 8],
    }

    unsafe extern "C" {
        fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
        fn setsockopt(fd: i32, level: i32, optname: i32, optval: *const c_void, optlen: u32)
            -> i32;
        fn sendto(
            fd: i32,
            buf: *const c_void,
            len: usize,
            flags: i32,
            addr: *const SockAddrIn,
            addrlen: u32,
        ) -> isize;
        fn recvfrom(
            fd: i32,
            buf: *mut c_void,
            len: usize,
            flags: i32,
            src_addr: *mut c_void,
            addrlen: *mut u32,
        ) -> isize;
        fn close(fd: i32) -> i32;
    }

    fn send_raw_ipv4(fd: i32, pkt: &ServerRawTcpPacket) {
        let wire = pkt.encode_ipv4();
        let dst = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: 0,
            sin_addr: u32::from_ne_bytes(pkt.dst_ip.octets()),
            sin_zero: [0; 8],
        };
        unsafe {
            let _ = sendto(
                fd,
                wire.as_ptr().cast::<c_void>(),
                wire.len(),
                0,
                &dst,
                size_of::<SockAddrIn>() as u32,
            );
        }
    }

    pub(super) fn try_start_linux(
        listen_port: u16,
        psk: Arc<Vec<u8>>,
        allowed_snis: Arc<Vec<String>>,
        safe_upstream: Option<SocketAddr>,
    ) -> EmbeddedFakeTcpRawListener {
        let fd = unsafe { socket(AF_INET, SOCK_RAW, IPPROTO_TCP) };
        if fd < 0 {
            debug!("未具备 CAP_NET_RAW，跳过服务端原始 Fake-TCP 监听器（使用 TLS-over-TCP 兜底）");
            return EmbeddedFakeTcpRawListener {
                shutdown_tx: None,
                task: None,
            };
        }
        let one: i32 = 1;
        let rc = unsafe {
            setsockopt(
                fd,
                IPPROTO_IP,
                IP_HDRINCL,
                (&one as *const i32).cast::<c_void>(),
                size_of::<i32>() as u32,
            )
        };
        if rc != 0 {
            unsafe {
                let _ = close(fd);
            }
            return EmbeddedFakeTcpRawListener {
                shutdown_tx: None,
                task: None,
            };
        }
        let tv = TimeVal {
            tv_sec: 0,
            tv_usec: 10_000,
        };
        unsafe {
            let _ = setsockopt(
                fd,
                SOL_SOCKET,
                SO_RCVTIMEO,
                (&tv as *const TimeVal).cast::<c_void>(),
                size_of::<TimeVal>() as u32,
            );
        }

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let rt_handle = tokio::runtime::Handle::current();
        let task = tokio::task::spawn_blocking(move || {
            let mut peers: HashMap<(Ipv4Addr, u16), RawServerPeerState> = HashMap::new();
            let (out_tx, mut out_rx) =
                tokio::sync::mpsc::channel::<((Ipv4Addr, u16), Vec<u8>)>(256);
            let mut buf = vec![0u8; 4096];
            let mut salt = 1u64;

            loop {
                if shutdown_rx.try_recv().is_ok() {
                    break;
                }
                while let Ok((key, data)) = out_rx.try_recv() {
                    if let Some(peer) = peers.get_mut(&key) {
                        let mut frame = Vec::with_capacity(5 + data.len());
                        frame.extend_from_slice(TUNNEL_MAGIC);
                        frame.push(TUNNEL_OP_DATA);
                        frame.extend_from_slice(&data);
                        if let Some(pkt) = peer.seal_reply_packet(&frame) {
                            send_raw_ipv4(fd, &pkt);
                        }
                    }
                }
                peers.retain(|_, p| p.last_seen.elapsed() < RAW_SESSION_IDLE_TIMEOUT);

                let n = unsafe {
                    recvfrom(
                        fd,
                        buf.as_mut_ptr().cast::<c_void>(),
                        buf.len(),
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                if n <= 0 {
                    continue;
                }
                let Some(pkt) = ServerRawTcpPacket::decode_ipv4(&buf[..n as usize]) else {
                    continue;
                };
                if pkt.dst_port != listen_port {
                    continue;
                }
                let key = (pkt.src_ip, pkt.src_port);
                if (pkt.flags & TCP_FLAG_SYN) != 0 && (pkt.flags & TCP_FLAG_ACK) == 0 {
                    salt = salt.wrapping_add(1);
                    let (state, syn_ack) = RawServerPeerState::on_syn(&pkt, next_server_isn(salt));
                    peers.insert(key, state);
                    send_raw_ipv4(fd, &syn_ack);
                    continue;
                }
                let Some(peer) = peers.get_mut(&key) else {
                    continue;
                };
                if (pkt.flags & (TCP_FLAG_RST | TCP_FLAG_FIN)) != 0 {
                    peers.remove(&key);
                    continue;
                }
                peer.last_seen = Instant::now();
                if peer.codec.is_none() {
                    if !peer.try_authenticate_hello(&pkt, &psk, &allowed_snis) {
                        peers.remove(&key);
                    }
                    continue;
                }
                if pkt.payload.is_empty() {
                    continue;
                }
                peer.rcv_nxt = pkt.seq.wrapping_add(pkt.payload.len() as u32);
                let Ok(plain) = peer
                    .codec
                    .as_mut()
                    .expect("codec checked")
                    .open_app_data(&pkt.payload)
                else {
                    peers.remove(&key);
                    continue;
                };
                if plain.len() >= 5 && &plain[..4] == TUNNEL_MAGIC {
                    match plain[4] {
                        TUNNEL_OP_OPEN_RELAY => {
                            let Some(target) = safe_upstream else {
                                let mut err_f = Vec::from(TUNNEL_MAGIC.as_slice());
                                err_f.push(TUNNEL_OP_CLOSE);
                                err_f.extend_from_slice(b"NO_UPSTREAM");
                                if let Some(reply) = peer.seal_reply_packet(&err_f) {
                                    send_raw_ipv4(fd, &reply);
                                }
                                peers.remove(&key);
                                continue;
                            };
                            let (in_tx, mut in_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
                            peer.upstream_tx = Some(in_tx);
                            let out_tx_c = out_tx.clone();
                            rt_handle.spawn(async move {
                                let Ok(stream) = TcpStream::connect(target).await else {
                                    return;
                                };
                                let _ = stream.set_nodelay(true);
                                let mut rbuf = vec![0u8; 1200];
                                loop {
                                    tokio::select! {
                                        maybe_in = in_rx.recv() => {
                                            let Some(bytes) = maybe_in else { break; };
                                            let mut off = 0usize;
                                            while off < bytes.len() {
                                                if stream.writable().await.is_err() { return; }
                                                match stream.try_write(&bytes[off..]) {
                                                    Ok(0) => return,
                                                    Ok(w) => off += w,
                                                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                                                    Err(_) => return,
                                                }
                                            }
                                        }
                                        ready = stream.readable() => {
                                            if ready.is_err() { break; }
                                            match stream.try_read(&mut rbuf) {
                                                Ok(0) => break,
                                                Ok(nr) => {
                                                    if out_tx_c.send((key, rbuf[..nr].to_vec())).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                                                Err(_) => break,
                                            }
                                        }
                                    }
                                }
                            });
                            let mut ok_f = Vec::from(TUNNEL_MAGIC.as_slice());
                            ok_f.push(TUNNEL_OP_OPEN_RELAY);
                            ok_f.extend_from_slice(b"OK");
                            if let Some(reply) = peer.seal_reply_packet(&ok_f) {
                                send_raw_ipv4(fd, &reply);
                            }
                        }
                        TUNNEL_OP_DATA => {
                            if let Some(ref tx) = peer.upstream_tx {
                                let _ = tx.try_send(plain[5..].to_vec());
                            }
                        }
                        TUNNEL_OP_KEEPALIVE => {
                            let mut ka = Vec::from(TUNNEL_MAGIC.as_slice());
                            ka.push(TUNNEL_OP_KEEPALIVE);
                            if let Some(reply) = peer.seal_reply_packet(&ka) {
                                send_raw_ipv4(fd, &reply);
                            }
                        }
                        TUNNEL_OP_CLOSE => {
                            peers.remove(&key);
                        }
                        _ => {}
                    }
                    continue;
                }
                let mut ack_reply = Vec::with_capacity(4 + plain.len());
                ack_reply.extend_from_slice(b"ACK:");
                ack_reply.extend_from_slice(&plain[..plain.len().min(1024)]);
                if let Some(reply) = peer.seal_reply_packet(&ack_reply) {
                    send_raw_ipv4(fd, &reply);
                }
            }
            unsafe {
                let _ = close(fd);
            }
        });

        info!(
            listen_port,
            "服务端真实原始报文 Fake-TCP (SOCK_RAW) 监听器已启动"
        );
        EmbeddedFakeTcpRawListener {
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        }
    }
}
