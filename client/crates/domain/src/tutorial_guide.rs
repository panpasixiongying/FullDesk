//! 图文操作教程录制与 AI 生成领域模型（对标 ToDesk「录制操作 → AI 生成教程 → 编辑并导出」）。
//!
//! 本模块严格保持纯领域层属性：零文件系统、零网络、零平台 API、零 `unsafe`，
//! 负责教程文档/步骤数据结构、步骤语义自然语言合成、连续输入合并、重排编号与可选 AI 润色协议。
//!
//! @author kongweiguang

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::tutorial_video_camera::{
    TutorialAiConfig, TutorialVideoArtifact, TutorialVideoRecordConfig,
};

/// 单个教程允许保留的最大步骤数，防止长时间忘关录制造成无限膨胀。
pub const MAX_TUTORIAL_STEPS: usize = 120;

/// 录制捕捉到的用户操作动作分类。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialActionKind {
    #[default]
    LeftClick,
    DoubleClick,
    RightClick,
    KeyShortcut,
    TextInput,
    WindowSwitch,
    ManualNote,
}

impl TutorialActionKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeftClick => "左键点击",
            Self::DoubleClick => "双击打开",
            Self::RightClick => "右键菜单",
            Self::KeyShortcut => "快捷键",
            Self::TextInput => "文本输入",
            Self::WindowSwitch => "切换窗口",
            Self::ManualNote => "手动标注",
        }
    }
}

/// 教程录制机当前生命周期状态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialRecordingState {
    #[default]
    Idle,
    Recording,
    Paused,
}

/// 支持导出的四种标准图文教程格式（对应 Png / Pdf / Word / Markdown 四宫格菜单）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialExportFormat {
    Png,
    Pdf,
    WordDocx,
    Markdown,
}

impl TutorialExportFormat {
    pub const ALL: [Self; 4] = [Self::Png, Self::Pdf, Self::WordDocx, Self::Markdown];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Png => "导出 Png",
            Self::Pdf => "导出 Pdf",
            Self::WordDocx => "导出 Word",
            Self::Markdown => "导出 Markdown",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Pdf => "pdf",
            Self::WordDocx => "docx",
            Self::Markdown => "md",
        }
    }
}

/// 截图二次标注工具分类（隐私马赛克打码 / 红框圈注 / 红色指示箭头）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialAnnotationKind {
    #[default]
    Mosaic,
    RectBox,
    Arrow,
}

impl TutorialAnnotationKind {
    pub const ALL: [Self; 3] = [Self::Mosaic, Self::RectBox, Self::Arrow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mosaic => "马赛克打码",
            Self::RectBox => "红框圈注",
            Self::Arrow => "指示箭头",
        }
    }
}

/// 归一化坐标系（`0..=10000`）下的单条截图二次标注（与原图分辨率解耦，重绘编号或导出时自动保真）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TutorialStepAnnotation {
    pub id: Uuid,
    pub kind: TutorialAnnotationKind,
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
}

impl TutorialStepAnnotation {
    /// 创建归一化坐标钳制在 `0..=10000` 内的标注条目；过小拖拽（< 80 万分比）返回 `None`。
    pub fn new_clamped(
        kind: TutorialAnnotationKind,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Option<Self> {
        let cx0 = x0.min(10_000);
        let cy0 = y0.min(10_000);
        let cx1 = x1.min(10_000);
        let cy1 = y1.min(10_000);
        let dx = cx0.abs_diff(cx1);
        let dy = cy0.abs_diff(cy1);
        match kind {
            TutorialAnnotationKind::Arrow => {
                if dx < 80 && dy < 80 {
                    return None;
                }
            }
            TutorialAnnotationKind::Mosaic | TutorialAnnotationKind::RectBox => {
                if dx < 80 || dy < 80 {
                    return None;
                }
            }
        }
        Some(Self {
            id: Uuid::new_v4(),
            kind,
            x0: cx0,
            y0: cy0,
            x1: cx1,
            y1: cy1,
        })
    }

    /// 返回按 `(min_x, min_y, max_x, max_y)` 规整后的边界矩形（适用于马赛克与红框）。
    pub fn ordered_rect(self) -> (u16, u16, u16, u16) {
        (
            self.x0.min(self.x1).min(10_000),
            self.y0.min(self.y1).min(10_000),
            self.x0.max(self.x1).min(10_000),
            self.y0.max(self.y1).min(10_000),
        )
    }
}

/// 归一化坐标系（`0..=10000`）下的单步截图局部裁剪框。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TutorialStepCrop {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
}

