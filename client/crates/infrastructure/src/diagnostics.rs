//! 全链路故障诊断环境采集与结构化诊断包落盘：
//! - 零黑框原生采集系统版本与 Build 号、进程权限/完整性级别、DXGI 显卡清单、显示器拓扑（含虚拟屏与刷新率）、
//!   全部本机网卡（区分物理与 VMware/VPN 虚拟网卡）及 Windows 防火墙 `nnDesk` 相关放行规则；
//! - 配合 `diagnostics_log` 提供滚动日志与自动脱敏，支持会话内、连接卡住/失败弹窗与主控制台「关于」三处一键导出。

use std::{
    fs,
    net::IpAddr,
    path::{Path, PathBuf},
};

use chrono::Utc;
use nndesk_domain::current_product_version_info;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::diagnostics_log::{
    DEFAULT_ROLLING_LOG_MAX_BYTES, RollingLogSink, extract_high_signal_log_lines,
    install_diagnostic_panic_hook, read_tail_log_lines, recent_memory_log_lines,
    sanitize_diagnostic_json, sanitize_diagnostic_text,
};

/// 单块本机网卡摘要（用于一眼排查多网卡 VMware/VPN 路由冲突与局域网发现异常）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkInterfaceDiag {
    pub name: String,
    pub ip: String,
    pub family: &'static str,
    pub is_loopback: bool,
    pub is_virtual_hint: bool,
}

/// 单块 GPU 显卡适配器摘要（用于排查核显/独显硬编硬解回退与 D3D11 闪烁）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GpuAdapterDiag {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_mb: u64,
    pub is_software: bool,
}

/// 单块活动显示器拓扑摘要（用于排查多屏 DPI 缩放、虚拟屏与高刷 144Hz 兼容问题）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DisplayMonitorDiag {
    pub device_name: String,
    pub adapter_string: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub is_primary: bool,
    pub is_virtual_hint: bool,
}

/// Windows 防火墙规则摘要（用于排查入站 UDP / `41888` 局域网发现 / P2P 打洞被拦截）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FirewallRuleDiag {
    pub rule_key: String,
    pub summary: String,
}

/// 跨平台系统与运行环境诊断快照。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemEnvDiagnostics {
    pub collected_at: String,
    pub product_name: String,
    pub internal_version: String,
    pub upstream_version: String,
    pub os: &'static str,
    pub arch: &'static str,
    pub os_version_detail: String,
    pub hostname: String,
    pub exe_path: String,
    pub pid: u32,
    pub privilege_level: String,
    pub network_interfaces: Vec<NetworkInterfaceDiag>,
    pub gpus: Vec<GpuAdapterDiag>,
    pub displays: Vec<DisplayMonitorDiag>,
    pub windows_firewall_rules: Vec<FirewallRuleDiag>,
    pub firewall_rule_count: usize,
}

/// 判断网卡名是否属于常见虚拟/隧道网卡（VMware、VirtualBox、Hyper-V、WSL、VPN 等）。
pub fn is_virtual_interface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "vmware",
        "vmnet",
        "virtualbox",
        "vbox",
        "vethernet",
        "hyper-v",
        "wsl",
        "tailscale",
        "wireguard",
        "zerotier",
        "wintun",
        "utun",
        "tun",
        "tap",
        "docker",
        "br-",
        "veth",
        "loopback",
        "radmin",
        "hamachi",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// 采集当前系统的完整环境诊断信息（全程原生 API，零黑框弹窗与零外部脚本依赖）。
pub fn collect_system_environment_diagnostics() -> SystemEnvDiagnostics {
    let ver = current_product_version_info();
    let exe_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "unknown".to_owned());
    let hostname = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_owned());
    let network_interfaces = collect_network_interfaces();
    let windows_firewall_rules = collect_windows_firewall_rules();
    let firewall_rule_count = windows_firewall_rules.len();

    SystemEnvDiagnostics {
        collected_at: Utc::now().to_rfc3339(),
        product_name: ver.product_name.to_owned(),
        internal_version: ver.internal_version.to_owned(),
        upstream_version: ver.upstream_version.to_owned(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        os_version_detail: collect_os_version_detail(),
        hostname,
        exe_path,
        pid: std::process::id(),
        privilege_level: collect_privilege_level(),
        network_interfaces,
        gpus: collect_gpu_adapters(),
        displays: collect_displays(),
        windows_firewall_rules,
        firewall_rule_count,
    }
}

