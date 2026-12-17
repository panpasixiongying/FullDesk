//! 图文/视频录制跟鼠平滑缩放虚拟镜头（Spring-Damper Auto-Zoom Camera）、MP4 画质体积档位与可视化 AI 配置模型。
//!
//! 设计约束：
//! - 100% 纯领域层，零平台 API、零文件/网络 I/O、零 `unsafe`；
//! - **严格防越界不变量**：无论鼠标位于录制区域的中心、贴边、四角甚至移出录制框外，
//!   `clamp_viewport_inside_region` 均保证采样视口 100% 落在 `[0, region_w] × [0, region_h]` 内部，
//!   绝不露黑边，绝不拍到录制范围之外的屏幕内容。
//!
//! @author kongweiguang

mod motion;

use motion::Spring;
use serde::{Deserialize, Serialize};

/// 录制 MP4 视频画质与体积档位（基于 H.264/HEVC 可变码率，桌面静态画面自动降频保活，运动放大期间给足高码率保证文字锐利）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialVideoQualityPreset {
    /// 小体积优先：30fps，约 3.5 Mbps 峰值（静止画面自动降频，兼顾小体积与清晰文字）。
    Compact,
    /// 高清锐利（默认）：30fps，约 8.0 Mbps 峰值（跟鼠推拉全局运动期文字依然锐利）。
    #[default]
    Balanced,
    /// 60fps 超清宣传片：60fps，约 14.0 Mbps 峰值（丝滑跟鼠放大，零块效应）。
    Cinema,
}

impl TutorialVideoQualityPreset {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Balanced, Self::Cinema];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "小体积",
            Self::Balanced => "高清锐利",
            Self::Cinema => "60fps 超清",
        }
    }

    pub const fn detail(self) -> &'static str {
        match self {
            Self::Compact => "30fps · 3.5 Mbps",
            Self::Balanced => "30fps · 8 Mbps",
            Self::Cinema => "60fps · 14 Mbps",
        }
    }

    pub const fn target_fps(self) -> u16 {
        match self {
            Self::Compact | Self::Balanced => 30,
            Self::Cinema => 60,
        }
    }

    /// 返回 1080p 基准下的目标码率（kbps），实际写入编码器时按像素面积比例自适应缩放。
    pub const fn target_bitrate_kbps_1080p(self) -> u32 {
        match self {
            Self::Compact => 3_500,
            Self::Balanced => 8_000,
            Self::Cinema => 14_000,
        }
    }

    /// 限制最大输出长边，防止 4K 屏幕录出超大体积文件，同时保持文字清晰锐利。
    pub const fn max_output_width(self) -> u32 {
        match self {
            Self::Compact => 1600,
            Self::Balanced | Self::Cinema => 1920,
        }
    }

    /// 按实际输出分辨率面积自适应计算编码码率（kbps），避免小窗口过编码或放大推拉时糊屏。
    pub fn bitrate_kbps_for(self, width: u32, height: u32) -> u32 {
        let base_pixels = 1920.0_f64 * 1080.0;
        let area = f64::from(width.max(320)) * f64::from(height.max(240));
        let scale = (area / base_pixels).clamp(0.4, 1.45);
        ((f64::from(self.target_bitrate_kbps_1080p()) * scale).round() as u32).clamp(1_200, 20_000)
    }
}

/// 跟鼠放大触发模式：解决用户「不知何时放大、何时跟随」的确定性掌控需求。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoZoomTriggerMode {
    /// 智能自动（默认）：点击聚焦自动放大，操作/打字自动续期不中途弹回，过滤任务栏边缘误触，并随时支持 `Alt+Z` 手动接管。
    #[default]
    SmartAuto,
    /// 手动热键（`Alt+Z`）：点击绝不乱放大，按 `Alt+Z` 锁定放大跟随、再按 `Alt+Z` 平滑回全景，100% 确定可控。
    ManualHotkey,
    /// 每次点击放大（经典模式）：每次左/右键点击均按固定停留时长推进放大并跟随。
    ClickFollow,
}

