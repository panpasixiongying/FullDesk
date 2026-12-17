//! Windows SCM 服务运行态只读查询、幂等安装/路径校准、崩溃自动重启配置与机器级数据目录 ACL 保护子模块。
//!
//! 设计约束：
//! - `query_windows_service_status` 仅申请 `SC_MANAGER_CONNECT | SERVICE_QUERY_STATUS`，普通标准用户进程可直接只读探测；
//! - `ensure_service_data_dir_acl` 使用语言无关内置 SID（`*S-1-5-18` `SYSTEM` 与 `*S-1-5-32-544` `Administrators`），
//!   跨中/英/日文 Windows 一致锁定 `%ProgramData%\nnDesk\host`，杜绝非特权本地用户读取服务 Vault 密钥；
//! - `install_or_update_windows_service` 幂等支持“首次安装”与“升级覆盖路径校准”，并自动配置崩溃后 5s 重启策略并等待进入运行态。
//!
//! @author kongweiguang

use std::path::{Path, PathBuf};

use crate::error::InfraError;

use super::{WindowsServiceConfig, validate_service_name};

/// 系统服务运行二进制与当前桌面端期望二进制的一致性诊断报告（纯数据结构，便于跨平台零硬件单测）。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HostServiceSyncReport {
    /// 是否需要热更新后台 `NNDeskHostService`（版本/指纹或安装路径与当前桌面端同目录 `nndesk-host.exe` 不一致）。
    pub needs_upgrade: bool,
    /// 正在运行的服务声明版本号（旧版二进制未上报时为 `None`）。
    pub running_version: Option<String>,
    /// 当前桌面端期望的内部主版本号。
    pub expected_version: String,
    /// 正在运行的服务二进制路径（来源于 IPC 快照或 SCM `QueryServiceConfigW`）。
    pub running_binary_path: Option<String>,
    /// 当前桌面端同目录随包 `nndesk-host.exe` 路径。
    pub expected_binary_path: Option<String>,
    /// 不一致原因的人类可读说明（供界面横幅与设置页提示）。
    pub reason: Option<String>,
}

/// 纯函数：从 Windows SCM `lpBinaryPathName` 命令行中解析出首个可执行文件路径。
///
/// 兼容带引号路径（如 `"C:\Program Files\nnDesk\nndesk-host.exe" --run-service`）与不带引号路径。
pub fn parse_service_binary_path(cmd_line: &str) -> Option<PathBuf> {
    let trimmed = cmd_line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let path_str = rest[..end].trim();
        return (!path_str.is_empty()).then(|| PathBuf::from(path_str));
    }
    // 未加引号时兼容常见带空格 `.exe` 路径（匹配首个 `.exe` 后跟空白或字符串结束）
    let lower = trimmed.to_ascii_lowercase();
    if let Some(idx) = lower.find(".exe") {
        let after = idx + 4;
        if after == trimmed.len()
            || trimmed[after..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
        {
            let candidate = trimmed[..after].trim();
            if !candidate.is_empty() {
                return Some(PathBuf::from(candidate));
            }
        }
    }
    let first = trimmed.split_whitespace().next()?;
    (!first.is_empty()).then(|| PathBuf::from(first))
}

/// 计算磁盘文件的 BLAKE3 十六进制指纹（流式分块读取，避免大二进制一次性占满内存）。
pub fn compute_file_blake3_hex(path: &Path) -> Result<String, InfraError> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path)
        .map_err(|err| InfraError::storage_io("读取宿主可执行文件计算指纹", err))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|err| InfraError::storage_io("读取宿主可执行文件字节", err))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// 纯函数：判定正在运行的 `NNDeskHostService` 是否与当前桌面端随包 `nndesk-host.exe` 一致。
