//! Windows Npcap（`wpcap.dll`）动态加载与 `iphlpapi.dll` 路由/ARP 解析后端：
//! - 全程通过 `LoadLibraryW` + `GetProcAddress` 运行时按需加载 `C:\Windows\System32\Npcap\wpcap.dll`，
//!   未安装 Npcap 的机器也能正常启动客户端并自动回退；
//! - 通过 `GetBestRoute` + `SendARP` + `GetIfEntry` 精确解析出站网卡本地 IPv4、本地 MAC、下一跳网关 MAC；
//! - 自动挂载内核级 BPF 过滤器（`tcp and src host ... and src port ... and dst port ...`），
//!   并通过 `pcap_sendpacket` / `pcap_next_ex` 实现真实二层 Ethernet II / 回环 `DLT_NULL` 原始报文收发。
//!
//! @author kongweiguang

#![cfg(windows)]

use std::{
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    io,
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    ptr,
    sync::OnceLock,
    time::{Duration, Instant},
};

use super::{
    DataLinkEncap, FakeTcpCarrierKind, RawIpv4Transport, unwrap_ipv4_link_frame,
    wrap_ipv4_link_frame,
};

const PCAP_ERRBUF_SIZE: usize = 256;
const DLT_NULL: c_int = 0;
const DLT_EN10MB: c_int = 1;
const DLT_RAW: c_int = 12;
const AF_INET_WIN: u16 = 2;

#[repr(C)]
struct PcapT {
    _opaque: [u8; 0],
}

#[repr(C)]
struct PcapPktHdr {
    tv_sec: i32,
    tv_usec: i32,
    caplen: u32,
    len: u32,
}

#[repr(C)]
struct BpfProgram {
    bf_len: c_uint,
    bf_insns: *mut c_void,
}

#[repr(C)]
struct SockAddrWin {
    sa_family: u16,
    sa_data: [u8; 14],
}

#[repr(C)]
struct PcapAddr {
    next: *mut PcapAddr,
    addr: *mut SockAddrWin,
    netmask: *mut SockAddrWin,
    broadaddr: *mut SockAddrWin,
    dstaddr: *mut SockAddrWin,
}

#[repr(C)]
struct PcapIf {
    next: *mut PcapIf,
    name: *mut c_char,
    description: *mut c_char,
    addresses: *mut PcapAddr,
    flags: u32,
}

type FnPcapFindAllDevs = unsafe extern "C" fn(*mut *mut PcapIf, *mut c_char) -> c_int;
type FnPcapFreeAllDevs = unsafe extern "C" fn(*mut PcapIf);
type FnPcapOpenLive =
    unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, *mut c_char) -> *mut PcapT;
type FnPcapDataLink = unsafe extern "C" fn(*mut PcapT) -> c_int;
type FnPcapCompile =
    unsafe extern "C" fn(*mut PcapT, *mut BpfProgram, *const c_char, c_int, u32) -> c_int;
type FnPcapSetFilter = unsafe extern "C" fn(*mut PcapT, *mut BpfProgram) -> c_int;
type FnPcapFreeCode = unsafe extern "C" fn(*mut BpfProgram);
type FnPcapSendPacket = unsafe extern "C" fn(*mut PcapT, *const u8, c_int) -> c_int;
type FnPcapNextEx =
    unsafe extern "C" fn(*mut PcapT, *mut *mut PcapPktHdr, *mut *const u8) -> c_int;
type FnPcapClose = unsafe extern "C" fn(*mut PcapT);

struct NpcapApi {
    _module: *mut c_void,
    findalldevs: FnPcapFindAllDevs,
    freealldevs: FnPcapFreeAllDevs,
    open_live: FnPcapOpenLive,
    datalink: FnPcapDataLink,
    compile: FnPcapCompile,
    setfilter: FnPcapSetFilter,
    freecode: FnPcapFreeCode,
    sendpacket: FnPcapSendPacket,
    next_ex: FnPcapNextEx,
    close: FnPcapClose,
}