impl AutoZoomTriggerMode {
    pub const ALL: [Self; 3] = [Self::SmartAuto, Self::ManualHotkey, Self::ClickFollow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::SmartAuto => "智能跟鼠",
            Self::ManualHotkey => "Alt+Z 手动",
            Self::ClickFollow => "每次点击",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::SmartAuto => "点击自动放大 + 操作/打字自动续期 + 过滤任务栏误触 + 支持 Alt+Z",
            Self::ManualHotkey => "仅按 Alt+Z 手动锁定放大/退回全景，点击绝不乱切镜头",
            Self::ClickFollow => "每次鼠标点击均触发固定时长放大跟随",
        }
    }
}

/// 录制期间记录的单段镜头放大时间轴片段（支持落盘 `camera_events.json` 与录后删改重渲染）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ZoomTimelineSegment {
    pub id: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    /// 聚焦中心归一化 X 坐标（`0..=10000`）。
    pub focus_x_norm: u16,
    /// 聚焦中心归一化 Y 坐标（`0..=10000`）。
    pub focus_y_norm: u16,
    /// 该段目标放大倍率百分比（`100..=250`，如 `150` = `1.5×`）。
    pub zoom_x100: u16,
    /// 触发来源（`"点击聚焦"` / `"Alt+Z 手动锁定"` 等）。
    #[serde(default)]
    pub trigger_source: String,
    /// 是否在重渲染导出时保留该放大片段（取消勾选即恢复该时段为 1.0× 全景）。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 实时镜头状态快照（供防录屏实况 HUD 与界面状态胶囊展示当前究竟是全景还是放大跟随中）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveCameraStatus {
    pub is_zoomed: bool,
    pub is_following: bool,
    pub manual_locked: bool,
    pub current_zoom: f64,
    pub remaining_hold_ms: u64,
    pub trigger_mode: AutoZoomTriggerMode,
}

/// 录制锁定区域（屏幕像素坐标）；为 `None` 时录制整个主屏，`Some` 时严格锁定在该矩形内不越界。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TutorialRecordRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl TutorialRecordRegion {
    /// 将区域裁剪至合法屏幕边界 `[0, screen_w] × [0, screen_h]` 并确保最小 64×64。
    pub fn clamped_to_screen(self, screen_w: u32, screen_h: u32) -> Self {
        let max_w = screen_w.max(64);
        let max_h = screen_h.max(64);
        let x = self.x.clamp(0, max_w.saturating_sub(64) as i32);
        let y = self.y.clamp(0, max_h.saturating_sub(64) as i32);
        let avail_w = max_w.saturating_sub(x as u32).max(64);
        let avail_h = max_h.saturating_sub(y as u32).max(64);
        Self {
            x,
            y,
            width: self.width.clamp(64, avail_w),
            height: self.height.clamp(64, avail_h),
        }
    }
}

/// 可供录屏锁定的可见窗口候选目标（用于一键锁定单个应用窗口，避免跟鼠放大越界）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialRecordWindowTarget {
    pub id: String,
    pub title: String,
    pub region: TutorialRecordRegion,
}