///
/// 优先级：
/// 1. 若双侧均有非空 BLAKE3 指纹，以二进制指纹是否严格一致为准（精准识别同版本号但新编译的升级包）；
/// 2. 若运行服务为旧版（未上报指纹），但 SCM 二进制磁盘指纹与期望指纹不同，判定需要热更新；
/// 3. 若运行服务上报版本号为空或与期望版本不一致，判定需要热更新；
/// 4. 若两边路径不同且无法确认指纹一致，判定需要热更新。
pub fn evaluate_host_service_sync(
    running_version: Option<&str>,
    running_fingerprint: Option<&str>,
    running_path: Option<&Path>,
    expected_version: &str,
    expected_fingerprint: Option<&str>,
    expected_path: Option<&Path>,
) -> HostServiceSyncReport {
    let norm_running_ver = running_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let norm_running_fp = running_fingerprint
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let norm_expected_fp = expected_fingerprint
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let running_path_str = running_path.map(|p| p.display().to_string());
    let expected_path_str = expected_path.map(|p| p.display().to_string());

    let mut needs_upgrade = false;
    let mut reason: Option<String> = None;

    if let (Some(run_fp), Some(exp_fp)) = (norm_running_fp, norm_expected_fp) {
        if !run_fp.eq_ignore_ascii_case(exp_fp) {
            needs_upgrade = true;
            let ver_hint = norm_running_ver
                .as_deref()
                .map(|v| format!("运行版本 v{v}"))
                .unwrap_or_else(|| "旧版服务二进制".to_owned());
            reason = Some(format!(
                "后台服务（{ver_hint}，指纹 {}…）与当前程序随包 nndesk-host.exe（v{expected_version}，指纹 {}…）不一致",
                &run_fp[..run_fp.len().min(8)],
                &exp_fp[..exp_fp.len().min(8)],
            ));
        }
    } else if let Some(ref run_ver) = norm_running_ver {
        if run_ver != expected_version {
            needs_upgrade = true;
            reason = Some(format!(
                "后台服务版本 v{run_ver} 落后于当前程序版本 v{expected_version}"
            ));
        }
    } else if norm_expected_fp.is_some() {
        needs_upgrade = true;
        reason = Some(format!(
            "检测到旧版后台服务（未上报版本指纹，可能早于 v{expected_version}），建议一键热更新以启用最新能力"
        ));
    }

    if !needs_upgrade
        && let (Some(rp), Some(ep)) = (running_path, expected_path)
        && !paths_case_insensitive_equal(rp, ep)
        && norm_running_fp.is_none()
    {
        needs_upgrade = true;
        reason = Some(format!(
            "后台服务运行路径（{}）与当前目录随包宿主（{}）不同",
            rp.display(),
            ep.display()
        ));
    }

    HostServiceSyncReport {
        needs_upgrade,
        running_version: norm_running_ver,
        expected_version: expected_version.to_owned(),
        running_binary_path: running_path_str,
        expected_binary_path: expected_path_str,
        reason,
    }
}

fn paths_case_insensitive_equal(a: &Path, b: &Path) -> bool {
    let a_str = a.to_string_lossy().replace('/', "\\");
    let b_str = b.to_string_lossy().replace('/', "\\");
    a_str.eq_ignore_ascii_case(&b_str)
}

/// Windows 后台系统服务（`NNDeskHostService`）当前运行状态分类。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostServiceRuntimeState {
    /// 尚未在 Windows SCM 中注册服务。
    NotInstalled,
    /// 已注册服务，但当前处于停止态。
    Stopped,
    /// 服务正在启动过渡中。
    StartPending,
    /// 服务正在稳定运行。
    Running,
    /// 服务正在停止过渡中。
    StopPending,
    /// 非 Windows 平台不支持 Windows SCM 系统服务。
    Unsupported,
}

impl HostServiceRuntimeState {
    /// 判断服务是否已处于运行或正在启动态（桌面端据此进入委派等待而非启动重复内置监听）。
    pub const fn is_active_or_starting(self) -> bool {
        matches!(self, Self::Running | Self::StartPending)
    }
}

