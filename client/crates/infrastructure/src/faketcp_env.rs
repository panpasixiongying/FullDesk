//! Fake-TCP 穿透模式宿主机运行环境自检与内核 `RST` 抑制防火墙规则生成器（纯 Rust，零额外依赖）。
//!
//! 核验项：
//! - Windows：检测 `C:\Windows\System32\Npcap\wpcap.dll`（Npcap 用户态抓发包驱动）及 Windows Defender 防火墙状态；
//! - Linux：检测 `/proc/self/status` 中 `CapEff` 是否具备 `CAP_NET_RAW`（bit 13）及 `nft`/`iptables` 可用性；
//! - 默认**绝不主动修改**系统防火墙，仅生成精确、可审计的 `netsh` / `nftables` / `iptables` 规则供人工确认或按需下发。

use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// 环境体检内存缓存 TTL（避免高频渲染反复触盘或读取注册表）。
const FAKETCP_ENV_CACHE_TTL: Duration = Duration::from_secs(15);

static FAKETCP_ENV_CACHE: OnceLock<Mutex<Option<(Instant, FakeTcpEnvSnapshot)>>> = OnceLock::new();

/// 本机 Fake-TCP 穿透环境体检快照。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FakeTcpEnvSnapshot {
    /// Windows `Npcap wpcap.dll` 或 Linux `CAP_NET_RAW` 是否就绪。
    pub raw_capture_ready: bool,
    /// 防火墙 `RST` 抑制能力是否就绪（Windows 防火墙开启 / Linux `nft` 或 `iptables` 存在）。
    pub firewall_rst_guard_ready: bool,
    /// 面向 UI 的单行简明状态摘要。
    pub summary: String,
    /// 缺失依赖或配置时的可执行修复引导文案。
    pub guidance: String,
}

impl FakeTcpEnvSnapshot {
    pub const fn is_fully_ready(&self) -> bool {
        self.raw_capture_ready && self.firewall_rst_guard_ready
    }
}

