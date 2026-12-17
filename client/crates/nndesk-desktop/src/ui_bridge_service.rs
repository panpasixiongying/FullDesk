//! 主控制台「后台系统服务」桥接实现、非 GUI 线程异步等待与生产环境延迟自重启辅助模块（`ui_bridge` 子模块）：
//! - 0ms 读内存缓存的 `HostServiceStatusSnapshot`（不阻塞 GPUI 渲染线程）；
//! - 点击「启用系统服务」或「停用服务」经受控 UAC 白名单动作（`DriverSetupAction::InstallHostService` /
//!   `UninstallHostService`）调用 `nndesk-host.exe` 完成 SCM 注册或卸载，并回读 SCM 真实状态据实反馈；
//! - 生产环境下切换完成后通过绝对路径 PowerShell + 环境变量传参延迟重启当前 `nnDesk.exe`
//!   （完美兼容含空格路径且零命令注入风险），随后优雅退出当前实例以走唯一干净初始化路径。
//!
//! @author kongweiguang

use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    time::{Duration, Instant},
};

use nndesk_domain::DeviceId;
use nndesk_infrastructure::{
    CONFIG_ROOT_ENV_VAR, DriverSetupAction, HostServiceRuntimeState, NNDESK_SERVICE_NAME,
    compute_file_blake3_hex, evaluate_host_service_sync, launch_elevated_host_driver_setup,
    query_windows_service_binary_path, query_windows_service_status, resolve_host_exe_path_from,
};
use nndesk_ui::HostServiceStatusSnapshot;

use super::DesktopUiBridge;
use crate::{runtime::WindowCommand, session_bridge::is_real_gui_thread};

/// 在非 GPUI 主渲染线程（后台执行器或无头测试线程）有界等待 Tokio 异步任务完成，全模块严禁使用 `block_on`。
pub(crate) fn await_off_gui<T, Fut>(
    runtime_handle: &tokio::runtime::Handle,
    timeout: Duration,
    fut: Fut,
) -> Result<T, String>
where
    T: Send + 'static,
    Fut: Future<Output = Result<T, String>> + Send + 'static,
{
    if is_real_gui_thread() {
        return Err("内部安全拦截：禁止在 GPUI 主渲染线程同步等待网络或磁盘 I/O".to_owned());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    runtime_handle.spawn(async move {
        let _ = tx.send(fut.await);
    });
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => Err("等待后台异步操作响应超时".to_owned()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("后台异步运行时已关闭".to_owned()),
    }
}

/// 纯函数：将基础设施层 `HostServiceRuntimeState` 与当前桌面委派状态映射为 UI 只读快照。
pub fn map_host_service_state_to_snapshot(
    state: HostServiceRuntimeState,
    delegated_active: bool,
) -> HostServiceStatusSnapshot {
    match state {
        HostServiceRuntimeState::Unsupported => HostServiceStatusSnapshot {
            supported: false,
            installed: false,
            running: false,
            delegated_active: false,
            needs_upgrade: false,
            upgrade_reason: None,
            running_version: None,
        },
        HostServiceRuntimeState::NotInstalled => HostServiceStatusSnapshot {
            supported: true,
            installed: false,
            running: false,
            delegated_active,
            needs_upgrade: false,
            upgrade_reason: None,
            running_version: None,
        },
        HostServiceRuntimeState::Stopped | HostServiceRuntimeState::StopPending => {
            HostServiceStatusSnapshot {
                supported: true,
                installed: true,
                running: false,
                delegated_active,
                needs_upgrade: false,
                upgrade_reason: None,
                running_version: None,
            }
        }
        HostServiceRuntimeState::Running | HostServiceRuntimeState::StartPending => {
            HostServiceStatusSnapshot {
                supported: true,
                installed: true,
                running: true,
                delegated_active,
                needs_upgrade: false,
                upgrade_reason: None,
                running_version: None,
            }
        }
    }
}

/// 进程内仅计算一次同目录随包 `nndesk-host.exe` 路径与 BLAKE3 指纹，避免 2s 轮询重复读盘。
fn expected_sibling_host_identity() -> Option<(PathBuf, String)> {
    static CACHED: OnceLock<Option<(PathBuf, String)>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let current_exe = std::env::current_exe().ok()?;
            let host_exe = resolve_host_exe_path_from(&current_exe)?;
            let fp = compute_file_blake3_hex(&host_exe).ok()?;
            Some((host_exe, fp))
        })
        .clone()
}