/// 只读探测指定 Windows 服务在 SCM 中的当前状态（普通标准用户进程可调用，无副作用）。
#[cfg(windows)]
pub fn query_windows_service_status(
    service_name: &str,
) -> Result<HostServiceRuntimeState, InfraError> {
    use windows::Win32::{
        Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, GetLastError},
        System::Services::{
            OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
            SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
            SERVICE_STOP_PENDING, SERVICE_STOPPED,
        },
    };
    use windows::core::PCWSTR;

    use super::{ScHandleGuard, to_wide_null};

    validate_service_name(service_name)?;
    let name_w = to_wide_null(service_name);

    // SAFETY: 仅申请只读连接权限打开本机 SCM，句柄立即交由 RAII 守卫释放。
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map_err(|err| InfraError::InvalidInput {
            field: "scm",
            reason: format!("连接 Windows 服务管理器查询状态失败：{err}"),
        })?;
    let _scm_guard = ScHandleGuard(scm);

    // SAFETY: `name_w` 以 NUL 结尾，仅请求只读 `SERVICE_QUERY_STATUS`。
    let service = match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_STATUS) }
    {
        Ok(handle) => handle,
        Err(err) => {
            let last = unsafe { GetLastError() };
            if err.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult()
                || last == ERROR_SERVICE_DOES_NOT_EXIST
            {
                return Ok(HostServiceRuntimeState::NotInstalled);
            }
            return Err(InfraError::InvalidInput {
                field: "service",
                reason: format!("查询 Windows 服务 {service_name} 失败：{err}"),
            });
        }
    };
    let _svc_guard = ScHandleGuard(service);

    let mut status = SERVICE_STATUS::default();
    // SAFETY: `service` 句柄有效且具备 `SERVICE_QUERY_STATUS` 权限。
    unsafe { QueryServiceStatus(service, &mut status) }.map_err(|err| {
        InfraError::InvalidInput {
            field: "service_status",
            reason: format!("读取 Windows 服务 {service_name} 状态失败：{err}"),
        }
    })?;

    Ok(match status.dwCurrentState {
        SERVICE_RUNNING => HostServiceRuntimeState::Running,
        SERVICE_START_PENDING => HostServiceRuntimeState::StartPending,
        SERVICE_STOP_PENDING => HostServiceRuntimeState::StopPending,
        SERVICE_STOPPED => HostServiceRuntimeState::Stopped,
        _ => HostServiceRuntimeState::Stopped,
    })
}

/// 只读查询指定 Windows 服务在 SCM 中登记的可执行文件路径（普通标准用户进程可调用，无副作用）。
#[cfg(windows)]
pub fn query_windows_service_binary_path(
    service_name: &str,
) -> Result<Option<PathBuf>, InfraError> {
    use windows::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_DOES_NOT_EXIST, GetLastError},
        System::Services::{
            OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW,
            SC_MANAGER_CONNECT, SERVICE_QUERY_CONFIG,
        },
    };
    use windows::core::PCWSTR;

    use super::{ScHandleGuard, to_wide_null};

    validate_service_name(service_name)?;
    let name_w = to_wide_null(service_name);

    // SAFETY: 仅申请只读连接权限打开本机 SCM，句柄立即交由 RAII 守卫释放。
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map_err(|err| InfraError::InvalidInput {
            field: "scm",
            reason: format!("连接 Windows 服务管理器查询配置失败：{err}"),
        })?;
    let _scm_guard = ScHandleGuard(scm);

    // SAFETY: 仅请求只读 `SERVICE_QUERY_CONFIG`。
    let service = match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG) }
    {
        Ok(handle) => handle,
        Err(err) => {
            let last = unsafe { GetLastError() };
            if err.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult()
                || last == ERROR_SERVICE_DOES_NOT_EXIST
            {
                return Ok(None);
            }
            return Err(InfraError::InvalidInput {
                field: "service",
                reason: format!("打开 Windows 服务 {service_name} 查询配置失败：{err}"),
            });
        }
    };
    let _svc_guard = ScHandleGuard(service);

    let mut needed = 0u32;
    let first = unsafe { QueryServiceConfigW(service, None, 0, &mut needed) };
    if first.is_err() {
        let last = unsafe { GetLastError() };
        if last != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
            return Ok(None);
        }
    }
    if needed == 0 || needed > 128 * 1024 {
        return Ok(None);
    }

    let mut buf = vec![0u8; needed as usize];
    let cfg_ptr = buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    // SAFETY: `buf` 长度严格等于 SCM 返回的 `needed`，且仅在读取完字符串后释放。
    unsafe { QueryServiceConfigW(service, Some(cfg_ptr), needed, &mut needed) }.map_err(|err| {
        InfraError::InvalidInput {
            field: "service_config",
            reason: format!("读取 Windows 服务 {service_name} 路径配置失败：{err}"),
        }
    })?;

    // SAFETY: `QueryServiceConfigW` 成功后 `lpBinaryPathName` 指向缓冲区内以 NUL 结尾的 UTF-16 字符串。
    let cmd_line = unsafe {
        let cfg = &*cfg_ptr;
        if cfg.lpBinaryPathName.is_null() {
            return Ok(None);
        }
        cfg.lpBinaryPathName.to_string().unwrap_or_default()
    };
    Ok(parse_service_binary_path(&cmd_line))
}