impl TutorialStepCrop {
    /// 构造规整且有效（宽高至少占原图 5%）的裁剪区域；非法/过小选区返回 `None`。
    pub fn new_clamped(x0: u16, y0: u16, x1: u16, y1: u16) -> Option<Self> {
        let min_x = x0.min(x1).min(10_000);
        let min_y = y0.min(y1).min(10_000);
        let max_x = x0.max(x1).min(10_000);
        let max_y = y0.max(y1).min(10_000);
        if max_x.saturating_sub(min_x) < 500 || max_y.saturating_sub(min_y) < 500 {
            return None;
        }
        Some(Self {
            x0: min_x,
            y0: min_y,
            x1: max_x,
            y1: max_y,
        })
    }
}

/// 单条图文教程步骤（携带点击坐标、前台窗口/控件语义、可编辑标题说明、二次打码标注裁剪与已标注截图路径）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialStep {
    pub id: Uuid,
    pub step_no: u32,
    pub timestamp_ms: u64,
    pub action_kind: TutorialActionKind,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub window_title: String,
    #[serde(default)]
    pub ui_element_name: String,
    #[serde(default)]
    pub ui_element_role: String,
    #[serde(default)]
    pub click_x: Option<i32>,
    #[serde(default)]
    pub click_y: Option<i32>,
    #[serde(default)]
    pub screen_width: u32,
    #[serde(default)]
    pub screen_height: u32,
    /// 同教程目录下的相对截图文件名（如 `step_001.png`）。
    #[serde(default)]
    pub screenshot_file: Option<String>,
    /// 隐私打码马赛克 / 红框圈注 / 红色指示箭头列表（基于原始底图无损重绘）。
    #[serde(default)]
    pub annotations: Vec<TutorialStepAnnotation>,
    /// 可选局部裁剪区域（基于原始底图裁剪，并自动在裁剪后左上角重绘步骤圆标）。
    #[serde(default)]
    pub crop: Option<TutorialStepCrop>,
}

/// 完整的图文操作教程文档（持久化为 `<tutorial_dir>/tutorial.json`）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialDocument {
    pub id: Uuid,
    pub title: String,
    pub summary: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub ai_polished: bool,
    #[serde(default)]
    pub steps: Vec<TutorialStep>,
    /// 同步录制的跟鼠缩放 MP4 视频产物（存在时可一键在工作台打开播放/所在目录）。
    #[serde(default)]
    pub video_artifact: Option<TutorialVideoArtifact>,
}

impl TutorialDocument {
    /// 创建一份空白新教程文档。
    pub fn new(title: impl Into<String>, now_ms: u64) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: title.into(),
            summary: "由 nnDesk-Pro 操作录制器自动生成的图文步骤教程".to_owned(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            ai_polished: false,
            steps: Vec::new(),
            video_artifact: None,
        }
    }

    /// 重新按顺序紧缩编排所有步骤的 `step_no`（从 `1` 开始连续递增）。
    pub fn renumber_steps(&mut self) {
        for (idx, step) in self.steps.iter_mut().enumerate() {
            step.step_no = (idx + 1) as u32;
        }
    }

    /// 移动指定步骤（`delta = -1` 上移，`+1` 下移），返回是否发生实际移动。
    pub fn move_step(&mut self, step_id: Uuid, delta: i32) -> bool {
        let Some(pos) = self.steps.iter().position(|s| s.id == step_id) else {
            return false;
        };
        let target = if delta < 0 {
            pos.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            (pos + delta as usize).min(self.steps.len().saturating_sub(1))
        };
        if target == pos {
            return false;
        }
        let item = self.steps.remove(pos);
        self.steps.insert(target, item);
        self.renumber_steps();
        true
    }

    /// 删除指定步骤并重新连续编号。
    pub fn remove_step(&mut self, step_id: Uuid) -> bool {
        let before = self.steps.len();
        self.steps.retain(|s| s.id != step_id);
        if self.steps.len() != before {
            self.renumber_steps();
            true
        } else {
            false
        }
    }
}