/// 探测本机 SCM 后台系统服务状态及版本/二进制一致性并投影为 `HostServiceStatusSnapshot`（无副作用只读查询）。
pub fn probe_host_service_snapshot(delegated_active: bool) -> HostServiceStatusSnapshot {
    probe_host_service_snapshot_with_ipc(delegated_active, None, None, None)
}

/// 结合控制面 IPC 快照与 SCM 配置只读探测后台系统服务运行状态与是否需要热更新。
pub(crate) fn probe_host_service_snapshot_with_ipc(
    delegated_active: bool,
    ipc_version: Option<&str>,
    ipc_fingerprint: Option<&str>,
    ipc_binary_path: Option<&str>,
) -> HostServiceStatusSnapshot {
    if !cfg!(windows) {
        return HostServiceStatusSnapshot::default();
    }
    let state = query_windows_service_status(NNDESK_SERVICE_NAME)
        .unwrap_or(HostServiceRuntimeState::NotInstalled);
    let mut snapshot = map_host_service_state_to_snapshot(state, delegated_active);
    if !snapshot.running {
        return snapshot;
    }

    let Some((expected_path, expected_fp)) = expected_sibling_host_identity() else {
        return snapshot;
    };

    let scm_path = query_windows_service_binary_path(NNDESK_SERVICE_NAME)
        .ok()
        .flatten();
    let running_path_buf = ipc_binary_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or(scm_path);

    let running_fp = ipc_fingerprint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            running_path_buf
                .as_deref()
                .and_then(|p| compute_file_blake3_hex(p).ok())
        });

    let report = evaluate_host_service_sync(
        ipc_version,
        running_fp.as_deref(),
        running_path_buf.as_deref(),
        nndesk_domain::effective_internal_version(),
        Some(&expected_fp),
        Some(&expected_path),
    );
    snapshot.needs_upgrade = report.needs_upgrade;
    snapshot.upgrade_reason = report.reason;
    snapshot.running_version = report.running_version;
    snapshot
}

impl DesktopUiBridge {
    /// 轮换本机临时验证码：服务委派模式下经命名管道通知系统服务轮换（GUI 主线程零阻塞投递），内嵌模式下本地同步轮换。
    pub(super) fn refresh_temporary_pin_impl(&self) -> Result<String, String> {
        if let Some(ref svc) = self.runtime.service_host {
            if is_real_gui_thread() {
                let svc_bg = Arc::clone(svc);
                self.runtime.runtime_handle.spawn(async move {
                    let _ = svc_bg.rotate_pin().await;
                });
                return Ok(svc.temporary_pin());
            }
            let svc_bg = Arc::clone(svc);
            return await_off_gui(
                &self.runtime.runtime_handle,
                Duration::from_secs(4),
                async move { svc_bg.rotate_pin().await },
            );
        }
        self.runtime.rotate_pin().map_err(|err| err.to_string())
    }

    /// 向主窗口事件循环投递打开指定设备端口映射抽屉指令。
    pub(super) fn open_port_forward_impl(&self, device_id: DeviceId) -> Result<(), String> {
        self.runtime
            .window_command_sender()
            .send(WindowCommand::OpenConsolePortForwardDrawer {
                device_id: Some(device_id),
            })
            .map_err(|err| format!("发送打开端口映射抽屉指令失败：{err}"))
    }

    /// 向主窗口事件循环投递打开指定设备独立文件传输窗口指令。
    pub(super) fn open_file_transfer_window_impl(&self, device_id: DeviceId) -> Result<(), String> {
        self.runtime
            .window_command_sender()
            .send(WindowCommand::OpenFileTransferWindow { device_id })
            .map_err(|err| format!("发送打开文件传输窗口指令失败：{err}"))
    }