/// 视频录屏与跟鼠缩放配置（持久化于本地配置，可随每次录制灵活切换）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialVideoRecordConfig {
    /// 开始录制教程时是否同步录制 MP4 视频（默认开启）。
    #[serde(default = "default_true")]
    pub record_video: bool,
    /// 是否开启宣传片级「跟鼠平滑放大」镜头（点击聚焦平滑推近，空闲平滑回退，且绝不超出录制范围）。
    #[serde(default = "default_true")]
    pub auto_zoom_follow_cursor: bool,
    /// 跟鼠聚焦放大倍率（百分比，`150` = `1.5×`，`175` = `1.75×`，`200` = `2.0×`，合法范围 `100..=250`）。
    #[serde(default = "default_zoom_scale_x100")]
    pub zoom_scale_x100: u16,
    /// 点击触发放大后的停留跟随毫秒数（默认 `2000` ms，之后平滑缩回 `1.0×`）。
    #[serde(default = "default_zoom_hold_ms")]
    pub zoom_hold_ms: u32,
    /// 画质与文件体积档位。
    #[serde(default)]
    pub quality_preset: TutorialVideoQualityPreset,
    /// 是否在视频中叠加半透明点击光圈涟漪。
    #[serde(default = "default_true")]
    pub show_click_ripple: bool,
    /// 是否启用宣传片级圆角渐变画框与柔影衬底（默认关闭以保持 1:1 原生零缩放锐利画质）。
    #[serde(default)]
    pub promo_backdrop: bool,
    /// 是否在输出分辨率叠加锐利矢量光标（即使 2.0× 放大光标依然零锯齿）。
    #[serde(default = "default_true")]
    pub vector_cursor_overlay: bool,
    /// 跟鼠放大触发模式（智能跟鼠 / Alt+Z 手动锁定 / 每次点击）。
    #[serde(default)]
    pub zoom_trigger_mode: AutoZoomTriggerMode,
    /// 录制期间是否显示系统级防录屏实况 HUD 与取景框（`WDA_EXCLUDEFROMCAPTURE`，只给录制者看，绝不录进 MP4）。
    #[serde(default = "default_true")]
    pub show_live_viewfinder_hud: bool,
    /// 放大或非 1:1 缩放时是否自动应用轻度 FidelityFX CAS 对比度自适应锐化，显著提升中文小字边缘清晰度。
    #[serde(default = "default_true")]
    pub adaptive_sharpen_on_zoom: bool,
    /// 是否同步录制本机麦克风人声旁白并混入 MP4 AAC 音轨（默认关闭防意外采音）。
    #[serde(default)]
    pub record_mic_audio: bool,
    /// 是否同步录制本机系统播放声音（WASAPI 环回）并混入 MP4 AAC 音轨（默认关闭）。
    #[serde(default)]
    pub record_system_audio: bool,
    /// 可选锁定录制区域；`None` 表示全主屏，`Some` 时镜头与输出严格锁死在该区域内部。
    #[serde(default)]
    pub capture_region: Option<TutorialRecordRegion>,
}

const fn default_true() -> bool {
    true
}

const fn default_zoom_scale_x100() -> u16 {
    150
}

const fn default_zoom_hold_ms() -> u32 {
    2_200
}

impl Default for TutorialVideoRecordConfig {
    fn default() -> Self {
        Self {
            record_video: true,
            auto_zoom_follow_cursor: true,
            zoom_scale_x100: default_zoom_scale_x100(),
            zoom_hold_ms: default_zoom_hold_ms(),
            quality_preset: TutorialVideoQualityPreset::Balanced,
            show_click_ripple: true,
            promo_backdrop: false,
            vector_cursor_overlay: true,
            zoom_trigger_mode: AutoZoomTriggerMode::SmartAuto,
            show_live_viewfinder_hud: true,
            adaptive_sharpen_on_zoom: true,
            record_mic_audio: false,
            record_system_audio: false,
            capture_region: None,
        }
    }
}

impl TutorialVideoRecordConfig {
    /// 判断本次录屏是否启用了任意音频采集源（麦克风旁白或系统声音）。
    pub const fn wants_audio(&self) -> bool {
        self.record_mic_audio || self.record_system_audio
    }

    /// 返回当前音频轨配置的用户可读标签。
    pub const fn audio_mode_label(&self) -> &'static str {
        match (self.record_mic_audio, self.record_system_audio) {
            (true, true) => "麦克风 + 系统声 (AAC)",
            (true, false) => "麦克风旁白 (AAC)",
            (false, true) => "系统声音 (AAC)",
            (false, false) => "纯画面无音轨",
        }
    }
    /// 返回钳制到合法区间 `[1.0, 2.5]` 的浮点放大倍率。
    pub fn zoom_factor(&self) -> f64 {
        if !self.auto_zoom_follow_cursor {
            return 1.0;
        }
        (f64::from(self.zoom_scale_x100.clamp(100, 250))) / 100.0
    }

    /// 根据录制区域尺寸与画质档位计算偶数对齐的输出视频分辨率 `(out_w, out_h)`。
    pub fn compute_output_dimensions(&self, src_w: u32, src_h: u32) -> (u32, u32) {
        let sw = src_w.max(64);
        let sh = src_h.max(64);
        let max_w = self.quality_preset.max_output_width();
        let (raw_w, raw_h) = if sw > max_w {
            let scaled_h = ((u64::from(sh) * u64::from(max_w)) / u64::from(sw)) as u32;
            (max_w, scaled_h.max(64))
        } else {
            (sw, sh)
        };
        // H.264 YUV420 要求宽高均为偶数
        let even_w = (raw_w & !1).max(64);
        let even_h = (raw_h & !1).max(64);
        (even_w, even_h)
    }
}