/// 将结构化诊断 JSON 自动脱敏并落盘至 `<data_root>/diagnostics/nndesk-diag-YYYYMMDD-HHMMSS.json`。
pub fn write_diagnostic_report(data_root: &Path, report: &mut Value) -> Result<PathBuf, String> {
    sanitize_diagnostic_json(report);
    let dir = data_root.join("diagnostics");
    fs::create_dir_all(&dir).map_err(|err| format!("创建诊断目录失败：{err}"))?;
    let path = dir.join(format!(
        "nndesk-diag-{}.json",
        Utc::now().format("%Y%m%d-%H%M%S")
    ));
    let content = serde_json::to_string_pretty(report)
        .map_err(|err| format!("序列化诊断报告失败：{err}"))?;
    fs::write(&path, content).map_err(|err| format!("写入诊断报告失败：{err}"))?;
    Ok(path)
}

fn collect_network_interfaces() -> Vec<NetworkInterfaceDiag> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(ifaces.len());
    for iface in ifaces {
        let ip = iface.ip();
        let family = match ip {
            IpAddr::V4(_) => "IPv4",
            IpAddr::V6(_) => "IPv6",
        };
        let is_loopback = ip.is_loopback();
        if is_loopback {
            continue;
        }
        // 跳过链路本地 IPv6（fe80::）以免诊断清单被大量噪音淹没。
        if let IpAddr::V6(v6) = ip
            && (v6.segments()[0] & 0xffc0) == 0xfe80
        {
            continue;
        }
        let is_virtual_hint = is_virtual_interface_name(&iface.name);
        out.push(NetworkInterfaceDiag {
            name: iface.name,
            ip: ip.to_string(),
            family,
            is_loopback,
            is_virtual_hint,
        });
    }
    out
}

#[cfg(all(windows, feature = "desktop"))]
fn collect_os_version_detail() -> String {
    let product = read_hklm_reg_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "ProductName",
    )
    .unwrap_or_else(|| "Windows".to_owned());
    let display_ver = read_hklm_reg_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "DisplayVersion",
    )
    .or_else(|| {
        read_hklm_reg_string(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "ReleaseId")
    })
    .unwrap_or_default();
    let build = read_hklm_reg_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuild",
    )
    .unwrap_or_default();
    let ubr = read_hklm_reg_dword(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "UBR")
        .map(|v| format!(".{v}"))
        .unwrap_or_default();
    if build.is_empty() {
        product
    } else if display_ver.is_empty() {
        format!("{product} (Build {build}{ubr})")
    } else {
        format!("{product} {display_ver} (Build {build}{ubr})")
    }
}

#[cfg(not(all(windows, feature = "desktop")))]
fn collect_os_version_detail() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(raw) = fs::read_to_string("/etc/os-release") {
        for line in raw.lines() {
            if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                return val.trim_matches('"').to_owned();
            }
        }
    }
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(all(windows, feature = "desktop"))]
fn collect_privilege_level() -> String {
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION,
            TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation, TokenIntegrityLevel,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return "Unknown".to_owned();
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let elevated = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok()
            && elevation.TokenIsElevated != 0;

        let mut integrity = "Unknown";
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        if needed > 0 && needed <= 4096 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
                let sid = label.Label.Sid;
                if !sid.is_invalid() {
                    let count = *GetSidSubAuthorityCount(sid) as u32;
                    if count > 0 {
                        let rid = *GetSidSubAuthority(sid, count - 1);
                        integrity = match rid {
                            0x0000..=0x0FFF => "Untrusted",
                            0x1000..=0x1FFF => "Low",
                            0x2000..=0x2FFF => "Medium",
                            0x3000..=0x3FFF => "High",
                            _ => "System",
                        };
                    }
                }
            }
        }
        let _ = CloseHandle(token);
        if elevated {
            format!("{integrity} (Admin)")
        } else {
            integrity.to_owned()
        }
    }
}

#[cfg(not(all(windows, feature = "desktop")))]
fn collect_privilege_level() -> String {
    "Standard".to_owned()
}

#[cfg(all(windows, feature = "desktop"))]
fn collect_gpu_adapters() -> Vec<GpuAdapterDiag> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };

    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    let mut index = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        if let Ok(desc) = unsafe { adapter.GetDesc1() } {
            let desc: DXGI_ADAPTER_DESC1 = desc;
            let nul = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..nul]);
            let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
            gpus.push(GpuAdapterDiag {
                name,
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
                is_software,
            });
        }
        if index >= 16 {
            break;
        }
    }
    gpus
}