/// 非 Windows 平台无 SCM 服务路径。
#[cfg(not(windows))]
pub fn query_windows_service_binary_path(
    service_name: &str,
) -> Result<Option<PathBuf>, InfraError> {
    validate_service_name(service_name)?;
    Ok(None)
}

/// 非 Windows 平台始终返回 `HostServiceRuntimeState::Unsupported`。
#[cfg(not(windows))]
pub fn query_windows_service_status(
    service_name: &str,
) -> Result<HostServiceRuntimeState, InfraError> {
    validate_service_name(service_name)?;
    Ok(HostServiceRuntimeState::Unsupported)
}

/// 创建机器级系统服务数据目录并施加仅限 `SYSTEM` + `Administrators` 访问的 NTFS ACL（防止标准用户读取服务 Vault）。
#[cfg(windows)]
pub fn ensure_service_data_dir_acl(dir: &Path) -> Result<(), InfraError> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SYSTEM_SID_ACL: &str = "*S-1-5-18:(OI)(CI)F";
    const ADMINS_SID_ACL: &str = "*S-1-5-32-544:(OI)(CI)F";

    std::fs::create_dir_all(dir)
        .map_err(|err| InfraError::storage_io("创建系统服务数据目录", err))?;

    let system_root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let icacls_path = system_root.join("System32").join("icacls.exe");
    let output = Command::new(&icacls_path)
        .arg(dir)
        .args(["/inheritance:r", "/grant:r", SYSTEM_SID_ACL, ADMINS_SID_ACL])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| InfraError::SystemControl {
            action: "service_dir_acl",
            reason: format!(
                "调用 {} 锁定服务数据目录权限失败：{err}",
                icacls_path.display()
            ),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(InfraError::SystemControl {
            action: "service_dir_acl",
            reason: format!(
                "配置服务数据目录 {} ACL 失败（exit={:?}）：{} {}",
                dir.display(),
                output.status.code(),
                stdout.trim(),
                stderr.trim()
            ),
        });
    }
    Ok(())
}

/// 非 Windows 平台按常规目录创建处理。
#[cfg(not(windows))]
pub fn ensure_service_data_dir_acl(dir: &Path) -> Result<(), InfraError> {
    std::fs::create_dir_all(dir).map_err(|err| InfraError::storage_io("创建系统服务数据目录", err))
}