/// 单份教程关联的同步录制 MP4 视频产物元数据。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialVideoArtifact {
    /// 相对教程目录的视频文件名（如 `recording.mp4`）。
    pub file_name: String,
    /// 完整本地落盘路径（便于一键定位打开）。
    #[serde(default)]
    pub full_path: String,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u16,
    pub frame_count: u64,
    #[serde(default)]
    pub auto_zoom_used: bool,
    #[serde(default)]
    pub encoder_label: String,
    /// 产物是否包含封装好的 AAC 音轨。
    #[serde(default)]
    pub has_audio: bool,
    /// 音轨来源摘要（如 `"麦克风 + 系统声 (AAC)"` / `"纯画面"`）。
    #[serde(default)]
    pub audio_summary: String,
    /// 录制期间记录的全部跟鼠放大时间轴片段（供录后可视化核对、删改与一键重渲染）。
    #[serde(default)]
    pub zoom_segments: Vec<ZoomTimelineSegment>,
    /// 可选伴随全景原片流路径（`raw_source.nndv`），存在时支持零重录无损按编辑后的时间轴重新渲染 MP4。
    #[serde(default)]
    pub raw_source_path: Option<String>,
    /// 伴随落盘的镜头时间轴 JSON 路径（`camera_events.json`）。
    #[serde(default)]
    pub timeline_json_path: Option<String>,
}

/// 内置主流 OpenAI 兼容大模型服务商预设，一键填入标准接口地址与推荐模型。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialAiProviderPreset {
    #[default]
    DeepSeek,
    Qwen,
    Doubao,
    OpenAi,
    Ollama,
    Custom,
}

impl TutorialAiProviderPreset {
    pub const ALL: [Self; 6] = [
        Self::DeepSeek,
        Self::Qwen,
        Self::Doubao,
        Self::OpenAi,
        Self::Ollama,
        Self::Custom,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::DeepSeek => "DeepSeek",
            Self::Qwen => "通义千问",
            Self::Doubao => "豆包火山",
            Self::OpenAi => "OpenAI",
            Self::Ollama => "本地 Ollama",
            Self::Custom => "自定义兼容",
        }
    }

    pub const fn default_api_url(self) -> &'static str {
        match self {
            Self::DeepSeek => "https://api.deepseek.com/v1/chat/completions",
            Self::Qwen => "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions",
            Self::Doubao => "https://ark.cn-beijing.volces.com/api/v3/chat/completions",
            Self::OpenAi => "https://api.openai.com/v1/chat/completions",
            Self::Ollama => "http://127.0.0.1:11434/v1/chat/completions",
            Self::Custom => "",
        }
    }

    pub const fn default_model(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek-chat",
            Self::Qwen => "qwen-vl-plus",
            Self::Doubao => "doubao-1-5-vision-pro-32k-250115",
            Self::OpenAi => "gpt-4o-mini",
            Self::Ollama => "qwen2.5vl:7b",
            Self::Custom => "gpt-4o-mini",
        }
    }

    pub const fn default_vision_enabled(self) -> bool {
        matches!(self, Self::Qwen | Self::Doubao | Self::OpenAi | Self::Ollama)
    }

    pub const fn requires_api_key(self) -> bool {
        !matches!(self, Self::Ollama)
    }
}

/// 图文教程外部 AI 润色/多模态看图配置（持久化至本地配置，免配系统环境变量即可开箱即用）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialAiConfig {
    #[serde(default)]
    pub provider_preset: TutorialAiProviderPreset,
    #[serde(default)]
    pub api_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    /// 开启后将每步缩略截图以多模态 `image_url`（base64 JPEG）一并发给模型，精准识别自绘界面与无障碍缺失控件。
    #[serde(default = "default_true")]
    pub enable_vision: bool,
}

impl Default for TutorialAiConfig {
    fn default() -> Self {
        Self {
            provider_preset: TutorialAiProviderPreset::DeepSeek,
            api_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            enable_vision: true,
        }
    }
}

