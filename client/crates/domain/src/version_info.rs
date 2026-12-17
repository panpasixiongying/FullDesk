//! FullDesk（满血远控）内部主版本与上游基线版本单一真值模块。
//!
//! 设计要点：
//! - 对外发版、窗口标题、应用自更新比对与「设置 → 关于」主徽章均以 `FullDesk` 内部版本为主；
//! - 同时明确展示当前已合并对齐的上游 `nnDesk` 版本号（默认跟随工作区 `Cargo.toml`），遵守 GPL-3.0-or-later 清晰标明上游来源；
//! - 支持 CI/GitHub Actions 在构建时通过环境变量 `FULLDESK_VERSION` 或 `NNDESK_PRO_VERSION` 注入发版版本号（如 `1.0.1`），无需手动改源码。
//!
//! @author kongweiguang

/// 本产品展示名称（FullDesk · 满血远控）。
pub const FORK_PRODUCT_NAME: &str = "FullDesk";

/// 本产品品牌副标题（用于关于页与发布简介）。
pub const FORK_PRODUCT_TAGLINE: &str = "满血远控 · Full 像素 · Full 链路 · Full 效率";

/// 本分支默认内部主版本号（可用编译期环境变量 `FULLDESK_VERSION` / `NNDESK_PRO_VERSION` 覆写）。
pub const FORK_INTERNAL_VERSION: &str = "1.0.0";

/// 上游开源项目名称与仓库标识（遵循 GPL-3.0-or-later 清晰标明上游归属）。
pub const UPSTREAM_PRODUCT_NAME: &str = "nnDesk";
pub const UPSTREAM_REPO_SLUG: &str = "kongweiguang/nndesk";

/// 当前已合并对齐的上游基线版本号（随工作区 `Cargo.toml` 同步更新）。
pub const UPSTREAM_BASE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// FullDesk 内置品牌图标样式（支持运行期零重启热切换标题栏、关于页、系统托盘与任务栏窗口图标）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum BrandIconStyle {
    /// 像素视界（默认）：极光蓝底 + 白色 F + 四角 1:1 满窗取景框 + 电光青像素节点。
    #[default]
    PixelFrame,
    /// 流光金标 · 经典蓝：极光蓝底 + 白色 F + 流光金指针。
    GoldenCursorBlue,
    /// 流光金标 · 陶瓷白：陶瓷白底 + 午夜深蓝 F + 流光金指针（浅色桌面百搭）。
    GoldenCursorLight,
    /// 流光金标 · 曜石黑：曜石黑底 + 纯白 F + 流光金指针（暗夜极客质感）。
    GoldenCursorDark,
}

impl BrandIconStyle {
    /// 所有内置品牌图标样式（按设置页推荐展示顺序排列）。
    pub const ALL: [Self; 4] = [
        Self::PixelFrame,
        Self::GoldenCursorBlue,
        Self::GoldenCursorLight,
        Self::GoldenCursorDark,
    ];

    /// 转为稳定紧凑字节枚举值（供原子状态跨视图实时读取）。
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::PixelFrame => 0,
            Self::GoldenCursorBlue => 1,
            Self::GoldenCursorLight => 2,
            Self::GoldenCursorDark => 3,
        }
    }

    /// 从原子存储字节还原样式（未知值安全回退默认 `PixelFrame`）。
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::GoldenCursorBlue,
            2 => Self::GoldenCursorLight,
            3 => Self::GoldenCursorDark,
            _ => Self::PixelFrame,
        }
    }

    /// 持久化落盘稳定标识字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PixelFrame => "pixel_frame",
            Self::GoldenCursorBlue => "golden_cursor_blue",
            Self::GoldenCursorLight => "golden_cursor_light",
            Self::GoldenCursorDark => "golden_cursor_dark",
        }
    }

    /// 宽容解析持久化字符串（向后兼容旧配置文件与空值）。
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "golden_cursor_blue" | "cursor_blue" | "gold_blue" => Self::GoldenCursorBlue,
            "golden_cursor_light" | "cursor_light" | "gold_light" | "white_gold" => {
                Self::GoldenCursorLight
            }
            "golden_cursor_dark" | "cursor_dark" | "gold_dark" | "black_gold" => {
                Self::GoldenCursorDark
            }
            _ => Self::PixelFrame,
        }
    }

    /// 面向用户的图标主名称。
    pub const fn label(self) -> &'static str {
        match self {
            Self::PixelFrame => "像素视界",
            Self::GoldenCursorBlue => "流光金标 · 蓝",
            Self::GoldenCursorLight => "流光金标 · 白",
            Self::GoldenCursorDark => "流光金标 · 黑",
        }
    }

    /// 面向用户的图标视觉说明。
    pub const fn short_desc(self) -> &'static str {
        match self {
            Self::PixelFrame => "蓝底白 F · 四角满窗框（默认）",
            Self::GoldenCursorBlue => "极光蓝底 · 白 F 流光金标",
            Self::GoldenCursorLight => "陶瓷白底 · 深蓝 F 白色金标",
            Self::GoldenCursorDark => "曜石黑底 · 纯白 F 黑色金标",
        }
    }
}