/// 幂等安装或更新 Windows 宿主服务、配置崩溃自动重启策略并立即启动至运行态（需要管理员权限）。
#[cfg(windows)]
pub fn install_or_update_windows_service(config: &WindowsServiceConfig) -> Result<(), InfraError> {
    use std::time::{Duration, Instant};

    use windows::Win32::{
        Foundation::{ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_EXISTS, GetLastError},
        System::Services::{
            ChangeServiceConfig2W, ChangeServiceConfigW, ControlService, CreateServiceW,
            OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_ACTION, SC_ACTION_RESTART,
            SC_MANAGER_CREATE_SERVICE, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
            SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL,
            SERVICE_FAILURE_ACTIONSW, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
            SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
        },
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{ScHandleGuard, to_wide_null};

    if let Some(root) = &config.config_root {
        ensure_service_data_dir_acl(root)?;
    }

    // 幂等放行 Windows 防火墙对 `nndesk-host.exe` 的入站直连（Session 0 系统服务不会弹防火墙确认框，
    // 若无放行规则会导致局域网 UDP 直连被静默丢弃并回落中继，从而阻断「局域网免密直连」与 P2P 局域网低延迟）。
    ensure_host_service_firewall_allow(&config.binary_path);

    // 幂等启用 SoftwareSASGeneration（位 0），确保 Windows Server 锁屏下 SendSAS(FALSE) 可直接弹出密码框；
    // 若域组策略只读锁定则仅记录告警，不阻断系统服务安装本身。
    if let Err(err) = crate::platform::win_power_win32::ensure_software_sas_generation_enabled() {
        tracing::warn!(
            %err,
            "安装 Windows 服务时自动启用 SoftwareSASGeneration 策略失败，锁屏 Ctrl+Alt+Del 可能受组策略限制"
        );
    }

    let cmd_line = config.build_service_command_line()?;
    let service_name_w = to_wide_null(&config.service_name);
    let display_name_w = to_wide_null(&config.display_name);
    let cmd_line_w = to_wide_null(&cmd_line);

    // SAFETY: 打开本机 SCM（需要管理员权限），立即交由 RAII 守卫释放。
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CREATE_SERVICE) }
        .map_err(|err| InfraError::InvalidInput {
            field: "scm",
            reason: format!("打开 Windows 服务管理器失败（请使用管理员权限运行）：{err}"),
        })?;
    let _scm_guard = ScHandleGuard(scm);

    let service = match unsafe {
        CreateServiceW(
            scm,
            PCWSTR(service_name_w.as_ptr()),
            PCWSTR(display_name_w.as_ptr()),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            PCWSTR(cmd_line_w.as_ptr()),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    } {
        Ok(handle) => handle,
        Err(err)
            if err.code() == ERROR_SERVICE_EXISTS.to_hresult()
                || unsafe { GetLastError() } == ERROR_SERVICE_EXISTS =>
        {
            // 已存在同名服务：打开并幂等校准可执行路径、显示名与自动启动类型，兼容升级覆盖安装。
            let existing =
                unsafe { OpenServiceW(scm, PCWSTR(service_name_w.as_ptr()), SERVICE_ALL_ACCESS) }
                    .map_err(|open_err| InfraError::InvalidInput {
                    field: "service",
                    reason: format!(
                        "打开既有 Windows 服务 {} 失败：{open_err}",
                        config.service_name
                    ),
                })?;
            // SAFETY: 所有宽字符串均以 NUL 结尾且在调用期间存活。
            unsafe {
                ChangeServiceConfigW(
                    existing,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    PCWSTR(cmd_line_w.as_ptr()),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR(display_name_w.as_ptr()),
                )
            }
            .map_err(|cfg_err| InfraError::InvalidInput {
                field: "service",
                reason: format!(
                    "更新 Windows 服务 {} 启动配置失败：{cfg_err}",
                    config.service_name
                ),
            })?;
            existing
        }
        Err(err) => {
            return Err(InfraError::InvalidInput {
                field: "service",
                reason: format!("注册 Windows 服务 {} 失败：{err}", config.service_name),
            });
        }
    };
    let _svc_guard = ScHandleGuard(service);

    // 配置 SCM 崩溃自愈恢复策略：1/2/后续异常退出分别延迟 5s 自动拉起，1 天无崩溃复位计数。
    let mut actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 10_000,
        },
    ];
    let failure_actions = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: PWSTR::null(),
        lpCommand: PWSTR::null(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    // SAFETY: `failure_actions` 与 `actions` 栈上存活，长度与指针精确匹配。
    let _ = unsafe {
        ChangeServiceConfig2W(
            service,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some((&failure_actions as *const SERVICE_FAILURE_ACTIONSW).cast()),
        )
    };

    // 关键修复：若既有服务已处于运行或启动过渡态（例如旧版本 `nndesk-host.exe` 仍在运行），
    // `ChangeServiceConfigW` 仅更新注册表配置，必须先显式停止旧服务并等待其退出，
    // 随后的 `StartServiceW` 才会真正拉起新路径/新版本的 `nndesk-host.exe`！
    let mut pre_status = SERVICE_STATUS::default();
    if unsafe { QueryServiceStatus(service, &mut pre_status) }.is_ok()
        && matches!(
            pre_status.dwCurrentState,
            SERVICE_RUNNING | SERVICE_START_PENDING
        )
    {
        tracing::info!(
            service = %config.service_name,
            "检测到后台服务正在运行，先优雅停止旧实例以热切换至最新二进制"
        );
        let mut stop_status = SERVICE_STATUS::default();
        let _ = unsafe { ControlService(service, SERVICE_CONTROL_STOP, &mut stop_status) };
        wait_service_stopped_bounded(service);
    }

    // 若服务恰处于 STOP_PENDING，有界等待其退出停止过渡态后再启动。
    let stop_wait_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(service, &mut status) }.is_err() {
            break;
        }
        if status.dwCurrentState != SERVICE_STOP_PENDING || Instant::now() >= stop_wait_deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    // SAFETY: 无额外启动参数；若服务已在运行则按幂等成功处理。
    if let Err(err) = unsafe { StartServiceW(service, None) }
        && err.code() != ERROR_SERVICE_ALREADY_RUNNING.to_hresult()
        && unsafe { GetLastError() } != ERROR_SERVICE_ALREADY_RUNNING
    {
        return Err(InfraError::InvalidInput {
            field: "service_start",
            reason: format!("启动 Windows 服务 {} 失败：{err}", config.service_name),
        });
    }

    // 有界等待至多 8s 确认服务进入 `SERVICE_RUNNING`；若服务启动后立即退回 `SERVICE_STOPPED` 或超时未就绪则返回错误。
    let start_deadline = Instant::now() + Duration::from_secs(8);
    let mut saw_start_pending = false;
    let mut last_state = SERVICE_STOPPED;
    while Instant::now() < start_deadline {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(service, &mut status) }.is_ok() {
            last_state = status.dwCurrentState;
            if status.dwCurrentState == SERVICE_RUNNING {
                return Ok(());
            }
            if status.dwCurrentState == SERVICE_START_PENDING {
                saw_start_pending = true;
            } else if status.dwCurrentState == SERVICE_STOPPED && saw_start_pending {
                return Err(InfraError::InvalidInput {
                    field: "service_start",
                    reason: format!(
                        "Windows 服务 {} 启动后意外停止（win32_exit={}）",
                        config.service_name, status.dwWin32ExitCode
                    ),
                });
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(InfraError::InvalidInput {
        field: "service_start",
        reason: format!(
            "等待 Windows 服务 {} 进入运行态超时（最后状态码：{:?}）",
            config.service_name, last_state
        ),
    })
}

/// 非 Windows 平台对 SCM 安装/更新返回明确未支持提示。
#[cfg(not(windows))]
pub fn install_or_update_windows_service(config: &WindowsServiceConfig) -> Result<(), InfraError> {
    let _ = config.build_service_command_line()?;
    Err(InfraError::invalid_input(
        "platform",
        "当前平台非 Windows，不支持 SCM 服务安装",
    ))
}

/// 在卸载服务前轮询等待服务到达 `SERVICE_STOPPED`（上限 8 秒），防止立刻删除触发挂起标记阻断重装。
#[cfg(windows)]
pub(super) fn wait_service_stopped_bounded(service: windows::Win32::System::Services::SC_HANDLE) {
    use std::time::{Duration, Instant};
    use windows::Win32::System::Services::{QueryServiceStatus, SERVICE_STATUS, SERVICE_STOPPED};

    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(service, &mut status) }.is_err()
            || status.dwCurrentState == SERVICE_STOPPED
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// 幂等为 Session 0 后台系统服务 `nndesk-host.exe` 注册 Windows 防火墙入站直连放行规则（先清理旧同名规则再写入最新路径）。
#[cfg(windows)]
fn ensure_host_service_firewall_allow(binary_path: &Path) {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const RULE_NAME: &str = "NNDesk-Host-Service-LAN";

    let Some(exe_str) = binary_path.to_str() else {
        return;
    };
    let system_root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let netsh = system_root.join("System32").join("netsh.exe");

    let _ = Command::new(&netsh)
        .args(["advfirewall", "firewall", "delete", "rule", &format!("name={RULE_NAME}")])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let prog_arg = format!("program={exe_str}");
    if let Err(err) = Command::new(&netsh)
        .args([
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &format!("name={RULE_NAME}"),
            "dir=in",
            "action=allow",
            &prog_arg,
            "enable=yes",
            "profile=any",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        tracing::warn!(%err, "为 nndesk-host.exe 放行 Windows 防火墙入站规则失败");
    }
}