impl TutorialAiConfig {
    /// 按服务商预设填充推荐 URL 与模型名（保留用户已输入的 API Key）。
    pub fn apply_preset(&mut self, preset: TutorialAiProviderPreset) {
        self.provider_preset = preset;
        if preset != TutorialAiProviderPreset::Custom {
            self.api_url = preset.default_api_url().to_owned();
            self.model = preset.default_model().to_owned();
            self.enable_vision = preset.default_vision_enabled();
        }
    }

    /// 判断当前配置是否已具备发起外部 LLM 请求的必要字段（本地 Ollama / localhost 允许免 Key）。
    pub fn is_configured(&self) -> bool {
        let url = self.api_url.trim();
        let model = self.model.trim();
        if url.is_empty() || model.is_empty() {
            return false;
        }
        let is_local = url.contains("127.0.0.1") || url.contains("localhost");
        if self.provider_preset.requires_api_key() && !is_local {
            !self.api_key.trim().is_empty()
        } else {
            true
        }
    }

    /// 兼容用户只填 Base URL（如 `https://api.deepseek.com` 或 `.../v1`）或完整 `/chat/completions` 地址，统一规范化为聊天补全端点。
    pub fn normalized_chat_completions_url(&self) -> String {
        let trimmed = self.api_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return String::new();
        }
        if trimmed.ends_with("/chat/completions") {
            trimmed.to_owned()
        } else if trimmed.ends_with("/v1")
            || trimmed.ends_with("/v3")
            || trimmed.ends_with("/compatible-mode/v1")
        {
            format!("{trimmed}/chat/completions")
        } else {
            format!("{trimmed}/v1/chat/completions")
        }
    }
}

/// 严格钳制在录制区域 `[0, region_w] × [0, region_h]` 内部的采样视口矩形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClampedViewport {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub zoom: f64,
}

/// 将任意目标焦点 `(center_x, center_y)` 与放大倍率 `zoom` 投影为**绝不超出录制范围 `[0, region_w] × [0, region_h]`**的采样视口。
///
/// 数学不变量：
/// - `zoom_clamped = zoom.clamp(1.0, 4.0)`
/// - `vw = region_w / zoom_clamped`, `vh = region_h / zoom_clamped`
/// - `cx = clamp(center_x, vw / 2, region_w - vw / 2)`
/// - `cy = clamp(center_y, vh / 2, region_h - vh / 2)`
/// - 结果必然满足 `x >= 0`, `y >= 0`, `x + width <= region_w`, `y + height <= region_h`。
pub fn clamp_viewport_inside_region(
    region_w: u32,
    region_h: u32,
    center_x: f64,
    center_y: f64,
    zoom: f64,
) -> ClampedViewport {
    let rw = f64::from(region_w.max(1));
    let rh = f64::from(region_h.max(1));
    let z = if zoom.is_finite() {
        zoom.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let vw = (rw / z).clamp(1.0, rw);
    let vh = (rh / z).clamp(1.0, rh);
    let half_w = vw * 0.5;
    let half_h = vh * 0.5;
    let safe_cx = if center_x.is_finite() {
        center_x.clamp(half_w, (rw - half_w).max(half_w))
    } else {
        rw * 0.5
    };
    let safe_cy = if center_y.is_finite() {
        center_y.clamp(half_h, (rh - half_h).max(half_h))
    } else {
        rh * 0.5
    };
    let x = (safe_cx - half_w).clamp(0.0, (rw - vw).max(0.0));
    let y = (safe_cy - half_h).clamp(0.0, (rh - vh).max(0.0));
    ClampedViewport {
        x,
        y,
        width: vw,
        height: vh,
        zoom: z,
    }
}

/// 视频渲染层用于绘制点击扩散光圈的轻量瞬态涟漪。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveClickRipple {
    /// 点击点在录制区域内的局部 X 坐标。
    pub local_x: f64,
    /// 点击点在录制区域内的局部 Y 坐标。
    pub local_y: f64,
    /// 动画进度 `0.0..=1.0`（`0.0` 刚点击，`1.0` 消散结束）。
    pub progress: f64,
}

#[derive(Clone, Copy, Debug)]
struct ClickRippleRecord {
    local_x: f64,
    local_y: f64,
    started_ms: u64,
}