// SAFETY: `NpcapApi` 仅保存进程生命周期常驻的只读函数指针与 DLL 模块句柄。
unsafe impl Send for NpcapApi {}
unsafe impl Sync for NpcapApi {}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetThreadErrorMode(dw_new_mode: u32, lp_old_mode: *mut u32) -> i32;
    fn LoadLibraryExW(
        lp_lib_file_name: *const u16,
        h_file: *mut c_void,
        dw_flags: u32,
    ) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct MibIpForwardRow {
    dw_forward_dest: u32,
    dw_forward_mask: u32,
    dw_forward_policy: u32,
    dw_forward_next_hop: u32,
    dw_forward_if_index: u32,
    dw_forward_type: u32,
    dw_forward_proto: u32,
    dw_forward_age: u32,
    dw_forward_next_hop_as: u32,
    dw_forward_metric1: u32,
    dw_forward_metric2: u32,
    dw_forward_metric3: u32,
    dw_forward_metric4: u32,
    dw_forward_metric5: u32,
}

#[repr(C)]
struct MibIfRow {
    wsz_name: [u16; 256],
    dw_index: u32,
    dw_type: u32,
    dw_mtu: u32,
    dw_speed: u32,
    dw_phys_addr_len: u32,
    b_phys_addr: [u8; 8],
    dw_admin_status: u32,
    dw_oper_status: u32,
    dw_last_change: u32,
    dw_in_octets: u32,
    dw_in_ucast_pkts: u32,
    dw_in_nucast_pkts: u32,
    dw_in_discards: u32,
    dw_in_errors: u32,
    dw_in_unknown_protos: u32,
    dw_out_octets: u32,
    dw_out_ucast_pkts: u32,
    dw_out_nucast_pkts: u32,
    dw_out_discards: u32,
    dw_out_errors: u32,
    dw_out_qlen: u32,
    dw_descr_len: u32,
    b_descr: [u8; 256],
}

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn GetBestRoute(dw_dest_addr: u32, dw_source_addr: u32, p_best_route: *mut MibIpForwardRow) -> u32;
    fn SendARP(dest_ip: u32, src_ip: u32, p_mac_addr: *mut u8, phy_addr_len: *mut u32) -> u32;
    fn GetIfEntry(p_if_row: *mut MibIfRow) -> u32;
}

static NPCAP_API: OnceLock<Result<NpcapApi, String>> = OnceLock::new();

fn load_npcap_api() -> Result<&'static NpcapApi, String> {
    NPCAP_API
        .get_or_init(try_load_npcap_api)
        .as_ref()
        .map_err(Clone::clone)
}