    /// 0ms 读取内存缓存的 Windows 后台系统服务状态快照，并在生产环境下按 2s 节流后台静默刷新 SCM 状态，
    /// 确保用户在系统服务管理器外部启停服务时界面能实时同步而绝不阻塞 GPUI 主线程。
    pub(super) fn host_service_status_impl(&self) -> HostServiceStatusSnapshot {
        let cached = self
            .runtime
            .cached_host_service_status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if cfg!(windows) && !is_isolated_runtime() && cached.supported {
            let should_refresh = {
                let mut ts = self
                    .runtime
                    .host_service_status_refreshed_at
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if ts.elapsed() >= Duration::from_secs(2) {
                    *ts = Instant::now();
                    true
                } else {
                    false
                }
            };
            if should_refresh {
                let rt = Arc::clone(&self.runtime);
                self.runtime.runtime_handle.spawn(async move {
                    let delegated = rt.is_service_delegated();
                    let ipc_meta = rt.service_host.as_ref().map(|svc| {
                        let s = svc.snapshot();
                        (
                            svc.is_online(),
                            s.allow_lan_passwordless,
                            s.host_version,
                            s.host_binary_fingerprint,
                            s.host_binary_path,
                        )
                    });
                    // 自愈策略漂移：若桌面侧「局域网免密直连」开关与运行中的后台服务内存态不一致，
                    // 立即增量补发 `UpdateConfig`，防止服务热更新或重启后沿用旧 `ProgramData\nnDesk\host\settings.toml`。
                    if let (Some(svc), Some((true, svc_lan_pw, _, _, _))) =
                        (rt.service_host.as_ref(), ipc_meta.as_ref())
                    {
                        let desktop_settings = rt.cached_settings();
                        if *svc_lan_pw != desktop_settings.access_policy.allow_lan_passwordless {
                            svc.push_config_async(nndesk_infrastructure::HostServiceConfigPatch {
                                device_name: Some(desktop_settings.device_name),
                                relay_policy: Some(desktop_settings.relay_policy),
                                access_policy: Some(desktop_settings.access_policy),
                                enable_lan_discovery: Some(desktop_settings.enable_lan_discovery),
                                ..nndesk_infrastructure::HostServiceConfigPatch::default()
                            });
                        }
                    }
                    if let Ok(fresh) = tokio::task::spawn_blocking(move || {
                        let (ver, fp, bin_path) = match ipc_meta {
                            Some((_, _, v, f, p)) => (Some(v), Some(f), Some(p)),
                            None => (None, None, None),
                        };
                        probe_host_service_snapshot_with_ipc(
                            delegated,
                            ver.as_deref(),
                            fp.as_deref(),
                            bin_path.as_deref(),
                        )
                    })
                    .await
                    {
                        let changed = {
                            let mut guard = rt
                                .cached_host_service_status
                                .lock()
                                .unwrap_or_else(|p| p.into_inner());
                            let diff = *guard != fresh;
                            *guard = fresh;
                            diff
                        };
                        if changed {
                            let _ = rt
                                .window_cmd_tx
                                .send(WindowCommand::RefreshConsoleSnapshots);
                        }
                    }
                });
            }
        }
        cached
    }

    /// 结合当前委派服务快照只读探测本机后台系统服务状态与版本一致性。
    fn probe_current_host_service_snapshot(&self) -> HostServiceStatusSnapshot {
        let ipc_meta = self.runtime.service_host.as_ref().map(|svc| {
            let s = svc.snapshot();
            (s.host_version, s.host_binary_fingerprint, s.host_binary_path)
        });
        let (ver, fp, bin_path) = match ipc_meta {
            Some((v, f, p)) => (Some(v), Some(f), Some(p)),
            None => (None, None, None),
        };
        probe_host_service_snapshot_with_ipc(
            self.runtime.is_service_delegated(),
            ver.as_deref(),
            fp.as_deref(),
            bin_path.as_deref(),
        )
    }