/// 探测本机是否满足 Fake-TCP 穿透（Raw Frame + 防内核 RST）运行前置条件（带 15s 内存缓存，0ms 无阻塞、零弹窗）。
pub fn probe_faketcp_environment() -> FakeTcpEnvSnapshot {
    let cache = FAKETCP_ENV_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((ts, ref snap)) = *guard
        && ts.elapsed() < FAKETCP_ENV_CACHE_TTL
    {
        return snap.clone();
    }
    let fresh = probe_faketcp_environment_uncached();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

fn probe_faketcp_environment_uncached() -> FakeTcpEnvSnapshot {
    #[cfg(windows)]
    {
        let sys_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let npcap_dll = sys_root.join(r"System32\Npcap\wpcap.dll");
        let raw_capture_ready = npcap_dll.is_file() && is_wpcap_dll_loadable(&npcap_dll);
        let firewall_rst_guard_ready = is_windows_firewall_enabled();

        let (summary, guidance) = match (raw_capture_ready, firewall_rst_guard_ready) {
            (true, true) => (
                "就绪：已检测到 Npcap (wpcap.dll) 且 Windows 防火墙处于开启状态".to_owned(),
                "已满足 Fake-TCP 穿透条件；如遇连接异常，请点击右侧按钮复制并应用 RST 抑制规则（确保绕过 Clash TUN 虚拟网卡）。".to_owned(),
            ),
            (false, true) => (
                "缺少 Npcap 驱动（未找到 System32\\Npcap\\wpcap.dll）".to_owned(),
                "请安装 Npcap（npcap.com，安装时勾选 WinPcap 兼容模式），否则 Fake-TCP 将自动在 3 秒内无感回退原生 QUIC/Relay。".to_owned(),
            ),
            (true, false) => (
                "警告：Windows 防火墙未开启，内核 tcpip.sys 将回发 RST 导致断连".to_owned(),
                "请先启用 Windows Defender 防火墙并应用下方 RST 抑制规则，防止系统内核向 Fake-TCP 连接发送伪造重置包。".to_owned(),
            ),
            (false, false) => (
                "未就绪：缺少 Npcap 驱动且 Windows 防火墙未开启".to_owned(),
                "请安装 Npcap 并启用 Windows 防火墙后重试；未就绪时会话将自动平滑回退原生 QUIC/Relay。".to_owned(),
            ),
        };

        FakeTcpEnvSnapshot {
            raw_capture_ready,
            firewall_rst_guard_ready,
            summary,
            guidance,
        }
    }

    #[cfg(target_os = "linux")]
    {
        let raw_capture_ready = linux_has_cap_net_raw();
        let firewall_rst_guard_ready = std::path::Path::new("/usr/sbin/nft").is_file()
            || std::path::Path::new("/sbin/nft").is_file()
            || std::path::Path::new("/usr/sbin/iptables").is_file()
            || std::path::Path::new("/sbin/iptables").is_file();
        let summary = if raw_capture_ready && firewall_rst_guard_ready {
            "就绪：具备 CAP_NET_RAW 权限与 nftables/iptables 防火墙".to_owned()
        } else if !raw_capture_ready {
            "缺少 CAP_NET_RAW 权限（可执行 setcap cap_net_raw+ep 授权）".to_owned()
        } else {
            "未检测到 nftables/iptables，无法自动抑制内核 RST".to_owned()
        };
        let guidance =
            "Linux 端需授予 CAP_NET_RAW 并下发 nftables/iptables 入站 DROP 规则以屏蔽内核 RST。"
                .to_owned();
        FakeTcpEnvSnapshot {
            raw_capture_ready,
            firewall_rst_guard_ready,
            summary,
            guidance,
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        FakeTcpEnvSnapshot {
            raw_capture_ready: false,
            firewall_rst_guard_ready: false,
            summary: "当前操作系统暂未开放 Fake-TCP 原始帧后端（自动回退 QUIC/Relay）".to_owned(),
            guidance: "macOS 请使用 UU 企业级增强模式或标准 HTTPS 中继。".to_owned(),
        }
    }
}

/// Windows Defender 防火墙中用于 Fake-TCP 抑制内核 RST 的固定规则名称。
pub const FAKETCP_RST_RULE_NAME: &str = "NNDesk-FakeTCP-RST-Guard";

/// 纯函数：校验严格合法 IPv4 与端口，生成安全无注入的 `netsh.exe` 添加规则参数串。
pub fn build_windows_rst_guard_netsh_args(remote_ip: &str, remote_port: u16) -> Result<String, String> {
    let host = remote_ip
        .trim()
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(remote_ip.trim());
    let ipv4: std::net::Ipv4Addr = host
        .parse()
        .map_err(|_| format!("无效的 IPv4 目标地址 `{remote_ip}`（请填写精确 IPv4 如 203.0.113.10:443）"))?;
    let port = if remote_port == 0 { 443 } else { remote_port };
    Ok(format!(
        "advfirewall firewall add rule name=\"{FAKETCP_RST_RULE_NAME}\" dir=in action=block protocol=TCP remoteip={ipv4} remoteport={port}"
    ))
}

/// 纯函数：返回安全无注入的 `netsh.exe` 删除规则参数串。
pub const fn build_windows_rst_guard_delete_args() -> &'static str {
    "advfirewall firewall delete rule name=\"NNDesk-FakeTCP-RST-Guard\""
}

/// 在 Windows 上通过受控 UAC 提权调用 `netsh.exe` 一键下发 Fake-TCP 出站内核 RST 抑制规则（先清理同名旧规则再新增）。
pub fn apply_windows_rst_guard_rule(remote_ip: &str, remote_port: u16) -> Result<String, String> {
    let add_args = build_windows_rst_guard_netsh_args(remote_ip, remote_port)?;
    #[cfg(all(windows, feature = "desktop"))]
    {
        let _ = run_elevated_netsh(build_windows_rst_guard_delete_args());
        run_elevated_netsh(&add_args)?;
        let port = if remote_port == 0 { 443 } else { remote_port };
        Ok(format!(
            "已通过管理员权限添加 Windows 防火墙规则 `{FAKETCP_RST_RULE_NAME}`（目标 {remote_ip}:{port}）"
        ))
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = add_args;
        Err("一键下发 netsh 防火墙规则仅支持 Windows 桌面端；非 Windows 请点击「复制防火墙 RST 抑制规则」手动执行".to_owned())
    }
}

/// 在 Windows 上通过受控 UAC 提权一键移除 `NNDesk-FakeTCP-RST-Guard` 防火墙规则。
pub fn remove_windows_rst_guard_rule() -> Result<String, String> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        run_elevated_netsh(build_windows_rst_guard_delete_args())?;
        Ok(format!("已移除 Windows 防火墙规则 `{FAKETCP_RST_RULE_NAME}`"))
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        Err("一键移除 netsh 防火墙规则仅支持 Windows 桌面端".to_owned())
    }
}