#[cfg(not(all(windows, feature = "desktop")))]
fn collect_gpu_adapters() -> Vec<GpuAdapterDiag> {
    Vec::new()
}

#[cfg(all(windows, feature = "desktop"))]
fn collect_displays() -> Vec<DisplayMonitorDiag> {
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW,
        ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
    };
    use windows::core::PCWSTR;

    let mut displays = Vec::new();
    let mut dev_idx = 0u32;
    loop {
        let mut dd = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let ok = unsafe { EnumDisplayDevicesW(PCWSTR::null(), dev_idx, &mut dd, 0) }.as_bool();
        if !ok || dev_idx >= 32 {
            break;
        }
        dev_idx += 1;
        if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE).0 == 0 {
            continue;
        }
        let device_name = utf16_z_to_string(&dd.DeviceName);
        let adapter_string = utf16_z_to_string(&dd.DeviceString);
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let has_mode = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(dd.DeviceName.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut dm,
            )
        }
        .as_bool();
        let lower_adapter = adapter_string.to_ascii_lowercase();
        let is_virtual_hint = lower_adapter.contains("virtual")
            || lower_adapter.contains("idd")
            || lower_adapter.contains("gameviewer")
            || lower_adapter.contains("parsec");
        displays.push(DisplayMonitorDiag {
            device_name,
            adapter_string,
            width: if has_mode { dm.dmPelsWidth } else { 0 },
            height: if has_mode { dm.dmPelsHeight } else { 0 },
            refresh_hz: if has_mode { dm.dmDisplayFrequency } else { 0 },
            is_primary: (dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE).0 != 0,
            is_virtual_hint,
        });
    }
    displays
}

#[cfg(not(all(windows, feature = "desktop")))]
fn collect_displays() -> Vec<DisplayMonitorDiag> {
    Vec::new()
}

#[cfg(all(windows, feature = "desktop"))]
fn collect_windows_firewall_rules() -> Vec<FirewallRuleDiag> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumValueW,
        RegOpenKeyExW,
    };
    use windows::core::PCWSTR;

    let subkey: Vec<u16> =
        r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    }
    .is_err()
    {
        return Vec::new();
    }

    let mut rules = Vec::new();
    let mut name_buf = vec![0u16; 256];
    let mut data_buf = vec![0u8; 4096];
    let mut idx = 0u32;
    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut val_type = REG_VALUE_TYPE::default();
        let status = unsafe {
            RegEnumValueW(
                hkey,
                idx,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut val_type.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if status.is_err() || idx >= 10_000 {
            break;
        }
        idx += 1;
        if val_type != REG_SZ || data_len < 2 {
            continue;
        }
        let u16_len = (data_len as usize) / 2;
        let mut wide = Vec::with_capacity(u16_len);
        for chunk in data_buf[..u16_len * 2].as_chunks::<2>().0 {
            wide.push(u16::from_le_bytes(*chunk));
        }
        while wide.last() == Some(&0) {
            wide.pop();
        }
        let raw_val = String::from_utf16_lossy(&wide);
        let lower = raw_val.to_ascii_lowercase();
        if lower.contains("nndesk") || lower.contains("41888") {
            let rule_key = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            rules.push(FirewallRuleDiag {
                rule_key,
                summary: sanitize_diagnostic_text(&raw_val),
            });
            if rules.len() >= 32 {
                break;
            }
        }
    }
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    rules
}

#[cfg(not(all(windows, feature = "desktop")))]
fn collect_windows_firewall_rules() -> Vec<FirewallRuleDiag> {
    Vec::new()
}

#[cfg(all(windows, feature = "desktop"))]
fn read_hklm_reg_string(subkey: &str, value_name: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;

    let sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut size = 0u32;
    let st = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if st.is_err() || !(2..=4096).contains(&size) {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let mut actual = (buf.len() * 2) as u32;
    let st2 = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual),
        )
    };
    if st2.is_err() {
        return None;
    }
    Some(utf16_z_to_string(&buf))
}

#[cfg(all(windows, feature = "desktop"))]
fn read_hklm_reg_dword(subkey: &str, value_name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::PCWSTR;

    let sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let st = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut out as *mut u32).cast()),
            Some(&mut size),
        )
    };
    st.is_ok().then_some(out)
}

#[cfg(all(windows, feature = "desktop"))]
fn utf16_z_to_string(slice: &[u16]) -> String {
    let nul = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..nul])
}
