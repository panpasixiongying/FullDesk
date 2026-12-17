//! 真实原始报文 Fake-TCP 数据面：
//! - Windows 通过动态加载 `Npcap (wpcap.dll)` + `iphlpapi.dll`（`GetBestRoute` / `SendARP` / `GetIfEntry`）
//!   构造真实 Ethernet II / Loopback + IPv4 + TCP 原始帧并安装内核 BPF 过滤器，**零编译期外部依赖**；
//! - Linux 通过 `AF_INET` + `SOCK_RAW` + `IPPROTO_TCP` + `IP_HDRINCL` 直接收发原始 IPv4/TCP 报文（需 `CAP_NET_RAW`）；
//! - 完整驱动 `FakeTcpSession` 三次握手（`SYN → SYN-ACK → ACK+ClientHello`），将真实 `ISN_c` / `ISN_s` 绑定进
//!   `Tls13StealthCodec` 密钥派生与 `SessionID` 认证标签，数据面零内核 TCP 重传、零队头阻塞；
//! - 宿主机缺少 Npcap / `CAP_NET_RAW` 或对端未开启原始帧监听时，由调用方在超时窗口内自动无感回退至 TLS-over-TCP 隧道。
//!
//! @author kongweiguang

#[cfg(target_os = "linux")]
#[path = "faketcp_raw_linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "faketcp_raw_win.rs"]
mod platform;

use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::atomic::{AtomicU16, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use nndesk_domain::TlsFingerprintPreset;

use crate::faketcp_stealth::{
    FakeTcpPacket, FakeTcpPhase, FakeTcpSession, TCP_FLAG_ACK, TCP_FLAG_FIN, TCP_FLAG_RST,
    TCP_FLAG_SYN, Tls13StealthCodec,
};

/// 以太网 II 帧头部长度（6B DstMAC + 6B SrcMAC + 2B EtherType）。
pub const ETHERNET_HEADER_LEN: usize = 14;
/// 以太网 IPv4 EtherType (`0x0800`)。
pub const ETHERTYPE_IPV4: u16 = 0x0800;
/// BSD / Npcap `DLT_NULL` 回环 4 字节头中的 `AF_INET`（小端 `2`）。
pub const LOOPBACK_AF_INET_LE: [u8; 4] = [2, 0, 0, 0];
/// 原始 Fake-TCP 客户端临时源端口分配起始值。
static NEXT_EPHEMERAL_PORT: AtomicU16 = AtomicU16::new(41_000);

/// 底层原始套接字/抓发包链路的数据链路层封装方式。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DataLinkEncap {
    /// 标准以太网 II 帧（Npcap `DLT_EN10MB = 1`）。
    Ethernet { src_mac: [u8; 6], dst_mac: [u8; 6] },
    /// Npcap / BSD 回环帧（`DLT_NULL = 0`，4 字节主机序 `AF_INET` 头）。
    NullLoopback,
    /// 纯三层 IPv4 原始帧（Linux `SOCK_RAW` + `IP_HDRINCL` 或 `DLT_RAW`）。
    RawIp,
}

/// 将完整 IPv4 报文按目标数据链路封装打包为可注入网卡的原始帧。
pub fn wrap_ipv4_link_frame(encap: DataLinkEncap, ipv4_packet: &[u8]) -> Vec<u8> {
    match encap {
        DataLinkEncap::Ethernet { src_mac, dst_mac } => {
            let mut frame = Vec::with_capacity(ETHERNET_HEADER_LEN + ipv4_packet.len());
            frame.extend_from_slice(&dst_mac);
            frame.extend_from_slice(&src_mac);
            frame.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
            frame.extend_from_slice(ipv4_packet);
            frame
        }
        DataLinkEncap::NullLoopback => {
            let mut frame = Vec::with_capacity(4 + ipv4_packet.len());
            frame.extend_from_slice(&LOOPBACK_AF_INET_LE);
            frame.extend_from_slice(ipv4_packet);
            frame
        }
        DataLinkEncap::RawIp => ipv4_packet.to_vec(),
    }
}