    /// 受控 UAC 提权安装并启动 Windows 后台系统服务，回读 SCM 确认运行后自动重启桌面端切入服务委派模式；
    /// 若服务已在运行、版本一致而当前实例尚未切入委派态（如用户从外部启动了服务），免提权直接重启生效；
    /// 若检测到运行中的后台服务版本/指纹与当前目录随包 `nndesk-host.exe` 不一致，则自动走热更新流程。
    pub(super) fn enable_host_service_impl(&self) -> Result<String, String> {
        let current = self.probe_current_host_service_snapshot();
        if current.running
            && !current.needs_upgrade
            && !self.runtime.is_service_delegated()
            && !is_isolated_runtime()
        {
            *self
                .runtime
                .cached_host_service_status
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = current;
            if schedule_self_relaunch_and_quit(&self.runtime.window_cmd_tx) {
                return Ok("后台系统服务已就绪，正在重启应用切换至服务托管模式…".to_owned());
            }
        }
        launch_elevated_host_driver_setup(DriverSetupAction::InstallHostService)
            .map_err(|err| format!("启用后台系统服务失败：{err}"))?;
        let fresh = self.probe_current_host_service_snapshot();
        *self
            .runtime
            .cached_host_service_status
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = fresh.clone();

        if !fresh.running {
            return Err(
                "后台系统服务未能进入运行态，请检查系统事件日志或以管理员身份重试".to_owned(),
            );
        }
        if !self.runtime.is_service_delegated()
            && !is_isolated_runtime()
            && schedule_self_relaunch_and_quit(&self.runtime.window_cmd_tx)
        {
            return Ok("后台系统服务已启用，正在重启应用切换至服务托管模式…".to_owned());
        }
        Ok("后台系统服务已启用并运行".to_owned())
    }

