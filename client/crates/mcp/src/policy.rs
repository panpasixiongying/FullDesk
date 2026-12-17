//! Human-in-the-Loop 三态控制权（`View | Background | Operate × paused × holder` + 滑动租约）
//! 与本地文件路径防越狱策略。
//!
//! 安全铁律：
//! 1. 人工本地一旦动鼠或触发暂停（`human_pause()`），立即物理冻结一切 AI 键鼠注入，
//!    且**严禁向模型暴露任何自动恢复工具**，必须由本地人工显式调用 `human_resume()` 放行；
//! 2. 模型可见 Schema 中严禁出现任何密码/PIN/私钥字段；
//! 3. 文件读写强拦截应用数据目录、`.ssh`/`.gnupg`/`.aws`/开机启动目录、符号链接逃逸与 Windows 保留设备名。

use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// AI Agent 控制权限三态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    /// 只读观察（仅允许列设备、截图、查 UU 引擎状态）。
    #[default]
    View,
    /// 后台协作（允许终端执行与受限沙箱文件读写，禁止抢占桌面键鼠）。
    Background,
    /// 全权操控（在滑动租约有效且未被人工暂停时，允许精确坐标键鼠注入）。
    Operate,
}

/// Human-in-the-Loop 控制权状态机。
#[derive(Clone, Debug)]
pub struct HumanControlTriad {
    mode: ControlMode,
    paused_by_human: bool,
    holder: Option<String>,
    lease_expires_at: Option<Instant>,
    default_lease_ms: u64,
}

impl Default for HumanControlTriad {
    fn default() -> Self {
        Self::new(ControlMode::View, 120_000)
    }
}

impl HumanControlTriad {
    pub fn new(mode: ControlMode, default_lease_ms: u64) -> Self {
        Self {
            mode,
            paused_by_human: false,
            holder: None,
            lease_expires_at: None,
            default_lease_ms: default_lease_ms.clamp(5_000, 3_600_000),
        }
    }

    /// 人工授权 AI 进入指定模式并签发滑动租约。
    pub fn human_grant(&mut self, mode: ControlMode, holder: impl Into<String>, now: Instant) {
        self.mode = mode;
        self.paused_by_human = false;
        self.holder = Some(holder.into());
        self.lease_expires_at = Some(now + Duration::from_millis(self.default_lease_ms));
    }

    /// 人工物理接管（动鼠/热键）：立即冻结 AI，绝不允许模型自行解除。
    pub fn human_pause(&mut self) {
        self.paused_by_human = true;
    }

    /// 仅允许本地人工 UI 调用解除暂停。
    pub fn human_resume(&mut self, now: Instant) {
        self.paused_by_human = false;
        if self.holder.is_some() {
            self.lease_expires_at = Some(now + Duration::from_millis(self.default_lease_ms));
        }
    }

    pub const fn mode(&self) -> ControlMode {
        self.mode
    }

    pub const fn is_paused(&self) -> bool {
        self.paused_by_human
    }

    pub fn holder(&self) -> Option<&str> {
        self.holder.as_deref()
    }

    /// 校验当前是否允许执行需要 `required` 等级的操作；通过时自动续期滑动租约。
    pub fn authorize(&mut self, required: ControlMode, now: Instant) -> Result<(), &'static str> {
        if required == ControlMode::View {
            return Ok(());
        }
        if self.paused_by_human {
            return Err("HUMAN_PAUSED");
        }
        if let Some(exp) = self.lease_expires_at
            && now > exp
        {
            self.mode = ControlMode::View;
            return Err("LEASE_EXPIRED");
        }
        let permitted = matches!(
            (self.mode, required),
            (ControlMode::Operate, _)
                | (
                    ControlMode::Background,
                    ControlMode::Background | ControlMode::View
                )
                | (ControlMode::View, ControlMode::View)
        );
        if !permitted {
            return Err("CONTROL_MODE_DENIED");
        }
        if self.lease_expires_at.is_some() {
            self.lease_expires_at = Some(now + Duration::from_millis(self.default_lease_ms));
        }
        Ok(())
    }
}

/// 敏感路径黑名单中的路径片段（统一使用 `/` 分隔的小写形式）。
const FORBIDDEN_PATH_SUBSTRINGS: &[&str] = &[
    "/.ssh/",
    "/.gnupg/",
    "/.aws/",
    "/launchagents/",
    "/launchdaemons/",
    "/start menu/programs/startup/",
    "/.nndesk/",
    "/.nndesk-dev/",
    "/vault.toml",
    "/vault.key",
    "/devices.sqlite",
    "/mcp_audit.jsonl",
    "/.mcp_token",
];