/// 供主控台列表展示的轻量教程摘要（不含冗余截图载荷）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialSummary {
    pub id: Uuid,
    pub title: String,
    pub step_count: usize,
    pub ai_polished: bool,
    pub updated_at_ms: u64,
}

/// 录制实时态与当前活跃教程的统一 UI 快照。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TutorialStudioSnapshot {
    pub recording_state: TutorialRecordingState,
    /// 当前教程的步骤监听、截图或写入告警，独立于可选的 MP4 录制状态。
    pub capture_warning: Option<String>,
    pub active_tutorial: Option<TutorialDocument>,
    pub saved_tutorials: Vec<TutorialSummary>,
    pub last_export_path: Option<String>,
    /// 本机是否已配置外部 OpenAI 兼容润色大模型（界面配置或环境变量 `NNDESK_AI_API_URL` + `NNDESK_AI_API_KEY`）。
    pub external_ai_configured: bool,
    /// 当前持久化的外部 AI 润色/多模态看图配置（供工作台回显与编辑）。
    pub ai_config: TutorialAiConfig,
    /// 当前持久化的跟鼠平滑放大 MP4 录屏配置。
    pub video_config: TutorialVideoRecordConfig,
    /// 当前是否有活跃视频录屏管线正在编码写入。
    pub video_recording_active: bool,
    /// 当前活跃视频录屏已录制时长（毫秒）。
    pub video_elapsed_ms: u64,
    /// 当前活跃视频录屏已编码帧数。
    pub video_frames_encoded: u64,
    /// 最近一次视频录屏启动/编码告警（若有，供界面诚实展示而非静默吞错）。
    pub video_last_warning: Option<String>,
    /// 实时镜头当前倍率百分比（`100` = 全景 `1.0×`，`150` = `1.5×`）。
    pub video_current_zoom_x100: u16,
    /// 实时镜头是否正处于放大跟随中。
    pub video_camera_following: bool,
    /// 实时镜头是否由 `Alt+Z` 手动锁定放大。
    pub video_camera_manual_locked: bool,
    /// 自动放大剩余停留毫秒数（手动锁定时为 0）。
    pub video_camera_remaining_hold_ms: u64,
}

/// 判断一次新的双击事件是否应当就地升级紧邻的前一条 `LeftClick` 步骤，避免双录同一画面。
pub fn should_upgrade_prev_click_to_double(
    prev: &TutorialStep,
    click_xy: (i32, i32),
    now_ms: u64,
) -> bool {
    if prev.action_kind != TutorialActionKind::LeftClick {
        return false;
    }
    if now_ms.saturating_sub(prev.timestamp_ms) > 450 {
        return false;
    }
    match (prev.click_x, prev.click_y) {
        (Some(px), Some(py)) => (px - click_xy.0).abs() <= 14 && (py - click_xy.1).abs() <= 14,
        _ => false,
    }
}