    /// 受控 UAC 提权一键热更新 Windows 后台系统服务：停止旧版 `NNDeskHostService`、将 SCM 启动路径校准至
    /// 当前桌面端同目录最新 `nndesk-host.exe` 并重新启动；若当前已在服务委派态下，桌面无需退出即可自动重连新版服务！
    pub(super) fn upgrade_host_service_impl(&self) -> Result<String, String> {
        launch_elevated_host_driver_setup(DriverSetupAction::InstallHostService)
            .map_err(|err| format!("热更新后台系统服务失败：{err}"))?;
        // 升级完成后清理旧 IPC 缓存提示并回读 SCM 状态（若已在委派模式，后台 1s 轮询会自动重连新 Worker 管道）
        let fresh = probe_host_service_snapshot(self.runtime.is_service_delegated());
        *self
            .runtime
            .cached_host_service_status
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = fresh.clone();
        let _ = self
            .runtime
            .window_cmd_tx
            .send(WindowCommand::RefreshConsoleSnapshots);

        if !fresh.running {
            return Err(
                "后台系统服务热更新后未能进入运行态，请检查系统事件日志或以管理员身份重试"
                    .to_owned(),
            );
        }
        // 热更新重启 `NNDeskHostService` 后，新 Worker 进程会重新加载 `ProgramData\nnDesk\host\settings.toml`；
        // 此处主动将桌面端当前完整访问策略（含 `allow_lan_passwordless` 局域网免密直连）重试同步至新服务，
        // 避免旧服务落盘的旧配置导致免密直连等新策略在热更新后未生效。
        if let Some(ref svc) = self.runtime.service_host {
            let svc_sync = Arc::clone(svc);
            let settings = self.runtime.cached_settings();
            let patch = nndesk_infrastructure::HostServiceConfigPatch {
                device_name: Some(settings.device_name),
                relay_policy: Some(settings.relay_policy),
                access_policy: Some(settings.access_policy),
                enable_lan_discovery: Some(settings.enable_lan_discovery),
                ..nndesk_infrastructure::HostServiceConfigPatch::default()
            };
            let _ = await_off_gui(
                &self.runtime.runtime_handle,
                Duration::from_secs(6),
                async move {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                    loop {
                        if svc_sync.update_config(patch.clone()).await.is_ok() {
                            return Ok(());
                        }
                        if tokio::time::Instant::now() >= deadline {
                            return Ok(());
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                },
            );
        }
        if !self.runtime.is_service_delegated()
            && !is_isolated_runtime()
            && schedule_self_relaunch_and_quit(&self.runtime.window_cmd_tx)
        {
            return Ok("后台系统服务已热更新为最新版本，正在重启应用切入服务托管模式…".to_owned());
        }
        Ok("后台系统服务已热更新并同步最新访问策略（含局域网免密配置），当前主控台已自动衔接无需重启".to_owned())
    }

    /// 受控 UAC 提权停用并卸载 Windows 后台系统服务，回读 SCM 确认已停止后自动重启桌面端切回普通单进程模式。
    pub(super) fn disable_host_service_impl(&self) -> Result<String, String> {
        launch_elevated_host_driver_setup(DriverSetupAction::UninstallHostService)
            .map_err(|err| format!("停用后台系统服务失败：{err}"))?;
        let fresh = probe_host_service_snapshot(self.runtime.is_service_delegated());
        *self
            .runtime
            .cached_host_service_status
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = fresh.clone();

        if fresh.running {
            return Err("后台系统服务仍在运行中，请稍后重试或检查权限状态".to_owned());
        }
        if self.runtime.is_service_delegated()
            && !is_isolated_runtime()
            && schedule_self_relaunch_and_quit(&self.runtime.window_cmd_tx)
        {
            return Ok("后台系统服务已停用，正在重启应用切换回普通模式…".to_owned());
        }
        Ok("后台系统服务已停用".to_owned())
    }
}

/// 判断当前进程是否通过 `NNDESK_CONFIG_ROOT` 运行在显式隔离目录模式（如双开测试或验收沙盒），
/// 隔离模式下禁止自动切入机器级 SCM 系统服务或拉起自重启。
pub(crate) fn is_isolated_runtime() -> bool {
    std::env::var_os(CONFIG_ROOT_ENV_VAR).is_some_and(|v| !v.is_empty())
}

/// 在 Windows 生产环境通过绝对路径 PowerShell（UTF-16LE `-EncodedCommand` + 环境变量传参）延迟拉起新实例并优雅退出：
/// - 严格仅使用 `CREATE_NO_WINDOW`（绝不与 `DETACHED_PROCESS` 互斥混用，修复旧版 Win32 `CreateProcessW` 标志冲突导致拉起失败、程序直接退出的缺陷）；
/// - 等待旧 PID 退出后再额外缓冲 350ms 确保单实例内核互斥体彻底释放，彻底兼容含空格与中文目录（如 `uu开发`）。
pub(crate) fn schedule_self_relaunch_and_quit(
    window_cmd_tx: &crossbeam_channel::Sender<WindowCommand>,
) -> bool {
    #[cfg(windows)]
    {
        use nndesk_infrastructure::encode_bytes_base64;
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;
        use std::process::{Command, Stdio};
        use tracing::{info, warn};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let Ok(exe_path) = std::env::current_exe() else {
            return false;
        };
        let system_root = std::env::var_os("SystemRoot")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let ps_exe = system_root
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");

        let current_pid = std::process::id().to_string();
        let ps_script = concat!(
            "Wait-Process -Id ([int]$env:NNDESK_OLD_PID) -Timeout 15 -ErrorAction SilentlyContinue; ",
            "Start-Sleep -Milliseconds 350; ",
            "$exe = $env:NNDESK_RELAUNCH_EXE; ",
            "$wd = Split-Path -Parent $exe; ",
            "Start-Process -FilePath $exe -WorkingDirectory $wd"
        );
        let utf16_bytes: Vec<u8> = ps_script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded_cmd = encode_bytes_base64(&utf16_bytes);

        match Command::new(&ps_exe)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                &encoded_cmd,
            ])
            .env("NNDESK_OLD_PID", &current_pid)
            .env("NNDESK_RELAUNCH_EXE", &exe_path)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(_) => {
                info!(exe = %exe_path.display(), "已安排桌面端延迟自重启以完成服务托管模式切换");
                let _ = window_cmd_tx.send(WindowCommand::QuitApplication);
                true
            }
            Err(err) => {
                warn!("安排桌面端自动重启失败，请手动重启 nnDesk：{err}");
                false
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = window_cmd_tx;
        false
    }
}