/// 组件级敏感名，覆盖相对路径（如 `.ssh/id_rsa` 不会以 `/` 开头）以及任意层级同名目录/凭据文件。
const FORBIDDEN_SEGMENTS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    "launchagents",
    "launchdaemons",
    ".nndesk",
    ".nndesk-dev",
    "vault.toml",
    "vault.key",
    "devices.sqlite",
    "mcp_audit.jsonl",
    ".mcp_token",
];

fn normalize_path_for_policy(raw: &str) -> String {
    raw.replace('\\', "/").to_ascii_lowercase()
}

fn contains_forbidden_path_segment(normalized: &str) -> bool {
    for forbidden in FORBIDDEN_PATH_SUBSTRINGS {
        if normalized.contains(forbidden) || normalized.ends_with(forbidden.trim_end_matches('/')) {
            return true;
        }
    }
    let trimmed = normalized.trim_end_matches('/');
    trimmed
        .split('/')
        .any(|component| FORBIDDEN_SEGMENTS.contains(&component))
}

/// 敏感目录与凭据文件黑名单校验（防 symlink 逃逸、凭据窃取与启动项持久化）。
pub fn validate_mcp_transfer_path(
    raw_path: &str,
    protected_data_dir: &Path,
    is_write: bool,
) -> Result<PathBuf, &'static str> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err("FILESYSTEM_SCOPE_DENIED");
    }
    let path = Path::new(raw_path);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("FILESYSTEM_SCOPE_DENIED");
    }

    // 1. 静态路径敏感片段拦截（含 .ssh / .gnupg / .aws / 启动目录 / 自身数据目录）。
    let normalized_raw = normalize_path_for_policy(raw_path);
    if contains_forbidden_path_segment(&normalized_raw) {
        return Err("FILESYSTEM_SCOPE_DENIED");
    }

    // 2. 规范化解析（拦截符号链接逃逸与悬空链接祖先；写入新文件时逐级向上找到
    //    最近一个真实存在的祖先并规范化，再拼接未创建的后缀，避免中间层符号链接逃逸）。
    let canonical = if is_write && !path.exists() {
        if path.symlink_metadata().is_ok() {
            return Err("FILESYSTEM_SCOPE_DENIED");
        }
        let file_name = path.file_name().ok_or("FILESYSTEM_SCOPE_DENIED")?;
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        let mut existing = if parent.as_os_str().is_empty() {
            std::env::current_dir().map_err(|_| "FILESYSTEM_SCOPE_DENIED")?
        } else {
            parent.to_path_buf()
        };
        let mut tail: Vec<std::ffi::OsString> = vec![file_name.to_os_string()];
        loop {
            match existing.symlink_metadata() {
                Ok(_) if existing.exists() => break,
                Ok(_) => return Err("FILESYSTEM_SCOPE_DENIED"),
                Err(_) => {
                    let Some(name) = existing.file_name() else {
                        break;
                    };
                    tail.push(name.to_os_string());
                    let Some(next_parent) = existing.parent() else {
                        break;
                    };
                    existing = if next_parent.as_os_str().is_empty() {
                        std::env::current_dir().map_err(|_| "FILESYSTEM_SCOPE_DENIED")?
                    } else {
                        next_parent.to_path_buf()
                    };
                }
            }
        }
        let mut resolved = fs::canonicalize(&existing).map_err(|_| "FILESYSTEM_SCOPE_DENIED")?;
        for component in tail.iter().rev() {
            resolved.push(component);
        }
        resolved
    } else {
        fs::canonicalize(path).map_err(|_| "FILESYSTEM_SCOPE_DENIED")?
    };

    // 3. 规范化后再次校验敏感目录（防相对路径或符号链接把目标解析进敏感目录），
    //    并严格禁止触碰受保护的数据目录。
    let canon_str = normalize_path_for_policy(&canonical.to_string_lossy());
    if contains_forbidden_path_segment(&canon_str) {
        return Err("FILESYSTEM_SCOPE_DENIED");
    }
    let protected_canon =
        fs::canonicalize(protected_data_dir).unwrap_or_else(|_| protected_data_dir.to_path_buf());
    let protected_str = normalize_path_for_policy(&protected_canon.to_string_lossy());
    let protected_trimmed = protected_str.trim_end_matches('/');
    if !protected_trimmed.is_empty()
        && (canon_str == protected_trimmed
            || canon_str
                .strip_prefix(protected_trimmed)
                .is_some_and(|rest| rest.starts_with('/')))
    {
        return Err("FILESYSTEM_SCOPE_DENIED");
    }

    Ok(canonical)
}