#[cfg(all(windows, feature = "desktop"))]
fn run_elevated_netsh(params: &str) -> Result<(), String> {
    use std::mem::size_of;
    use windows::{
        Win32::{
            Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0},
            System::Threading::{GetExitCodeProcess, WaitForSingleObject},
            UI::{
                Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
                WindowsAndMessaging::SW_HIDE,
            },
        },
        core::PCWSTR,
    };

    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let netsh = sys_root.join("System32").join("netsh.exe");

    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = netsh
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let args: Vec<u16> = params
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    // SAFETY: 所有宽字符串缓冲在 `ShellExecuteExW` 同步调用期间有效，仅调用系统 `netsh.exe` 与白名单参数。
    if let Err(err) = unsafe { ShellExecuteExW(&mut info) } {
        if unsafe { GetLastError() } == ERROR_CANCELLED {
            return Err("用户取消了管理员权限确认（UAC）".to_owned());
        }
        return Err(format!("提权执行 netsh.exe 失败：{err}"));
    }
    if info.hProcess.is_invalid() {
        return Ok(());
    }
    let handle = info.hProcess;
    let wait_rc = unsafe { WaitForSingleObject(handle, 15_000) };
    let mut exit_code = 0u32;
    let code_res = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    let _ = unsafe { CloseHandle(handle) };
    if wait_rc != WAIT_OBJECT_0 {
        return Err("等待 netsh.exe 执行超时".to_owned());
    }
    if let Err(err) = code_res {
        return Err(format!("读取 netsh.exe 退出码失败：{err}"));
    }
    if exit_code != 0 {
        return Err(format!("netsh.exe 返回非零退出码 {exit_code}"));
    }
    Ok(())
}

/// 生成精确到目标 IP:Port 的内核 `RST` 抑制防火墙规则（不自动改动宿主机配置，供用户审查/一键复制）。
pub fn generate_rst_guard_rules(is_windows: bool, remote_ip: &str, remote_port: u16) -> String {
    let clean_ip = sanitize_rule_ip(remote_ip);
    let port = if remote_port == 0 { 443 } else { remote_port };
    if is_windows {
        format!(
            "# Windows 管理员 PowerShell — 阻止内核 tcpip.sys 对 Fake-TCP 回发 RST\n\
             netsh advfirewall firewall add rule name=\"NNDesk-FakeTCP-RST-Guard\" dir=in action=block protocol=TCP remoteip={clean_ip} remoteport={port}\n\
             # 卸载清理命令：\n\
             # netsh advfirewall firewall delete rule name=\"NNDesk-FakeTCP-RST-Guard\""
        )
    } else {
        format!(
            "# Linux nftables — 阻止内核协议栈对 Fake-TCP 回发 RST\n\
             nft add table inet nndesk_faketcp\n\
             nft add chain inet nndesk_faketcp input '{{ type filter hook input priority 0; }}'\n\
             nft add rule inet nndesk_faketcp input ip saddr {clean_ip} tcp sport {port} drop\n\
             # 卸载清理命令：nft delete table inet nndesk_faketcp"
        )
    }
}