/// 跟鼠镜头。缩放和画面偏移量共用同一阻尼曲线，焦点用录制区域的归一化坐标表示。
#[derive(Clone, Debug)]
pub struct AutoZoomCamera {
    region_w: u32,
    region_h: u32,
    enabled: bool,
    trigger_mode: AutoZoomTriggerMode,
    target_zoom_scale: f64,
    hold_ms: u64,
    zoom: Spring,
    pan_x: Spring,
    pan_y: Spring,
    focus: (f64, f64),
    script_segment: Option<(u64, u64)>,
    script_follow_cursor: bool,
    focus_until_ms: u64,
    manual_zoom_locked: bool,
    ripples: Vec<ClickRippleRecord>,
    next_segment_id: u64,
    active_segment: Option<ZoomTimelineSegment>,
    completed_segments: Vec<ZoomTimelineSegment>,
}

impl AutoZoomCamera {
    /// 创建绑定到录制区域 `region_w × region_h` 的虚拟镜头，初始处于 `1.0×` 居中全景态。
    pub fn new(region_w: u32, region_h: u32, config: &TutorialVideoRecordConfig) -> Self {
        let rw = region_w.max(1);
        let rh = region_h.max(1);
        Self {
            region_w: rw,
            region_h: rh,
            enabled: config.auto_zoom_follow_cursor && config.zoom_factor() > 1.01,
            trigger_mode: config.zoom_trigger_mode,
            target_zoom_scale: config.zoom_factor().clamp(1.0, 2.5),
            hold_ms: u64::from(config.zoom_hold_ms.clamp(400, 10_000)),
            zoom: Spring::new(1.0),
            pan_x: Spring::new(0.0),
            pan_y: Spring::new(0.0),
            focus: (0.5, 0.5),
            script_segment: None,
            script_follow_cursor: false,
            focus_until_ms: 0,
            manual_zoom_locked: false,
            ripples: Vec::new(),
            next_segment_id: 1,
            active_segment: None,
            completed_segments: Vec::new(),
        }
    }

    /// 仅接收录制区域内的指针，移出窗口或采样失效时保持原构图。
    fn local_cursor(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let p = (x / f64::from(self.region_w), y / f64::from(self.region_h));
        ((0.0..=1.0).contains(&p.0) && (0.0..=1.0).contains(&p.1)).then_some(p)
    }

    /// 片段只保存入镜焦点，随后由全景原片中的逐帧光标重建运动，避免最后一次移动改写整段构图。
    fn start_segment(&mut self, now_ms: u64, focus: (f64, f64), source: &str) {
        self.close_active_segment(self.focus_until_ms);
        self.focus = focus;
        self.active_segment = Some(ZoomTimelineSegment {
            id: self.next_segment_id,
            start_ms: now_ms,
            end_ms: now_ms.saturating_add(self.hold_ms),
            focus_x_norm: (focus.0 * 10_000.0).round() as u16,
            focus_y_norm: (focus.1 * 10_000.0).round() as u16,
            zoom_x100: (self.target_zoom_scale * 100.0).round() as u16,
            trigger_source: source.into(),
            enabled: true,
        });
        self.next_segment_id = self.next_segment_id.saturating_add(1);
    }

    /// 以实际结束时间封口，短按热键后快速重新放大时不延长上一段。
    fn close_active_segment(&mut self, now_ms: u64) {
        if let Some(mut seg) = self.active_segment.take() {
            seg.end_ms = now_ms.max(seg.start_ms);
            self.completed_segments.push(seg);
        }
    }

    /// 切换 `Alt+Z` 手动放大锁定状态：按一下立即以当前鼠标为中心锁定放大跟随，再按一下立即平滑退回 `1.0×` 全景。
    pub fn toggle_manual_zoom(&mut self, now_ms: u64, local_x: f64, local_y: f64) -> bool {
        if !self.enabled {
            return false;
        }
        if self.manual_zoom_locked || (now_ms <= self.focus_until_ms && self.focus_until_ms > 0) {
            self.manual_zoom_locked = false;
            self.focus_until_ms = 0;
            self.close_active_segment(now_ms.saturating_sub(1));
            false
        } else {
            let focus = self.local_cursor(local_x, local_y).unwrap_or((0.5, 0.5));
            self.start_segment(now_ms, focus, "Alt+Z 手动锁定");
            self.manual_zoom_locked = true;
            true
        }
    }