fn try_load_npcap_api() -> Result<NpcapApi, String> {
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let npcap_dir = sys_root.join(r"System32\Npcap");
    let candidates = [
        npcap_dir.join("wpcap.dll"),
        PathBuf::from("wpcap.dll"),
    ];
    let mut prev_mode = 0u32;
    let changed_mode = unsafe {
        SetThreadErrorMode(
            SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX,
            &mut prev_mode,
        ) != 0
    };
    let mut module = ptr::null_mut();
    for path in &candidates {
        let wide: Vec<u16> = path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` 为 NUL 结尾 UTF-16 路径；绝对路径按 `LOAD_WITH_ALTERED_SEARCH_PATH`
        // 解析 `System32\Npcap\Packet.dll`，回退名称严格限定 `LOAD_LIBRARY_SEARCH_SYSTEM32`
        // 阻断当前工作目录 DLL 劫持，并配合 `SetThreadErrorMode` 静默杜绝缺失入口弹窗。
        let h = unsafe {
            if path.is_absolute() {
                LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH)
            } else {
                LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32)
            }
        };
        if !h.is_null() {
            module = h;
            break;
        }
    }
    if changed_mode {
        unsafe {
            let _ = SetThreadErrorMode(prev_mode, ptr::null_mut());
        }
    }
    if module.is_null() {
        return Err("未能加载 Npcap wpcap.dll（请安装 Npcap 并勾选 WinPcap 兼容模式）".to_owned());
    }

    macro_rules! resolve_sym {
        ($name:literal, $ty:ty) => {{
            let sym = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr().cast()) };
            if sym.is_null() {
                unsafe {
                    let _ = FreeLibrary(module);
                }
                return Err(format!("wpcap.dll 缺少导出符号 {}", $name));
            }
            // SAFETY: 符号名称与标准 libpcap / Npcap C ABI 签名完全一致。
            unsafe { std::mem::transmute::<*mut c_void, $ty>(sym) }
        }};
    }

    Ok(NpcapApi {
        _module: module,
        findalldevs: resolve_sym!("pcap_findalldevs", FnPcapFindAllDevs),
        freealldevs: resolve_sym!("pcap_freealldevs", FnPcapFreeAllDevs),
        open_live: resolve_sym!("pcap_open_live", FnPcapOpenLive),
        datalink: resolve_sym!("pcap_datalink", FnPcapDataLink),
        compile: resolve_sym!("pcap_compile", FnPcapCompile),
        setfilter: resolve_sym!("pcap_setfilter", FnPcapSetFilter),
        freecode: resolve_sym!("pcap_freecode", FnPcapFreeCode),
        sendpacket: resolve_sym!("pcap_sendpacket", FnPcapSendPacket),
        next_ex: resolve_sym!("pcap_next_ex", FnPcapNextEx),
        close: resolve_sym!("pcap_close", FnPcapClose),
    })
}

/// 实测动态加载 `wpcap.dll` 并枚举可用抓包适配器数量，核验 Npcap 驱动真实可用。
pub(super) fn probe_npcap_live_ready() -> Result<usize, String> {
    let api = load_npcap_api()?;
    let mut alldevs: *mut PcapIf = ptr::null_mut();
    let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
    // SAFETY: `alldevs` 与 `errbuf` 均为有效栈缓冲区。
    let rc = unsafe { (api.findalldevs)(&mut alldevs, errbuf.as_mut_ptr()) };
    if rc != 0 {
        let msg = c_errbuf_to_string(&errbuf);
        return Err(format!("pcap_findalldevs 失败：{msg}"));
    }
    let mut count = 0usize;
    let mut cur = alldevs;
    while !cur.is_null() {
        count += 1;
        cur = unsafe { (*cur).next };
    }
    unsafe { (api.freealldevs)(alldevs) };
    if count == 0 {
        return Err("Npcap 已加载但未发现可用抓包网卡".to_owned());
    }
    Ok(count)
}

/// 基于 Npcap `pcap_t` 的真实 Windows 原始报文 Fake-TCP 传输句柄。
pub(super) struct NpcapRawTransport {
    api: &'static NpcapApi,
    handle: *mut PcapT,
    local_ip: Ipv4Addr,
    encap: DataLinkEncap,
}

// SAFETY: `NpcapRawTransport` 独占 `pcap_t` 句柄，跨线程移动安全且内部串行访问。
unsafe impl Send for NpcapRawTransport {}

impl Drop for NpcapRawTransport {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: 句柄仅在 `Drop` 关闭一次。
            unsafe { (self.api.close)(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

impl NpcapRawTransport {
    pub(super) fn open(remote: SocketAddrV4, local_port: u16) -> io::Result<Self> {
        let api = load_npcap_api().map_err(io::Error::other)?;
        let remote_ip = *remote.ip();

        let (local_ip, target_device, default_encap) = if remote_ip.is_loopback() {
            let dev = find_npcap_device_for_ip(api, Ipv4Addr::LOCALHOST, true)?;
            (Ipv4Addr::LOCALHOST, dev, DataLinkEncap::NullLoopback)
        } else {
            let local_ip = resolve_local_ipv4_for_remote(remote)?;
            let (src_mac, dst_mac) = resolve_ethernet_macs(local_ip, remote_ip)?;
            let dev = find_npcap_device_for_ip(api, local_ip, false)?;
            (
                local_ip,
                dev,
                DataLinkEncap::Ethernet { src_mac, dst_mac },
            )
        };

        let c_dev = CString::new(target_device)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Npcap 设备名包含 NUL"))?;
        let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
        // SAFETY: 打开真实 Npcap 实时收发句柄（snaplen=65535, promisc=0, read_timeout=1ms）。
        let handle = unsafe { (api.open_live)(c_dev.as_ptr(), 65535, 0, 1, errbuf.as_mut_ptr()) };
        if handle.is_null() {
            return Err(io::Error::other(format!(
                "pcap_open_live 打开网卡失败：{}",
                c_errbuf_to_string(&errbuf)
            )));
        }

        let dlt = unsafe { (api.datalink)(handle) };
        let encap = match dlt {
            DLT_NULL => DataLinkEncap::NullLoopback,
            DLT_RAW => DataLinkEncap::RawIp,
            DLT_EN10MB => default_encap,
            other => {
                unsafe { (api.close)(handle) };
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("不支持的 Npcap 数据链路类型 DLT={other}"),
                ));
            }
        };

        // 在内核 NPF 驱动层安装精确 BPF 过滤器，只递交匹配当前五元组的 TCP 回包。
        let filter_expr = format!(
            "tcp and src host {} and src port {} and dst port {}",
            remote_ip,
            remote.port(),
            local_port
        );
        if let Ok(c_filter) = CString::new(filter_expr) {
            let mut prog = BpfProgram {
                bf_len: 0,
                bf_insns: ptr::null_mut(),
            };
            let compiled = unsafe { (api.compile)(handle, &mut prog, c_filter.as_ptr(), 1, 0) };
            if compiled == 0 {
                let _ = unsafe { (api.setfilter)(handle, &mut prog) };
                unsafe { (api.freecode)(&mut prog) };
            }
        }

        Ok(Self {
            api,
            handle,
            local_ip,
            encap,
        })
    }
}

impl RawIpv4Transport for NpcapRawTransport {
    fn carrier_kind(&self) -> FakeTcpCarrierKind {
        FakeTcpCarrierKind::RawNpcap
    }

    fn local_ip(&self) -> Ipv4Addr {
        self.local_ip
    }

    fn send_ipv4(&mut self, packet: &[u8]) -> io::Result<()> {
        let frame = wrap_ipv4_link_frame(self.encap, packet);
        let len = c_int::try_from(frame.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "原始帧长度越界"))?;
        // SAFETY: `self.handle` 有效且 `frame` 在调用期间存活。
        let rc = unsafe { (self.api.sendpacket)(self.handle, frame.as_ptr(), len) };
        if rc != 0 {
            return Err(io::Error::other(format!("pcap_sendpacket 发送失败（rc={rc}）")));
        }
        Ok(())
    }

    fn recv_ipv4(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut hdr: *mut PcapPktHdr = ptr::null_mut();
            let mut data: *const u8 = ptr::null();
            // SAFETY: `self.handle` 有效，`hdr` 与 `data` 由 Npcap 填充并在下一次 `pcap_next_ex` 前只读有效。
            let rc = unsafe { (self.api.next_ex)(self.handle, &mut hdr, &mut data) };
            match rc {
                1 if !hdr.is_null() && !data.is_null() => {
                    let caplen = unsafe { (*hdr).caplen as usize };
                    let raw = unsafe { std::slice::from_raw_parts(data, caplen) };
                    if let Some(ipv4) = unwrap_ipv4_link_frame(self.encap, raw) {
                        return Ok(Some(ipv4.to_vec()));
                    }
                }
                0 => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        format!("pcap_next_ex 捕获异常终止（rc={rc}）"),
                    ));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
}

fn c_errbuf_to_string(buf: &[c_char; PCAP_ERRBUF_SIZE]) -> String {
    // SAFETY: Npcap 写入 NUL 结尾错误字符串；构造上限保护切片。
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn resolve_local_ipv4_for_remote(remote: SocketAddrV4) -> io::Result<Ipv4Addr> {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0")?;
    probe.connect(remote)?;
    match probe.local_addr()? {
        std::net::SocketAddr::V4(v4) => Ok(*v4.ip()),
        std::net::SocketAddr::V6(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "无法解析 IPv4 本地出站地址",
        )),
    }
}

fn resolve_ethernet_macs(local_ip: Ipv4Addr, remote_ip: Ipv4Addr) -> io::Result<([u8; 6], [u8; 6])> {
    let dest_u32 = u32::from_ne_bytes(remote_ip.octets());
    let src_u32 = u32::from_ne_bytes(local_ip.octets());
    let mut route = MibIpForwardRow::default();
    let route_rc = unsafe { GetBestRoute(dest_u32, src_u32, &mut route) };
    if route_rc != 0 {
        return Err(io::Error::other(format!(
            "GetBestRoute 路由解析失败（code={route_rc}）"
        )));
    }
    let next_hop_ip = if route.dw_forward_next_hop != 0 && route.dw_forward_type != 3 {
        route.dw_forward_next_hop
    } else {
        dest_u32
    };

    let mut if_row: MibIfRow = unsafe { std::mem::zeroed() };
    if_row.dw_index = route.dw_forward_if_index;
    let if_rc = unsafe { GetIfEntry(&mut if_row) };
    if if_rc != 0 || if_row.dw_phys_addr_len < 6 {
        return Err(io::Error::other(format!(
            "GetIfEntry 获取本地网卡 MAC 失败（code={if_rc}，len={}）",
            if_row.dw_phys_addr_len
        )));
    }
    let mut src_mac = [0u8; 6];
    src_mac.copy_from_slice(&if_row.b_phys_addr[..6]);

    let mut dst_mac = [0u8; 6];
    let mut mac_len: u32 = 6;
    let arp_rc = unsafe { SendARP(next_hop_ip, src_u32, dst_mac.as_mut_ptr(), &mut mac_len) };
    if arp_rc != 0 || mac_len < 6 {
        return Err(io::Error::other(format!(
            "SendARP 解析下一跳网关 MAC 失败（code={arp_rc}）"
        )));
    }
    Ok((src_mac, dst_mac))
}

fn find_npcap_device_for_ip(
    api: &NpcapApi,
    target_ip: Ipv4Addr,
    want_loopback: bool,
) -> io::Result<String> {
    let mut alldevs: *mut PcapIf = ptr::null_mut();
    let mut errbuf = [0 as c_char; PCAP_ERRBUF_SIZE];
    let rc = unsafe { (api.findalldevs)(&mut alldevs, errbuf.as_mut_ptr()) };
    if rc != 0 {
        return Err(io::Error::other(format!(
            "pcap_findalldevs 失败：{}",
            c_errbuf_to_string(&errbuf)
        )));
    }

    let mut matched: Option<String> = None;
    let mut loopback_fallback: Option<String> = None;
    let mut cur = alldevs;
    while !cur.is_null() {
        let dev = unsafe { &*cur };
        if !dev.name.is_null() {
            let name = unsafe { CStr::from_ptr(dev.name) }
                .to_string_lossy()
                .into_owned();
            if want_loopback && name.to_ascii_lowercase().contains("loopback") {
                loopback_fallback = Some(name.clone());
            }
            let mut addr_ptr = dev.addresses;
            while !addr_ptr.is_null() {
                let pa = unsafe { &*addr_ptr };
                if !pa.addr.is_null() {
                    let sa = unsafe { &*pa.addr };
                    if sa.sa_family == AF_INET_WIN {
                        let ip = Ipv4Addr::new(
                            sa.sa_data[2],
                            sa.sa_data[3],
                            sa.sa_data[4],
                            sa.sa_data[5],
                        );
                        if ip == target_ip {
                            matched = Some(name.clone());
                            break;
                        }
                    }
                }
                addr_ptr = pa.next;
            }
            if matched.is_some() {
                break;
            }
        }
        cur = dev.next;
    }
    unsafe { (api.freealldevs)(alldevs) };

    matched.or(loopback_fallback).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("未在 Npcap 适配器列表中找到绑定 IP {target_ip} 的网卡"),
        )
    })
}