fn sanitize_rule_ip(raw: &str) -> String {
    let host = raw
        .trim()
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(raw.trim());
    if !host.is_empty() && host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        host.to_owned()
    } else {
        "203.0.113.10".to_owned()
    }
}

#[cfg(windows)]
fn is_wpcap_dll_loadable(dll_path: &std::path::Path) -> bool {
    use std::{ffi::c_void, ptr};

    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadErrorMode(dw_new_mode: u32, lp_old_mode: *mut u32) -> i32;
        fn LoadLibraryExW(lp_lib_file_name: *const u16, h_file: *mut c_void, dw_flags: u32)
            -> *mut c_void;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    let wide: Vec<u16> = dll_path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // 静默屏蔽 Windows 缺失入口/旧版 WinPcap `Packet.dll` 冲突弹窗，并用 `LOAD_WITH_ALTERED_SEARCH_PATH`
    // 优先从 `System32\Npcap\` 同目录解析配套 `Packet.dll`，杜绝诊断导出触发系统模态报错框。
    let mut prev_mode = 0u32;
    let changed_mode = unsafe {
        SetThreadErrorMode(
            SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX,
            &mut prev_mode,
        ) != 0
    };
    let module = unsafe {
        if dll_path.is_absolute() {
            LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH)
        } else {
            LoadLibraryW(wide.as_ptr())
        }
    };
    if changed_mode {
        unsafe {
            let _ = SetThreadErrorMode(prev_mode, ptr::null_mut());
        }
    }
    if module.is_null() {
        return false;
    }
    let has_open =
        !unsafe { GetProcAddress(module, c"pcap_open_live".as_ptr().cast()) }.is_null();
    let has_send =
        !unsafe { GetProcAddress(module, c"pcap_sendpacket".as_ptr().cast()) }.is_null();
    let has_next =
        !unsafe { GetProcAddress(module, c"pcap_next_ex".as_ptr().cast()) }.is_null();
    unsafe {
        let _ = FreeLibrary(module);
    }
    has_open && has_send && has_next
}

#[cfg(all(windows, feature = "desktop"))]
fn is_windows_firewall_enabled() -> bool {
    // 直接通过 Win32 RegGetValueW 读取防火墙注册表 DWORD，彻底消除 GUI 进程派生 reg.exe 引起的黑框闪屏与 UI 线程阻塞。
    use std::ffi::c_void;

    use windows::{
        Win32::{
            Foundation::ERROR_SUCCESS,
            System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW},
        },
        core::PCWSTR,
    };

    let subkey: Vec<u16> =
        r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\StandardProfile"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    let value_name: Vec<u16> = "EnableFirewall\0".encode_utf16().collect();
    let mut enabled: u32 = 1;
    let mut byte_len: u32 = std::mem::size_of::<u32>() as u32;

    // SAFETY: 指针指向以 NUL 结尾的 UTF-16 只读缓冲与 4 字节 DWORD 输出槽，由 Win32 API 校验边界。
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut enabled as *mut u32).cast::<c_void>()),
            Some(&mut byte_len),
        )
    };
    if status == ERROR_SUCCESS {
        enabled != 0
    } else {
        true
    }
}

#[cfg(all(windows, not(feature = "desktop")))]
fn is_windows_firewall_enabled() -> bool {
    use std::{os::windows::process::CommandExt, process::Command};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("reg.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\StandardProfile",
            "/v",
            "EnableFirewall",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            text.contains("0x1")
        }
        _ => true,
    }
}

#[cfg(target_os = "linux")]
fn linux_has_cap_net_raw() -> bool {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return false;
    };
    for line in status.lines() {
        if let Some(hex) = line.strip_prefix("CapEff:") {
            if let Ok(bits) = u64::from_str_radix(hex.trim(), 16) {
                return (bits & (1u64 << 13)) != 0;
            }
        }
    }
    false
}