    /// 键盘输入活跃提示：在 `SmartAuto` 模式下，若当前已处于特写放大态，自动平滑续期避免打字中途突然弹回全景。
    pub fn notify_keyboard_activity(&mut self, now_ms: u64) {
        if !self.enabled || self.trigger_mode != AutoZoomTriggerMode::SmartAuto {
            return;
        }
        if self.manual_zoom_locked {
            if let Some(seg) = self.active_segment.as_mut() {
                seg.end_ms = seg.end_ms.max(now_ms.saturating_add(500));
            }
            return;
        }
        if self.focus_until_ms > 0 && now_ms <= self.focus_until_ms {
            let extended = now_ms.saturating_add(self.hold_ms.min(1_500));
            self.focus_until_ms = self.focus_until_ms.max(extended);
            if let Some(seg) = self.active_segment.as_mut() {
                seg.end_ms = seg.end_ms.max(self.focus_until_ms);
            }
        }
    }

    /// 收到一次鼠标点击事件（录制区域局部坐标）：按触发模式决定是否推近放大并生成点击涟漪。
    pub fn notify_click(&mut self, now_ms: u64, local_x: f64, local_y: f64) {
        let Some(focus) = self.local_cursor(local_x, local_y) else {
            return;
        };
        self.ripples.push(ClickRippleRecord {
            local_x,
            local_y,
            started_ms: now_ms,
        });
        if self.ripples.len() > 8 {
            let overflow = self.ripples.len() - 8;
            self.ripples.drain(0..overflow);
        }
        if !self.enabled || self.trigger_mode == AutoZoomTriggerMode::ManualHotkey || self.manual_zoom_locked {
            return;
        }
        // `SmartAuto` 模式下，未放大时过滤底部任务栏极边缘（高度最底 4.5%，仅大屏 >= 720p）的切换窗口误触点击。
        let already_focused = self.focus_until_ms > 0 && now_ms <= self.focus_until_ms;
        if self.trigger_mode == AutoZoomTriggerMode::SmartAuto
            && !already_focused
            && self.region_h >= 720
            && focus.1 > 0.955
        {
            return;
        }
        if !already_focused {
            self.start_segment(now_ms, focus, "点击聚焦");
        }
        self.focus_until_ms = now_ms.saturating_add(self.hold_ms);
    }

    /// 查询当前镜头实时状态（供防录屏实况 HUD 与界面状态胶囊展示）。
    pub fn live_status(&self, now_ms: u64) -> LiveCameraStatus {
        let in_timed = self.focus_until_ms > 0 && now_ms <= self.focus_until_ms;
        let in_focus = self.enabled && (self.manual_zoom_locked || in_timed);
        let remaining_hold_ms = if self.manual_zoom_locked {
            0
        } else if in_timed {
            self.focus_until_ms.saturating_sub(now_ms)
        } else {
            0
        };
        LiveCameraStatus {
            is_zoomed: self.zoom.value > 1.03,
            is_following: in_focus,
            manual_locked: self.manual_zoom_locked,
            current_zoom: self.zoom.value,
            remaining_hold_ms,
            trigger_mode: self.trigger_mode,
        }
    }

    /// 结束录制时封口所有镜头时间轴片段并返回有序列表（供 `camera_events.json` 与 UI 时间轴展示）。
    pub fn finish_timeline(&mut self, end_ms: u64) -> Vec<ZoomTimelineSegment> {
        self.close_active_segment(end_ms);
        self.completed_segments.clone()
    }

    /// 返回当前时刻所有尚未消散的点击涟漪（进度 `0.0..=1.0`）。
    pub fn active_ripples(&self, now_ms: u64) -> Vec<ActiveClickRipple> {
        self.ripples
            .iter()
            .filter_map(|r| {
                let elapsed = now_ms.saturating_sub(r.started_ms);
                if elapsed <= 420 {
                    Some(ActiveClickRipple {
                        local_x: r.local_x,
                        local_y: r.local_y,
                        progress: (elapsed as f64 / 420.0).clamp(0.0, 1.0),
                    })
                } else {
                    None
                }
            })
            .collect()
    }
}