/// 根据原始动作、前台窗口标题与命中的无障碍控件语义，零依赖离线合成自然流畅的中文教程标题与详细说明。
pub fn synthesize_step_copy(
    action: TutorialActionKind,
    window_title: &str,
    element_name: &str,
    element_role: &str,
    detail: Option<&str>,
) -> (String, String) {
    let win = window_title.trim();
    let elem = element_name.trim();
    let role_cn = match element_role.trim().to_ascii_lowercase().as_str() {
        "button" => "按钮",
        "textbox" => "输入框",
        "combobox" => "下拉框",
        "tab" => "标签页",
        "menuitem" => "菜单项",
        "list" => "列表项",
        "tree" => "目录节点",
        "webview" => "页面区域",
        _ => "目标控件",
    };
    let loc_prefix = if win.is_empty() || win.eq_ignore_ascii_case("Program Manager") {
        "在桌面".to_owned()
    } else {
        format!("在「{win}」中")
    };

    match action {
        TutorialActionKind::LeftClick => {
            if !elem.is_empty() {
                (
                    format!("{loc_prefix}点击「{elem}」"),
                    format!("{loc_prefix}找到并左键点击「{elem}」{role_cn}，进入下一步操作。"),
                )
            } else {
                (
                    format!("{loc_prefix}点击高亮标记位置"),
                    format!("{loc_prefix}左键点击截图中蓝色光圈高亮标注的{role_cn}。"),
                )
            }
        }
        TutorialActionKind::DoubleClick => {
            if !elem.is_empty() {
                (
                    format!("{loc_prefix}打开「{elem}」"),
                    format!("{loc_prefix}双击「{elem}」启动或打开对应程序/项目。"),
                )
            } else {
                (
                    format!("{loc_prefix}双击高亮位置打开"),
                    format!("{loc_prefix}鼠标左键双击截图中高亮光圈标注的位置。"),
                )
            }
        }
        TutorialActionKind::RightClick => {
            if !elem.is_empty() {
                (
                    format!("{loc_prefix}右键点击「{elem}」"),
                    format!("{loc_prefix}在「{elem}」上点击鼠标右键以呼出上下文菜单。"),
                )
            } else {
                (
                    format!("{loc_prefix}右键呼出菜单"),
                    format!("{loc_prefix}在截图高亮位置点击鼠标右键打开快捷菜单。"),
                )
            }
        }
        TutorialActionKind::KeyShortcut => {
            let key = detail.unwrap_or("组合键").trim();
            let hint = match key.to_ascii_uppercase().as_str() {
                "CTRL+S" => "保存当前更改",
                "CTRL+C" => "复制所选内容",
                "CTRL+V" => "粘贴剪贴板内容",
                "WIN+R" => "打开系统「运行」窗口",
                "WIN+E" => "打开资源管理器",
                "ALT+TAB" => "切换前台应用窗口",
                _ => "执行对应快捷操作",
            };
            (
                format!("按下快捷键 {key}"),
                format!("{loc_prefix}按下键盘快捷键 {key}，以{hint}。"),
            )
        }
        TutorialActionKind::TextInput => {
            let text = detail.unwrap_or("").trim();
            let target = if elem.is_empty() {
                "当前输入框".to_owned()
            } else {
                format!("「{elem}」")
            };
            if text.is_empty() {
                (
                    format!("在{target}中输入内容"),
                    format!("{loc_prefix}向{target}填写所需文本并确认。"),
                )
            } else {
                (
                    format!("在{target}中输入“{text}”"),
                    format!("{loc_prefix}点击{target}并键入“{text}”。"),
                )
            }
        }
        TutorialActionKind::WindowSwitch => {
            let target = if win.is_empty() { "目标窗口" } else { win };
            (
                format!("切换到「{target}」"),
                format!("将前台焦点切换至「{target}」窗口以继续后续操作。"),
            )
        }
        TutorialActionKind::ManualNote => {
            let note = detail.unwrap_or("关键说明步骤").trim();
            (
                format!("步骤说明：{note}"),
                format!("{loc_prefix}完成关键检查或补充说明：{note}。"),
            )
        }
    }
}