/// 从网卡捕获的原始帧中剥离数据链路层头部，返回内层 IPv4 报文切片；非 IPv4 或畸形帧返回 `None`。
pub fn unwrap_ipv4_link_frame(encap: DataLinkEncap, frame: &[u8]) -> Option<&[u8]> {
    match encap {
        DataLinkEncap::Ethernet { .. } => {
            if frame.len() < ETHERNET_HEADER_LEN + 20 {
                return None;
            }
            let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
            if ethertype == ETHERTYPE_IPV4 {
                Some(&frame[ETHERNET_HEADER_LEN..])
            } else if ethertype == 0x8100 && frame.len() >= ETHERNET_HEADER_LEN + 4 + 20 {
                let inner_type = u16::from_be_bytes([frame[16], frame[17]]);
                (inner_type == ETHERTYPE_IPV4).then_some(&frame[ETHERNET_HEADER_LEN + 4..])
            } else {
                None
            }
        }
        DataLinkEncap::NullLoopback => {
            if frame.len() < 4 + 20 {
                return None;
            }
            let family = u32::from_ne_bytes([frame[0], frame[1], frame[2], frame[3]]);
            (family == 2).then_some(&frame[4..])
        }
        DataLinkEncap::RawIp => (frame.len() >= 20).then_some(frame),
    }
}

/// Fake-TCP 实际生效的底层承载形态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FakeTcpCarrierKind {
    /// Windows Npcap 真实二层/三层原始 TCP 帧（零内核 TCP 重传）。
    RawNpcap,
    /// Linux `SOCK_RAW` + `IP_HDRINCL` 真实原始 TCP 帧（零内核 TCP 重传）。
    RawSocket,
    /// 无 Npcap/`CAP_NET_RAW` 或对端仅开放常规 TCP 监听时的 TLS 1.3 over TCP 透明回退。
    TlsOverTcpFallback,
}

impl FakeTcpCarrierKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RawNpcap => "Raw Fake-TCP (Npcap)",
            Self::RawSocket => "Raw Fake-TCP (SOCK_RAW)",
            Self::TlsOverTcpFallback => "TLS 1.3 over TCP (回退)",
        }
    }
}

/// 探测本机原始 Fake-TCP 驱动/套接字运行时是否真正可加载与可用（不仅检查文件存在）。
pub fn probe_raw_faketcp_runtime() -> Result<FakeTcpCarrierKind, String> {
    #[cfg(windows)]
    {
        platform::probe_npcap_live_ready().map(|_| FakeTcpCarrierKind::RawNpcap)
    }
    #[cfg(target_os = "linux")]
    {
        platform::probe_linux_raw_socket_ready().map(|()| FakeTcpCarrierKind::RawSocket)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err("当前操作系统不支持原始 Fake-TCP 数据面".to_owned())
    }
}

/// 原始三层报文收发抽象（供 Npcap / Linux `SOCK_RAW` 与内存回环测试共用）。
pub trait RawIpv4Transport: Send {
    fn carrier_kind(&self) -> FakeTcpCarrierKind;
    fn local_ip(&self) -> Ipv4Addr;
    fn send_ipv4(&mut self, packet: &[u8]) -> io::Result<()>;
    fn recv_ipv4(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>>;
}

/// 分配下一个非特权 Fake-TCP 本地源端口（`41000..=59999` 环形递增）。
pub fn allocate_ephemeral_port() -> u16 {
    let raw = NEXT_EPHEMERAL_PORT.fetch_add(1, Ordering::Relaxed);
    41_000 + (raw % 19_000)
}

fn generate_isn_and_random(salt: u64) -> (u32, [u8; 32]) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(b"nndesk-faketcp-raw-isn-v1:");
    h.update(&nanos.to_le_bytes());
    h.update(&salt.to_le_bytes());
    h.update(&std::process::id().to_le_bytes());
    let digest = *h.finalize().as_bytes();
    let isn = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) | 0x0001_0001;
    let mut rand_h = blake3::Hasher::new();
    rand_h.update(b"nndesk-faketcp-raw-rand-v1:");
    rand_h.update(&digest);
    (isn, *rand_h.finalize().as_bytes())
}