/// 运行期只读产品版本摘要（供「设置 → 关于」、自更新管理器与 CLI `--version` 共用）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductVersionInfo {
    pub product_name: &'static str,
    pub internal_version: &'static str,
    pub upstream_name: &'static str,
    pub upstream_version: &'static str,
    pub upstream_repo: &'static str,
}

/// 返回当前生效的分支内部主版本号（优先读取编译期 `FULLDESK_VERSION`，其次 `NNDESK_PRO_VERSION`，去掉可选前缀 `v`/`V`）。
pub fn effective_internal_version() -> &'static str {
    option_env!("FULLDESK_VERSION")
        .or(option_env!("NNDESK_PRO_VERSION"))
        .map(str::trim)
        .map(|v| v.strip_prefix('v').or_else(|| v.strip_prefix('V')).unwrap_or(v))
        .filter(|v| !v.is_empty())
        .unwrap_or(FORK_INTERNAL_VERSION)
}

/// 返回当前完整的分支主版本与上游基线版本摘要。
pub fn current_product_version_info() -> ProductVersionInfo {
    ProductVersionInfo {
        product_name: FORK_PRODUCT_NAME,
        internal_version: effective_internal_version(),
        upstream_name: UPSTREAM_PRODUCT_NAME,
        upstream_version: UPSTREAM_BASE_VERSION,
        upstream_repo: UPSTREAM_REPO_SLUG,
    }
}

/// 统一格式化版本号徽章（确保带单个小写 `v` 前缀，如 `v1.0.0`）。
pub fn format_semver_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "v0.0.0".to_owned();
    }
    if let Some(rest) = trimmed.strip_prefix('v').or_else(|| trimmed.strip_prefix('V')) {
        format!("v{rest}")
    } else {
        format!("v{trimmed}")
    }
}

impl ProductVersionInfo {
    /// 格式化内部主版本标签（如 `v1.0.0`）。
    pub fn internal_tag(&self) -> String {
        format_semver_tag(self.internal_version)
    }

    /// 格式化已合并的上游基线版本标签（如 `v0.1.25`）。
    pub fn upstream_tag(&self) -> String {
        format_semver_tag(self.upstream_version)
    }

    /// 格式化「关于」页「已合并上游版本」展示行（如 `nnDesk v0.1.25 (kongweiguang/nndesk)`）。
    pub fn upstream_display_label(&self) -> String {
        format!(
            "{} {} ({})",
            self.upstream_name,
            self.upstream_tag(),
            self.upstream_repo
        )
    }

    /// 格式化「关于」页一键复制的完整版本信息文本。
    pub fn format_about_copy_text(&self, platform_label: &str) -> String {
        format!(
            "{} {} (已合并上游 {} {} · {}) · GPL-3.0-or-later",
            self.product_name,
            self.internal_tag(),
            self.upstream_name,
            self.upstream_tag(),
            platform_label
        )
    }

    /// 格式化 CLI `--version` 输出行。
    pub fn format_cli_version_line(&self) -> String {
        format!(
            "{} {} (upstream {} {})",
            self.product_name,
            self.internal_tag(),
            self.upstream_name,
            self.upstream_tag()
        )
    }
}
