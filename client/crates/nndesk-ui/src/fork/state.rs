//! 主控制台 Fork 子状态容器（`ForkConsoleState`）：集中托管图文教程工作室的全部输入框实体、
//! 截图二次标注/裁剪画板交互态与 AI 模型配置草稿，将 `MainConsoleView` 的上游热点改动收窄到 1 个字段。
//!
//! @author kongweiguang

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    Bounds, Context, Entity, Pixels, Point, Window, component::input::InputState, prelude::*,
};
use nndesk_domain::{
    DeepLinkCheckupReport, TutorialAiProviderPreset, TutorialAnnotationKind,
    TutorialRecordWindowTarget,
};
use uuid::Uuid;

/// 截图二次标注画板当前选中的交互工具。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TutorialAnnotateTool {
    #[default]
    Mosaic,
    RectBox,
    Arrow,
    Crop,
}

impl TutorialAnnotateTool {
    pub const ALL: [Self; 4] = [Self::Mosaic, Self::RectBox, Self::Arrow, Self::Crop];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mosaic => "马赛克打码",
            Self::RectBox => "红框圈注",
            Self::Arrow => "指示箭头",
            Self::Crop => "局部裁剪",
        }
    }

    pub const fn short_tip(self) -> &'static str {
        match self {
            Self::Mosaic => "拖框遮挡密码、IP、账号等敏感信息",
            Self::RectBox => "拖框醒目红框圈出重点按钮或区域",
            Self::Arrow => "从起点拖向目标位置绘制红色指示箭头",
            Self::Crop => "拖框保留画面核心区域，自动重绘左上角步标",
        }
    }

    pub const fn as_annotation_kind(self) -> Option<TutorialAnnotationKind> {
        match self {
            Self::Mosaic => Some(TutorialAnnotationKind::Mosaic),
            Self::RectBox => Some(TutorialAnnotationKind::RectBox),
            Self::Arrow => Some(TutorialAnnotationKind::Arrow),
            Self::Crop => None,
        }
    }
}

/// 最近一次绘制的标注画板 `(外层容器 Bounds, ObjectFit::Contain 成像矩形)` 共享槽。
pub type TutorialCanvasBounds = Rc<RefCell<Option<(Bounds<Pixels>, Bounds<Pixels>)>>>;

/// 主控制台 Fork 扩展子状态（单字段挂载在 `MainConsoleView.fork`）。
pub struct ForkConsoleState {
    pub tutorial_title_input: Entity<InputState>,
    pub tutorial_summary_input: Entity<InputState>,
    pub tutorial_step_title_input: Entity<InputState>,
    pub tutorial_step_desc_input: Entity<InputState>,
    pub tutorial_editing_step_id: Option<Uuid>,
    pub tutorial_export_menu_open: bool,
    pub tutorial_ai_panel_open: bool,
    pub tutorial_ai_testing: bool,
    pub tutorial_ai_preset: TutorialAiProviderPreset,
    pub tutorial_ai_vision: bool,
    pub tutorial_ai_url_input: Entity<InputState>,
    pub tutorial_ai_key_input: Entity<InputState>,
    pub tutorial_ai_model_input: Entity<InputState>,
    pub tutorial_busy: bool,
    pub tutorial_video_rerendering: bool,
    pub tutorial_live_polling: bool,
    pub tutorial_record_windows: Vec<TutorialRecordWindowTarget>,
    /// 当前展开「打码 / 标注 / 裁剪」画板的步骤 ID。
    pub tutorial_annotating_step_id: Option<Uuid>,
    /// 截图二次标注画板当前激活工具。
    pub tutorial_annotate_tool: TutorialAnnotateTool,
    /// 鼠标在标注画板内按下拖动时的起止点（窗口坐标）。
    pub tutorial_drag_start: Option<Point<Pixels>>,
    pub tutorial_drag_current: Option<Point<Pixels>>,
    /// 最近一次绘制的标注画板 `(外层容器 Bounds, ObjectFit::Contain 成像矩形)`（由 GPUI `canvas` 实时回填）。
    pub tutorial_canvas_bounds: TutorialCanvasBounds,
    /// 「NN 企业级增强引擎 · 一键深度链路体检」是否正在探测中。
    pub link_checkup_busy: bool,
    /// 最近一次完成的深度链路体检报告（包含 12 档包长扫描条、ECMP 4 路健康条与综合评分）。
    pub latest_link_checkup: Option<DeepLinkCheckupReport>,
}

impl ForkConsoleState {
    /// 初始化全部 Fork 控制台子状态与输入框实体。
    pub fn new<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Self {
        let tutorial_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入图文教程标题"));
        let tutorial_summary_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入教程导语/适用场景摘要"));
        let tutorial_step_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入本步骤标题"));
        let tutorial_step_desc_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入本步骤详细操作说明"));
        let tutorial_ai_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://api.deepseek.com/v1/chat/completions")
        });
        let tutorial_ai_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴对应平台 API Key（本地 Ollama 可留空）")
                .masked(true)
        });
        let tutorial_ai_model_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("例如 deepseek-chat / qwen-vl-max / gpt-4o-mini")
        });

        Self {
            tutorial_title_input,
            tutorial_summary_input,
            tutorial_step_title_input,
            tutorial_step_desc_input,
            tutorial_editing_step_id: None,
            tutorial_export_menu_open: false,
            tutorial_ai_panel_open: false,
            tutorial_ai_testing: false,
            tutorial_ai_preset: TutorialAiProviderPreset::DeepSeek,
            tutorial_ai_vision: true,
            tutorial_ai_url_input,
            tutorial_ai_key_input,
            tutorial_ai_model_input,
            tutorial_busy: false,
            tutorial_video_rerendering: false,
            tutorial_live_polling: false,
            tutorial_record_windows: Vec::new(),
            tutorial_annotating_step_id: None,
            tutorial_annotate_tool: TutorialAnnotateTool::Mosaic,
            tutorial_drag_start: None,
            tutorial_drag_current: None,
            tutorial_canvas_bounds: Rc::new(RefCell::new(None)),
            link_checkup_busy: false,
            latest_link_checkup: None,
        }
    }

    /// 退出标注模式或重置拖拽态。
    pub fn clear_annotation_drag(&mut self) {
        self.tutorial_drag_start = None;
        self.tutorial_drag_current = None;
    }
}
