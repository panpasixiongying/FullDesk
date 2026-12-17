//! 纯 Rust 洁净室 Fake-TCP + TLS 1.3 记录伪装传输载体（`GPL-3.0-or-later`，零外部依赖，0 `unsafe`）。
//!
//! 设计目标：
//! - 专治企业网/校园网 UDP 阻断与运营商 UDP 强限速，将实时控制与媒体数据报伪装为标准 TCP 443 + TLS 1.3 流量；
//! - **有状态 Fake-TCP**：完整实现 RFC 1071 校验和、IPv4/TCP 40B 帧编解码、三次握手（SYN/SYN-ACK/ACK + MSS/SACK/WScale）、
//!   RFC 1982 序号回绕比较与窗口内合法 RST 核验，但**不引入内核 TCP 重传/队头阻塞**，根治 TCP-over-TCP 熔断；
//! - **TLS 1.3 伪装与抗主动探测**：构造真实可解析的 `Chrome`/`Firefox`/`Safari` TLS 1.3 `ClientHello`（含 SNI / ALPN /
//!   SupportedVersions / KeyShare），在 32B `SessionID` 隐藏绑定 `ISN_c || ISN_s || SNI || Random` 的 BLAKE3 认证标签；
//!   未认证或非法 SNI 探测一律静默丢弃、绝不回 `RST`；
//! - **TLS 1.3 Application Data 封装 + 头部序列掩码 + 128 位防重放滑窗**：数据帧统一封装为 `17 03 03 <len>` 记录，
//!   8 字节防重放序号使用 `hp_key` 异或掩码消除明文递增特征，并受 MTU `1200..=1350` 硬限防公网 IP 分片。

use std::net::Ipv4Addr;

use nndesk_domain::{DEFAULT_FAKETCP_MTU, MAX_FAKETCP_MTU, MIN_FAKETCP_MTU, TlsFingerprintPreset};

/// TCP 标志位常量。
pub const TCP_FLAG_FIN: u8 = 0x01;
pub const TCP_FLAG_SYN: u8 = 0x02;
pub const TCP_FLAG_RST: u8 = 0x04;
pub const TCP_FLAG_PSH: u8 = 0x08;
pub const TCP_FLAG_ACK: u8 = 0x10;

/// TLS 1.3 记录层类型常量。
pub const TLS_RECORD_HANDSHAKE: u8 = 0x16;
pub const TLS_RECORD_APP_DATA: u8 = 0x17;
pub const TLS_LEGACY_HANDSHAKE_VER: [u8; 2] = [0x03, 0x01];
pub const TLS_LEGACY_RECORD_VER: [u8; 2] = [0x03, 0x03];

/// 单条 TLS 1.3 AppData 伪装记录附加开销：`5B(TLS Header) + 8B(Masked Seq) + 16B(MAC) = 29B`。
pub const TLS_APP_DATA_OVERHEAD: usize = 5 + 8 + 16;

/// RFC 1982 32 位 TCP 序号回绕小于比较（`a < b`）。
#[inline]
pub const fn tcp_seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

/// RFC 1982 32 位 TCP 序号回绕小于等于比较（`a <= b`）。
#[inline]
pub const fn tcp_seq_le(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) <= 0
}

