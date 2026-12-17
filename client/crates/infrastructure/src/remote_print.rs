//! 安全远程打印落盘与系统打印队列派发器（支持 PDF / PNG / JPG / TXT）。
//!
//! 安全护栏：
//! - 严格校验单任务体积上限（3 MiB）与扩展名白名单；
//! - 剥离目录穿越与 Windows 保留设备名（`CON`/`PRN`/`AUX`/`NUL`/`COM1..9`/`LPT1..9`）；
//! - 仅写入隔离临时打印目录并通过系统默认打印队列异步提交。

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// 单次远程打印任务载荷上限（3 MiB，低于 4 MiB Plane 0 控制帧上限）。
pub const MAX_REMOTE_PRINT_BYTES: usize = 3 * 1024 * 1024;

/// 允许远程打印的安全扩展名白名单。
pub const ALLOWED_PRINT_EXTENSIONS: &[&str] = &["pdf", "png", "jpg", "jpeg", "txt"];

/// 远程打印落盘校验结果。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedPrintJob {
    pub file_path: PathBuf,
    pub sanitized_name: String,
    pub size_bytes: usize,
}

/// 校验并净化远程打印文件名（拒绝空名、目录穿越、非法扩展名与 Windows 保留设备名）。
pub fn sanitize_print_file_name(raw_name: &str) -> Result<String, String> {
    let base = raw_name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." {
        return Err("打印文件名不能为空或包含路径穿越".to_owned());
    }
    if base.len() > 160 {
        return Err("打印文件名过长（上限 160 字符）".to_owned());
    }
    if base
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err("打印文件名包含非法字符".to_owned());
    }
    let stem_upper = base
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    if matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(format!("拒绝 Windows 保留设备名作为打印文件：{base}"));
    }
    let ext = Path::new(base)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !ALLOWED_PRINT_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!(
            "不支持的远程打印格式 `.{ext}`，仅允许：{:?}",
            ALLOWED_PRINT_EXTENSIONS
        ));
    }
    Ok(base.to_owned())
}

/// 将远程打印任务安全落盘至隔离打印暂存目录。
pub fn stage_remote_print_job(
    spool_root: &Path,
    job_id: u64,
    file_name: &str,
    payload: &[u8],
) -> Result<StagedPrintJob, String> {
    if payload.is_empty() {
        return Err("远程打印内容为空".to_owned());
    }
    if payload.len() > MAX_REMOTE_PRINT_BYTES {
        return Err(format!(
            "远程打印内容超过上限（{} > {} 字节）",
            payload.len(),
            MAX_REMOTE_PRINT_BYTES
        ));
    }
    let clean = sanitize_print_file_name(file_name)?;
    fs::create_dir_all(spool_root).map_err(|err| format!("创建远程打印暂存目录失败：{err}"))?;
    let target = spool_root.join(format!("job-{job_id}-{clean}"));
    fs::write(&target, payload).map_err(|err| format!("写入远程打印暂存文件失败：{err}"))?;
    Ok(StagedPrintJob {
        file_path: target,
        sanitized_name: clean,
        size_bytes: payload.len(),
    })
}

/// 将已落盘的安全打印文件提交至操作系统默认打印队列（不阻塞调用线程）。
pub fn dispatch_os_print(staged: &StagedPrintJob) -> Result<String, String> {
    #[cfg(windows)]
    {
        // 使用 PowerShell Start-Process -Verb Print 调用系统注册的打印处理器，带 CREATE_NO_WINDOW 杜绝黑框闪屏。
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let escaped = staged.file_path.to_string_lossy().replace('\'', "''");
        let cmd = format!("Start-Process -FilePath '{escaped}' -Verb Print");
        let status = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &cmd])
            .status()
            .map_err(|err| format!("调用 Windows 打印队列失败：{err}"))?;
        if status.success() {
            Ok(format!("已提交至本机默认打印机：{}", staged.sanitized_name))
        } else {
            Err(format!("Windows 打印队列返回异常退出码：{status}"))
        }
    }
    #[cfg(not(windows))]
    {
        let status = Command::new("lp")
            .arg(&staged.file_path)
            .status()
            .map_err(|err| format!("调用系统 lp 打印命令失败：{err}"))?;
        if status.success() {
            Ok(format!(
                "已提交至系统打印队列（lp）：{}",
                staged.sanitized_name
            ))
        } else {
            Err(format!("lp 打印命令返回异常退出码：{status}"))
        }
    }
}

/// 根据已通过白名单校验的文件名推断远程打印 MIME 类型。
pub fn infer_print_mime_type(file_name: &str) -> &'static str {
    match Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// 弹出系统原生文件选择器挑选待远程打印的本地文档（`.pdf/.png/.jpg/.jpeg/.txt`，≤3 MiB）。
/// 返回 `Ok(None)` 表示用户主动取消选择。
pub fn pick_local_print_file() -> Result<Option<(String, String, Vec<u8>)>, String> {
    #[cfg(windows)]
    let selected_path: Option<PathBuf> = {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = '选择发往远端打印的文件（PDF / 图片 / TXT，≤3 MiB）'
$dlg.Filter = '支持打印文件 (*.pdf;*.png;*.jpg;*.jpeg;*.txt)|*.pdf;*.png;*.jpg;*.jpeg;*.txt'
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
    Write-Output $dlg.FileName
}
"#;
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-STA",
                "-WindowStyle",
                "Hidden",
                "-Command",
                script,
            ])
            .output()
            .map_err(|err| format!("打开系统文件选择器失败：{err}"))?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if text.is_empty() {
            None
        } else {
            Some(PathBuf::from(text))
        }
    };
    #[cfg(not(windows))]
    let selected_path: Option<PathBuf> = None;

    let Some(path) = selected_path else {
        return Ok(None);
    };
    let raw_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "无法读取选中文件的文件名".to_owned())?;
    let clean_name = sanitize_print_file_name(raw_name)?;
    let bytes =
        fs::read(&path).map_err(|err| format!("读取本地文件 `{clean_name}` 失败：{err}"))?;
    if bytes.is_empty() {
        return Err("选中的文件内容为空".to_owned());
    }
    if bytes.len() > MAX_REMOTE_PRINT_BYTES {
        return Err(format!(
            "文件 `{clean_name}` 超过 3 MiB 远程打印上限（当前 {:.2} MiB）",
            bytes.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    let mime = infer_print_mime_type(&clean_name).to_owned();
    Ok(Some((clean_name, mime, bytes)))
}