/// 合并同一窗口/控件上紧邻发生的连续 `TextInput` 步骤，并离线智能生成整篇教程标题与导语摘要。
pub fn smart_polish_tutorial_locally(doc: &mut TutorialDocument) {
    let mut merged: Vec<TutorialStep> = Vec::with_capacity(doc.steps.len());
    for step in doc.steps.drain(..) {
        if step.action_kind == TutorialActionKind::TextInput
            && let Some(prev) = merged.last_mut()
            && prev.action_kind == TutorialActionKind::TextInput
            && prev.window_title == step.window_title
            && prev.ui_element_name == step.ui_element_name
            && step.timestamp_ms.saturating_sub(prev.timestamp_ms) <= 5_000
        {
            prev.description = format!(
                "{}；随后继续输入完成。",
                prev.description.trim_end_matches('。')
            );
            prev.timestamp_ms = step.timestamp_ms;
            if step.screenshot_file.is_some() {
                prev.screenshot_file = step.screenshot_file;
            }
            continue;
        }
        merged.push(step);
    }
    doc.steps = merged;
    doc.renumber_steps();

    if !doc.steps.is_empty() {
        let primary_win = doc
            .steps
            .iter()
            .map(|s| s.window_title.trim())
            .find(|w| !w.is_empty() && !w.eq_ignore_ascii_case("Program Manager"))
            .unwrap_or("桌面");
        if doc.title.trim().is_empty() || doc.title.starts_with("新建操作教程") {
            doc.title = format!("{primary_win} 操作图文教程");
        }
        doc.summary = format!(
            "本教程共包含 {} 个清晰操作步骤，覆盖「{primary_win}」的完整操作流程，每步均附带高精度点击高亮截图。",
            doc.steps.len()
        );
    }
    doc.ai_polished = true;
}

/// 构造发往可选 OpenAI 兼容大模型的结构化润色提示词（JSON 输入 → JSON 输出）。
pub fn build_ai_polish_prompt(doc: &TutorialDocument) -> String {
    let mut lines = Vec::with_capacity(doc.steps.len() + 4);
    lines.push(
        "你是专业软件 SOP 图文教程编辑。请根据以下录制步骤，输出严格 JSON：{\"title\":\"...\",\"summary\":\"...\",\"steps\":[{\"step_no\":1,\"title\":\"...\",\"description\":\"...\"}]}。要求中文简明准确、保留原步骤顺序与数量。".to_owned(),
    );
    lines.push(format!("原标题：{}", doc.title));
    for step in &doc.steps {
        lines.push(format!(
            "步骤{} | 动作={} | 窗口={} | 控件={}({}) | 现标题={} | 现说明={}",
            step.step_no,
            step.action_kind.label(),
            step.window_title,
            step.ui_element_name,
            step.ui_element_role,
            step.title,
            step.description
        ));
    }
    lines.join("\n")
}

/// 可选外部大模型润色响应 DTO（允许从 Markdown 代码块中容错提取 JSON）。
#[derive(Deserialize)]
struct AiPolishResponseDto {
    title: Option<String>,
    summary: Option<String>,
    #[serde(default)]
    steps: Vec<AiPolishStepDto>,
}

#[derive(Deserialize)]
struct AiPolishStepDto {
    step_no: u32,
    title: Option<String>,
    description: Option<String>,
}

/// 将外部 AI 返回的 JSON 润色结果安全回写到 `TutorialDocument`（按 `step_no` 精确匹配，绝不丢步或破坏截图绑定）。
pub fn apply_ai_polish_json(doc: &mut TutorialDocument, raw_response: &str) -> Result<(), String> {
    let trimmed = raw_response.trim();
    let json_slice = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && end > start
    {
        &trimmed[start..=end]
    } else {
        return Err("AI 润色响应中未找到合法 JSON 对象".to_owned());
    };
    let parsed: AiPolishResponseDto =
        serde_json::from_str(json_slice).map_err(|err| format!("解析 AI 润色 JSON 失败：{err}"))?;
    if let Some(title) = parsed
        .title
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        doc.title = title;
    }
    if let Some(summary) = parsed
        .summary
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        doc.summary = summary;
    }
    for item in parsed.steps {
        if let Some(target) = doc.steps.iter_mut().find(|s| s.step_no == item.step_no) {
            if let Some(t) = item
                .title
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            {
                target.title = t;
            }
            if let Some(d) = item
                .description
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            {
                target.description = d;
            }
        }
    }
    doc.ai_polished = true;
    Ok(())
}