/// RFC 1071 16 位反码和校验计算（用于 IPv4 头与 TCP 伪首部校验和）。
pub fn rfc1071_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut index = 0usize;
    while index + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[index], data[index + 1]]));
        index += 2;
    }
    if index < data.len() {
        sum += u32::from(data[index]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// 计算 IPv4 TCP 段的 RFC 793 / RFC 1071 伪首部校验和。
pub fn tcp_ipv4_checksum(src_ip: Ipv4Addr, dst_ip: Ipv4Addr, tcp_segment: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let s = src_ip.octets();
    let d = dst_ip.octets();
    sum += u32::from(u16::from_be_bytes([s[0], s[1]]));
    sum += u32::from(u16::from_be_bytes([s[2], s[3]]));
    sum += u32::from(u16::from_be_bytes([d[0], d[1]]));
    sum += u32::from(u16::from_be_bytes([d[2], d[3]]));
    sum += 6u32; // IPPROTO_TCP
    sum += tcp_segment.len() as u32;

    let mut index = 0usize;
    while index + 1 < tcp_segment.len() {
        sum += u32::from(u16::from_be_bytes([
            tcp_segment[index],
            tcp_segment[index + 1],
        ]));
        index += 2;
    }
    if index < tcp_segment.len() {
        sum += u32::from(tcp_segment[index]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// 解析或编码的 IPv4 + TCP Fake-TCP 报文结构。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FakeTcpPacket {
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

impl FakeTcpPacket {
    /// 编码为完整 IPv4 + TCP 原始三层报文（`SYN` 自动附带 `MSS=1460` / `SACKPerm` / `WScale=7` 选项）。
    pub fn encode_ipv4(&self) -> Vec<u8> {
        let is_syn = (self.flags & TCP_FLAG_SYN) != 0;
        let tcp_options: &[u8] = if is_syn {
            // MSS=1460 (02 04 05 b4) + SACKPerm (04 02) + NOP (01) + WScale=7 (03 03 07) + NOP (01 01) = 12B
            &[
                0x02, 0x04, 0x05, 0xb4, 0x04, 0x02, 0x01, 0x03, 0x03, 0x07, 0x01, 0x01,
            ]
        } else {
            &[]
        };
        let tcp_hdr_len = 20 + tcp_options.len();
        let tcp_total_len = tcp_hdr_len + self.payload.len();
        let total_len = 20 + tcp_total_len;

        let mut buf = vec![0u8; total_len];
        // --- IPv4 Header (20B) ---
        buf[0] = 0x45; // v4, IHL=5
        buf[1] = 0x00;
        buf[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
        buf[4..6].copy_from_slice(&((self.seq & 0xffff) as u16).to_be_bytes());
        buf[6..8].copy_from_slice(&0x4000u16.to_be_bytes()); // DF=1
        buf[8] = 64; // TTL
        buf[9] = 6; // TCP
        buf[12..16].copy_from_slice(&self.src_ip.octets());
        buf[16..20].copy_from_slice(&self.dst_ip.octets());
        let ip_csum = rfc1071_checksum(&buf[0..20]);
        buf[10..12].copy_from_slice(&ip_csum.to_be_bytes());

        // --- TCP Header (20B + options) ---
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

    /// 从原始 IPv4 报文解码并校验 IP/TCP 头部长度与校验和。
    pub fn decode_ipv4(frame: &[u8], verify_checksum: bool) -> Result<Self, String> {
        if frame.len() < 40 {
            return Err("Fake-TCP 报文过短（< 40B）".to_owned());
        }
        if (frame[0] >> 4) != 4 {
            return Err("非 IPv4 报文".to_owned());
        }
        let ihl = usize::from(frame[0] & 0x0f) * 4;
        if ihl < 20 || frame.len() < ihl + 20 {
            return Err("IPv4 IHL 非法".to_owned());
        }
        let ip_total_len = usize::from(u16::from_be_bytes([frame[2], frame[3]]));
        if ip_total_len < ihl + 20 || ip_total_len > frame.len() {
            return Err("IPv4 总长度越界".to_owned());
        }
        if frame[9] != 6 {
            return Err("非 TCP 协议报文".to_owned());
        }
        if verify_checksum && rfc1071_checksum(&frame[..ihl]) != 0 {
            return Err("IPv4 校验和校验失败".to_owned());
        }
        let src_ip = Ipv4Addr::new(frame[12], frame[13], frame[14], frame[15]);
        let dst_ip = Ipv4Addr::new(frame[16], frame[17], frame[18], frame[19]);
        let tcp = &frame[ihl..ip_total_len];
        let tcp_hdr_len = usize::from(tcp[12] >> 4) * 4;
        if tcp_hdr_len < 20 || tcp_hdr_len > tcp.len() {
            return Err("TCP 数据偏移量非法".to_owned());
        }
        if verify_checksum && tcp_ipv4_checksum(src_ip, dst_ip, tcp) != 0 {
            return Err("TCP 校验和校验失败".to_owned());
        }
        Ok(Self {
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

/// 有状态 Fake-TCP 连接阶段。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FakeTcpPhase {
    Closed,
    SynSent,
    SynReceived,
    Established,
}

/// 有状态 Fake-TCP 三次握手与序号推进状态机（零内核重传、零队头阻塞、支持窗口内合法 RST 核验）。
#[derive(Clone, Debug)]
pub struct FakeTcpSession {
    pub local_ip: Ipv4Addr,
    pub remote_ip: Ipv4Addr,
    pub local_port: u16,
    pub remote_port: u16,
    pub local_isn: u32,
    pub remote_isn: u32,
    pub snd_nxt: u32,
    pub rcv_nxt: u32,
    pub rcv_wnd: u16,
    pub phase: FakeTcpPhase,
}

impl FakeTcpSession {
    pub fn new(
        local_ip: Ipv4Addr,
        local_port: u16,
        remote_ip: Ipv4Addr,
        remote_port: u16,
        local_isn: u32,
    ) -> Self {
        Self {
            local_ip,
            remote_ip,
            local_port,
            remote_port,
            local_isn,
            remote_isn: 0,
            snd_nxt: local_isn,
            rcv_nxt: 0,
            rcv_wnd: 65_535,
            phase: FakeTcpPhase::Closed,
        }
    }

    /// 客户端发起 Fake-TCP `SYN` 握手包。
    pub fn start_handshake(&mut self) -> FakeTcpPacket {
        self.phase = FakeTcpPhase::SynSent;
        let seq = self.local_isn;
        self.snd_nxt = seq.wrapping_add(1);
        FakeTcpPacket {
            src_ip: self.local_ip,
            dst_ip: self.remote_ip,
            src_port: self.local_port,
            dst_port: self.remote_port,
            seq,
            ack: 0,
            flags: TCP_FLAG_SYN,
            window: self.rcv_wnd,
            payload: Vec::new(),
        }
    }

    /// 服务端收到客户端 `SYN` 后回复 `SYN-ACK`。
    pub fn accept_syn(&mut self, syn: &FakeTcpPacket) -> Result<FakeTcpPacket, String> {
        if (syn.flags & TCP_FLAG_SYN) == 0 || (syn.flags & TCP_FLAG_ACK) != 0 {
            return Err("期望收到纯 SYN 握手包".to_owned());
        }
        self.remote_isn = syn.seq;
        self.rcv_nxt = syn.seq.wrapping_add(1);
        self.phase = FakeTcpPhase::SynReceived;
        let seq = self.local_isn;
        self.snd_nxt = seq.wrapping_add(1);
        Ok(FakeTcpPacket {
            src_ip: self.local_ip,
            dst_ip: self.remote_ip,
            src_port: self.local_port,
            dst_port: self.remote_port,
            seq,
            ack: self.rcv_nxt,
            flags: TCP_FLAG_SYN | TCP_FLAG_ACK,
            window: self.rcv_wnd,
            payload: Vec::new(),
        })
    }

    /// 客户端收到 `SYN-ACK` 后回复第三次握手 `ACK`（可携带 TLS 1.3 `ClientHello` 实现 1-RTT 合并认证）。
    pub fn complete_client_handshake(
        &mut self,
        syn_ack: &FakeTcpPacket,
        first_payload: Vec<u8>,
    ) -> Result<FakeTcpPacket, String> {
        if self.phase != FakeTcpPhase::SynSent {
            return Err("当前不处于 SynSent 状态".to_owned());
        }
        if (syn_ack.flags & (TCP_FLAG_SYN | TCP_FLAG_ACK)) != (TCP_FLAG_SYN | TCP_FLAG_ACK) {
            return Err("无效的 SYN-ACK 标志位".to_owned());
        }
        if syn_ack.ack != self.snd_nxt {
            return Err("SYN-ACK 确认序号不匹配".to_owned());
        }
        self.remote_isn = syn_ack.seq;
        self.rcv_nxt = syn_ack.seq.wrapping_add(1);
        self.phase = FakeTcpPhase::Established;
        let seq = self.snd_nxt;
        self.snd_nxt = self.snd_nxt.wrapping_add(first_payload.len() as u32);
        let flags = if first_payload.is_empty() {
            TCP_FLAG_ACK
        } else {
            TCP_FLAG_PSH | TCP_FLAG_ACK
        };
        Ok(FakeTcpPacket {
            src_ip: self.local_ip,
            dst_ip: self.remote_ip,
            src_port: self.local_port,
            dst_port: self.remote_port,
            seq,
            ack: self.rcv_nxt,
            flags,
            window: self.rcv_wnd,
            payload: first_payload,
        })
    }

    /// 服务端收到客户端第三次 `ACK` 完成建链。
    pub fn complete_server_handshake(&mut self, ack: &FakeTcpPacket) -> Result<(), String> {
        if self.phase != FakeTcpPhase::SynReceived {
            return Err("当前不处于 SynReceived 状态".to_owned());
        }
        if (ack.flags & TCP_FLAG_ACK) == 0 || ack.ack != self.snd_nxt {
            return Err("第三次握手 ACK 无效".to_owned());
        }
        self.rcv_nxt = self.rcv_nxt.wrapping_add(ack.payload.len() as u32);
        self.phase = FakeTcpPhase::Established;
        Ok(())
    }

    /// 封装一条数据面 `PSH|ACK` 伪装帧（绝不触发内核 TCP 重传，零队头阻塞）。
    pub fn build_data_packet(&mut self, payload: Vec<u8>) -> Result<FakeTcpPacket, String> {
        if self.phase != FakeTcpPhase::Established {
            return Err("Fake-TCP 尚未完成握手".to_owned());
        }
        let seq = self.snd_nxt;
        self.snd_nxt = self.snd_nxt.wrapping_add(payload.len() as u32);
        Ok(FakeTcpPacket {
            src_ip: self.local_ip,
            dst_ip: self.remote_ip,
            src_port: self.local_port,
            dst_port: self.remote_port,
            seq,
            ack: self.rcv_nxt,
            flags: TCP_FLAG_PSH | TCP_FLAG_ACK,
            window: self.rcv_wnd,
            payload,
        })
    }

    /// 生成 NAT 状态保活纯 `ACK` 包（0 载荷）。
    pub fn build_keepalive(&self) -> FakeTcpPacket {
        FakeTcpPacket {
            src_ip: self.local_ip,
            dst_ip: self.remote_ip,
            src_port: self.local_port,
            dst_port: self.remote_port,
            seq: self.snd_nxt.wrapping_sub(1),
            ack: self.rcv_nxt,
            flags: TCP_FLAG_ACK,
            window: self.rcv_wnd,
            payload: Vec::new(),
        }
    }

    /// 处理入站报文：严格校验窗口内合法 `RST`（拒绝窗口外伪造 RST 攻击），并前推 `rcv_nxt`。
    pub fn on_inbound(&mut self, pkt: &FakeTcpPacket) -> Result<bool, String> {
        if self.phase != FakeTcpPhase::Established {
            return Err("Fake-TCP 未处于 Established 状态".to_owned());
        }
        if (pkt.flags & TCP_FLAG_RST) != 0 {
            let wnd_end = self.rcv_nxt.wrapping_add(u32::from(self.rcv_wnd));
            let in_window = tcp_seq_le(self.rcv_nxt, pkt.seq) && tcp_seq_lt(pkt.seq, wnd_end);
            if in_window {
                self.phase = FakeTcpPhase::Closed;
                return Ok(false);
            }
            // 窗口外伪造 RST 静默忽略
            return Ok(true);
        }
        let end_seq = pkt.seq.wrapping_add(pkt.payload.len() as u32);
        if tcp_seq_lt(self.rcv_nxt, end_seq) {
            self.rcv_nxt = end_seq;
        }
        Ok(true)
    }
}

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

    /// 检查并记录序号；返回 `true` 表示合法新包，`false` 表示重放或超窗过期包。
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

/// 解析后的 TLS 1.3 ClientHello 认证信息。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedClientHello {
    pub sni: String,
    pub random: [u8; 32],
    pub session_id: [u8; 32],
}

/// TLS 1.3 记录伪装与双向加密编解码器（`16 03 01` ClientHello 认证 + `17 03 03` AppData 载荷封装）。
#[derive(Clone, Debug)]
pub struct Tls13StealthCodec {
    enc_key: [u8; 32],
    mac_key: [u8; 32],
    hp_key: [u8; 32],
    mtu: usize,
    tx_seq: u64,
    rx_replay: ReplayWindow128,
}

impl Tls13StealthCodec {
    /// 基于 PSK、双方 Fake-TCP ISN、SNI 与 32B 握手随机数派生双向数据面密钥。
    pub fn from_handshake(
        psk: &[u8],
        isn_c: u32,
        isn_s: u32,
        sni: &str,
        client_random: &[u8; 32],
        mtu: u16,
    ) -> Self {
        let mut master = blake3::Hasher::new();
        master.update(b"nndesk-faketcp-master-v1:");
        master.update(psk);
        master.update(&isn_c.to_be_bytes());
        master.update(&isn_s.to_be_bytes());
        master.update(sni.as_bytes());
        master.update(client_random);
        let root = *master.finalize().as_bytes();

        let enc_key = derive_subkey(&root, b"enc");
        let mac_key = derive_subkey(&root, b"mac");
        let hp_key = derive_subkey(&root, b"hp");
        Self {
            enc_key,
            mac_key,
            hp_key,
            mtu: usize::from(mtu.clamp(MIN_FAKETCP_MTU, MAX_FAKETCP_MTU)),
            tx_seq: 0,
            rx_replay: ReplayWindow128::new(),
        }
    }

    pub const fn max_payload_bytes(&self) -> usize {
        self.mtu.saturating_sub(TLS_APP_DATA_OVERHEAD)
    }

    /// 计算绑定 `ISN_c || ISN_s || SNI || Random` 的 32 字节 `SessionID` 隐蔽认证标签。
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

    /// 构造标准 RFC 8446 TLS 1.3 `ClientHello` 记录（按 `Chrome`/`Firefox`/`Safari` 指纹排列扩展）。
    pub fn build_client_hello(
        psk: &[u8],
        isn_c: u32,
        isn_s: u32,
        sni: &str,
        client_random: [u8; 32],
        fingerprint: TlsFingerprintPreset,
    ) -> Vec<u8> {
        let session_id = Self::compute_session_id_tag(psk, isn_c, isn_s, sni, &client_random);
        let mut body = Vec::with_capacity(256);
        // legacy_version = TLS 1.2 (0x0303)
        body.extend_from_slice(&TLS_LEGACY_RECORD_VER);
        // 32B Random
        body.extend_from_slice(&client_random);
        // 32B SessionID (carries authenticated PSK tag)
        body.push(32);
        body.extend_from_slice(&session_id);
        // Cipher Suites (TLS 1.3 standard suites)
        let suites: &[u16] = match fingerprint {
            TlsFingerprintPreset::Chrome => &[0x1301, 0x1302, 0x1303, 0xc02f, 0xc02b],
            TlsFingerprintPreset::Firefox => &[0x1301, 0x1303, 0x1302, 0xc02b, 0xc02f],
            TlsFingerprintPreset::Safari => &[0x1301, 0x1302, 0x1303, 0xc02c, 0xc030],
        };
        body.extend_from_slice(&((suites.len() * 2) as u16).to_be_bytes());
        for s in suites {
            body.extend_from_slice(&s.to_be_bytes());
        }
        // Compression methods: 1 byte [0x00]
        body.push(1);
        body.push(0);

        // Extensions
        let mut exts = Vec::with_capacity(128);
        let sni_ext = build_sni_extension(sni);
        let ver_ext = build_supported_versions_extension();
        let alpn_ext = build_alpn_extension();
        let keyshare_ext = build_key_share_extension(&client_random);

        match fingerprint {
            TlsFingerprintPreset::Chrome => {
                exts.extend_from_slice(&sni_ext);
                exts.extend_from_slice(&alpn_ext);
                exts.extend_from_slice(&ver_ext);
                exts.extend_from_slice(&keyshare_ext);
            }
            TlsFingerprintPreset::Firefox => {
                exts.extend_from_slice(&sni_ext);
                exts.extend_from_slice(&keyshare_ext);
                exts.extend_from_slice(&ver_ext);
                exts.extend_from_slice(&alpn_ext);
            }
            TlsFingerprintPreset::Safari => {
                exts.extend_from_slice(&sni_ext);
                exts.extend_from_slice(&ver_ext);
                exts.extend_from_slice(&keyshare_ext);
                exts.extend_from_slice(&alpn_ext);
            }
        }
        body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
        body.extend_from_slice(&exts);

        // Handshake header: ClientHello (0x01) + 24-bit length
        let hs_len = body.len();
        let mut record = Vec::with_capacity(5 + 4 + hs_len);
        record.push(TLS_RECORD_HANDSHAKE);
        record.extend_from_slice(&TLS_LEGACY_HANDSHAKE_VER);
        record.extend_from_slice(&((4 + hs_len) as u16).to_be_bytes());
        record.push(0x01);
        record.push(((hs_len >> 16) & 0xff) as u8);
        record.push(((hs_len >> 8) & 0xff) as u8);
        record.push((hs_len & 0xff) as u8);
        record.extend_from_slice(&body);
        record
    }

    /// 解析并常量时间校验 TLS 1.3 `ClientHello`（含 SNI 白名单门禁；失败返回 `None` 供服务端静默丢弃）。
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

    /// 将明文载荷封装为标准 TLS 1.3 Application Data 记录（`17 03 03 <len>` + 掩码序号 + 密文 + 16B MAC）。
    pub fn seal_app_data(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        if plaintext.len() > self.max_payload_bytes() {
            return Err(format!(
                "Fake-TCP 载荷超长（{} > {} 字节，MTU={}）",
                plaintext.len(),
                self.max_payload_bytes(),
                self.mtu
            ));
        }
        self.tx_seq = self.tx_seq.saturating_add(1);
        let seq = self.tx_seq;
        let inner_len = 8 + plaintext.len() + 16;

        let mut out = Vec::with_capacity(5 + inner_len);
        out.push(TLS_RECORD_APP_DATA);
        out.extend_from_slice(&TLS_LEGACY_RECORD_VER);
        out.extend_from_slice(&(inner_len as u16).to_be_bytes());

        // Encrypt payload via BLAKE3 XOF stream keyed by (enc_key, seq)
        let mut cipher = plaintext.to_vec();
        apply_blake3_stream(&self.enc_key, seq, &mut cipher);

        // Compute 16B MAC over TLS header + plaintext seq + ciphertext
        let mac = compute_record_mac(&self.mac_key, &out[0..5], seq, &cipher);

        // QUIC-style header protection mask over the 8B sequence number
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

    /// 校验并解封 TLS 1.3 Application Data 记录（先常量时间验 MAC 再过 128 位防重放窗）。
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

/// 推荐默认 Fake-TCP MTU 常量重导出。
pub const RECOMMENDED_FAKETCP_MTU: u16 = DEFAULT_FAKETCP_MTU;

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

fn build_sni_extension(sni: &str) -> Vec<u8> {
    let name_bytes = sni.as_bytes();
    let list_len = 3 + name_bytes.len();
    let ext_len = 2 + list_len;
    let mut out = Vec::with_capacity(4 + ext_len);
    out.extend_from_slice(&0x0000u16.to_be_bytes());
    out.extend_from_slice(&(ext_len as u16).to_be_bytes());
    out.extend_from_slice(&(list_len as u16).to_be_bytes());
    out.push(0x00); // host_name
    out.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(name_bytes);
    out
}

fn build_supported_versions_extension() -> Vec<u8> {
    // ext_type=0x002b, len=3, list_len=2, TLS 1.3 (0x0304)
    vec![0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04]
}

fn build_alpn_extension() -> Vec<u8> {
    // h2 + http/1.1
    let mut protos = Vec::new();
    protos.push(2);
    protos.extend_from_slice(b"h2");
    protos.push(8);
    protos.extend_from_slice(b"http/1.1");
    let mut out = Vec::with_capacity(6 + protos.len());
    out.extend_from_slice(&0x0010u16.to_be_bytes());
    out.extend_from_slice(&((2 + protos.len()) as u16).to_be_bytes());
    out.extend_from_slice(&(protos.len() as u16).to_be_bytes());
    out.extend_from_slice(&protos);
    out
}

fn build_key_share_extension(seed: &[u8; 32]) -> Vec<u8> {
    // X25519 group=0x001d, 32B key
    let pub_key = *blake3::hash(seed).as_bytes();
    let mut out = Vec::with_capacity(4 + 2 + 2 + 2 + 32);
    out.extend_from_slice(&0x0033u16.to_be_bytes());
    out.extend_from_slice(&38u16.to_be_bytes());
    out.extend_from_slice(&36u16.to_be_bytes());
    out.extend_from_slice(&0x001du16.to_be_bytes());
    out.extend_from_slice(&32u16.to_be_bytes());
    out.extend_from_slice(&pub_key);
    out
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
    let mut pos = 2; // skip legacy_version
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