/// 已完成真实三次握手与 TLS 1.3 `ClientHello` 认证的原始报文 Fake-TCP 会话。
pub struct RawFakeTcpLink {
    transport: Box<dyn RawIpv4Transport>,
    session: FakeTcpSession,
    codec: Tls13StealthCodec,
    last_keepalive_at: Instant,
}

impl RawFakeTcpLink {
    /// 打开底层 Npcap / `SOCK_RAW` 句柄并与目标 IPv4 地址完成真实 Fake-TCP 三次握手 + TLS 1.3 ClientHello 认证。
    pub fn connect_live(
        remote_addr: SocketAddr,
        psk: &[u8],
        sni: &str,
        preset: TlsFingerprintPreset,
        mtu: u16,
        salt: u64,
        handshake_timeout: Duration,
    ) -> io::Result<Self> {
        let SocketAddr::V4(remote_v4) = remote_addr else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "原始 Fake-TCP 当前仅支持 IPv4 目标地址",
            ));
        };
        let local_port = allocate_ephemeral_port();
        let transport = open_platform_raw_transport(remote_v4, local_port)?;
        Self::connect_with_transport(
            transport,
            remote_v4,
            local_port,
            psk,
            sni,
            preset,
            mtu,
            salt,
            handshake_timeout,
        )
    }

    /// 使用任意 `RawIpv4Transport` 实现（生产 Npcap/`SOCK_RAW` 或测试双工管道）执行完整三次握手与密钥绑定。
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_transport(
        mut transport: Box<dyn RawIpv4Transport>,
        remote: SocketAddrV4,
        local_port: u16,
        psk: &[u8],
        sni: &str,
        preset: TlsFingerprintPreset,
        mtu: u16,
        salt: u64,
        handshake_timeout: Duration,
    ) -> io::Result<Self> {
        let (local_isn, client_random) = generate_isn_and_random(salt);
        let mut session = FakeTcpSession::new(
            transport.local_ip(),
            local_port,
            *remote.ip(),
            remote.port(),
            local_isn,
        );
        let syn_pkt = session.start_handshake();
        let syn_wire = syn_pkt.encode_ipv4();
        transport.send_ipv4(&syn_wire)?;

        let deadline = Instant::now() + handshake_timeout;
        let mut next_retry = Instant::now() + Duration::from_millis(250);
        let syn_ack = loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "原始 Fake-TCP SYN 握手等待 SYN-ACK 超时（请确认对端已启用原始 Fake-TCP 且本机已配置 RST 抑制）",
                ));
            }
            if now >= next_retry {
                let _ = transport.send_ipv4(&syn_wire);
                next_retry = now + Duration::from_millis(250);
            }
            let slice_timeout = deadline.saturating_duration_since(now).min(Duration::from_millis(40));
            let Some(raw) = transport.recv_ipv4(slice_timeout)? else {
                continue;
            };
            let Ok(pkt) = FakeTcpPacket::decode_ipv4(&raw, true) else {
                continue;
            };
            if pkt.src_ip != *remote.ip()
                || pkt.src_port != remote.port()
                || pkt.dst_port != local_port
            {
                continue;
            }
            if (pkt.flags & TCP_FLAG_RST) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "原始 Fake-TCP 收到对端 RST（可能被防火墙拦截或对端未开放原始端口）",
                ));
            }
            if (pkt.flags & (TCP_FLAG_SYN | TCP_FLAG_ACK)) == (TCP_FLAG_SYN | TCP_FLAG_ACK)
                && pkt.ack == session.snd_nxt
            {
                break pkt;
            }
        };

        let remote_isn = syn_ack.seq;
        let client_hello = Tls13StealthCodec::build_client_hello(
            psk,
            local_isn,
            remote_isn,
            sni,
            client_random,
            preset,
        );
        let ack_pkt = session
            .complete_client_handshake(&syn_ack, client_hello)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        transport.send_ipv4(&ack_pkt.encode_ipv4())?;

        let codec = Tls13StealthCodec::from_handshake(
            psk,
            local_isn,
            remote_isn,
            sni,
            &client_random,
            mtu,
        );
        Ok(Self {
            transport,
            session,
            codec,
            last_keepalive_at: Instant::now(),
        })
    }

    pub fn carrier_kind(&self) -> FakeTcpCarrierKind {
        self.transport.carrier_kind()
    }

    pub fn max_app_payload_bytes(&self) -> usize {
        self.codec.max_payload_bytes()
    }

    pub fn is_established(&self) -> bool {
        self.session.phase == FakeTcpPhase::Established
    }

    /// 将明文载荷加密封装为 TLS 1.3 `17 03 03` AppData 记录并经原始 Fake-TCP `PSH|ACK` 报文直接发往网卡。
    pub fn send_app_data(&mut self, plaintext: &[u8]) -> io::Result<()> {
        let sealed = self
            .codec
            .seal_app_data(plaintext)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
        let pkt = self
            .session
            .build_data_packet(sealed)
            .map_err(|err| io::Error::new(io::ErrorKind::BrokenPipe, err))?;
        self.transport.send_ipv4(&pkt.encode_ipv4())?;
        self.last_keepalive_at = Instant::now();
        Ok(())
    }

    /// 定期发送 0 载荷纯 `ACK` 保活包，维持企业 NAT/防火墙的 TCP `ESTABLISHED` 状态表项。
    pub fn maybe_send_keepalive(&mut self, interval: Duration) -> io::Result<()> {
        if self.last_keepalive_at.elapsed() >= interval {
            let ka = self.session.build_keepalive();
            self.transport.send_ipv4(&ka.encode_ipv4())?;
            self.last_keepalive_at = Instant::now();
        }
        Ok(())
    }

    /// 发送优雅关闭 `FIN|ACK` 原始报文。
    pub fn send_fin(&mut self) {
        let fin = FakeTcpPacket {
            src_ip: self.session.local_ip,
            dst_ip: self.session.remote_ip,
            src_port: self.session.local_port,
            dst_port: self.session.remote_port,
            seq: self.session.snd_nxt,
            ack: self.session.rcv_nxt,
            flags: TCP_FLAG_FIN | TCP_FLAG_ACK,
            window: self.session.rcv_wnd,
            payload: Vec::new(),
        };
        let _ = self.transport.send_ipv4(&fin.encode_ipv4());
    }

    /// 接收下一条经认证解密的 TLS 1.3 AppData 明文载荷；超窗伪造 `RST` 与纯 `ACK` 保活包自动静默消化。
    pub fn recv_app_data(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let remaining = deadline.saturating_duration_since(now).min(Duration::from_millis(25));
            let Some(raw) = self.transport.recv_ipv4(remaining)? else {
                continue;
            };
            let Ok(pkt) = FakeTcpPacket::decode_ipv4(&raw, true) else {
                continue;
            };
            if pkt.src_ip != self.session.remote_ip
                || pkt.src_port != self.session.remote_port
                || pkt.dst_port != self.session.local_port
            {
                continue;
            }
            if (pkt.flags & TCP_FLAG_FIN) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "原始 Fake-TCP 对端已发送 FIN 关闭连接",
                ));
            }
            let alive = self
                .session
                .on_inbound(&pkt)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            if !alive {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "原始 Fake-TCP 收到窗口内合法 RST",
                ));
            }
            if pkt.payload.is_empty() {
                continue;
            }
            if let Ok(plain) = self.codec.open_app_data(&pkt.payload) {
                return Ok(Some(plain));
            }
        }
    }
}

fn open_platform_raw_transport(
    remote: SocketAddrV4,
    local_port: u16,
) -> io::Result<Box<dyn RawIpv4Transport>> {
    #[cfg(windows)]
    {
        platform::NpcapRawTransport::open(remote, local_port)
            .map(|t| Box::new(t) as Box<dyn RawIpv4Transport>)
    }
    #[cfg(target_os = "linux")]
    {
        platform::LinuxRawSocketTransport::open(remote, local_port)
            .map(|t| Box::new(t) as Box<dyn RawIpv4Transport>)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (remote, local_port);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "当前操作系统不支持原始 Fake-TCP 抓发包后端",
        ))
    }
}
