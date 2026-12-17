//! Fork UI 扩展子桥接接口（`ForkUiBridge`）：集中承载图文教程工作室（录制、AI 润色、
//! 截图隐私打码/红框/箭头/局部裁剪、跟鼠 MP4 含 AAC 音轨配置、四格式导出）与 AI 边做边录联动，
//! 避免继续向核心 `UiAppBridge` 平铺大量扩展方法。
//!
//! @author kongweiguang

use nndesk_domain::{
    AiAgentSessionSnapshot, DeepLinkCheckupReport, TutorialAiConfig, TutorialAnnotationKind,
    TutorialExportFormat, TutorialRecordWindowTarget, TutorialStudioSnapshot,
    TutorialVideoRecordConfig, ZoomTimelineSegment,
};
use uuid::Uuid;

/// Fork 专属 UI 桥接扩展接口（通过 `UiAppBridge::fork_bridge()` 单点 Seam 注入）。
pub trait ForkUiBridge: Send + Sync {
    /// 获取图文操作教程工作室当前完整快照。
    fn tutorial_studio_snapshot(&self) -> TutorialStudioSnapshot;

    /// 新建并开启图文 + 可选跟鼠 MP4（含可选 AAC 音轨）录制。
    fn tutorial_start_recording(
        &self,
        title: Option<&str>,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 暂停或继续当前操作录制与 MP4 录屏。
    fn tutorial_toggle_pause(&self) -> Result<TutorialStudioSnapshot, String>;

    /// 停止录制并自动合并步骤、封口 MP4（含音轨）生成图文教程。
    fn tutorial_stop_and_generate(&self) -> Result<TutorialStudioSnapshot, String>;

    /// 手动补截当前画面作为一步。
    fn tutorial_capture_manual_step(
        &self,
        note: Option<&str>,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 执行 AI 润色（本地离线智能润色 + 可选多模态 Vision / OpenAI 兼容大模型增强）。
    fn tutorial_ai_polish(&self) -> Result<TutorialStudioSnapshot, String>;

    /// 保存修改后的教程主标题与摘要。
    fn tutorial_update_meta(
        &self,
        title: &str,
        summary: Option<&str>,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 在线编辑单条教程步骤的标题与说明文字。
    fn tutorial_update_step_text(
        &self,
        step_id: Uuid,
        title: &str,
        description: &str,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 上移或下移指定步骤（`delta = -1` / `+1`），自动重绘编号圆标。
    fn tutorial_move_step(
        &self,
        step_id: Uuid,
        delta: i32,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 删除指定步骤并重排编号。
    fn tutorial_remove_step(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String>;

    /// 向指定步骤追加一条截图二次标注（马赛克隐私打码 / 红框圈注 / 红色指示箭头，坐标 `0..=10000`）。
    fn tutorial_add_step_annotation(
        &self,
        step_id: Uuid,
        kind: TutorialAnnotationKind,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 撤销指定步骤的上一条标注并重绘截图。
    fn tutorial_undo_step_annotation(
        &self,
        step_id: Uuid,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 清空指定步骤的全部标注并还原截图。
    fn tutorial_clear_step_annotations(
        &self,
        step_id: Uuid,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 设置指定步骤的局部裁剪框（归一化 `0..=10000`）并无损重绘截图。
    fn tutorial_set_step_crop(
        &self,
        step_id: Uuid,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 重置指定步骤的局部裁剪框恢复全图。
    fn tutorial_reset_step_crop(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String>;

    /// 打开历史已保存的图文教程。
    fn tutorial_open(&self, id: Uuid) -> Result<TutorialStudioSnapshot, String>;

    /// 关闭当前活跃教程回到首页。
    fn tutorial_close_active(&self) -> TutorialStudioSnapshot;

    /// 删除指定历史教程。
    fn tutorial_delete(&self, id: Uuid) -> Result<TutorialStudioSnapshot, String>;

    /// 读取指定步骤截图的 PNG 字节流供界面渲染。
    fn tutorial_step_screenshot_png(&self, tutorial_id: Uuid, file_name: &str) -> Option<Vec<u8>>;

    /// 将当前教程导出为 Png / Pdf / Word (.docx) / Markdown。
    fn tutorial_export(
        &self,
        format: TutorialExportFormat,
    ) -> Result<(String, TutorialStudioSnapshot), String>;

    /// 在系统文件管理器中安全定位并选中导出文件或 MP4 文件。
    fn tutorial_reveal_export(&self, path: &str) -> Result<(), String>;

    /// 更新并持久化跟鼠平滑放大 MP4 录屏配置（含麦克风/系统声 AAC 音轨开关）。
    fn tutorial_update_video_config(
        &self,
        config: TutorialVideoRecordConfig,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 更新并持久化外部 AI 润色/多模态 Vision 模型配置。
    fn tutorial_update_ai_config(
        &self,
        config: TutorialAiConfig,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 测试外部 AI 模型接口连通性并返回延迟与模型状态诊断。
    fn tutorial_test_ai_connection(&self, config: TutorialAiConfig) -> Result<String, String>;

    /// 枚举可供跟鼠录屏锁定范围的可见桌面窗口列表。
    fn tutorial_list_record_windows(&self) -> Vec<TutorialRecordWindowTarget>;

    /// 录制期间手动切换跟鼠放大锁定态（与全局 `Alt+Z` 快捷键等价）。
    fn tutorial_toggle_live_camera_zoom(&self) -> Result<TutorialStudioSnapshot, String>;

    /// 保存编辑后的录屏缩放时间轴，并在 `rerender == true` 时从全景原片无损重渲染 MP4。
    fn tutorial_update_video_timeline(
        &self,
        segments: Vec<ZoomTimelineSegment>,
        rerender: bool,
    ) -> Result<TutorialStudioSnapshot, String>;

    /// 切换 AI 控屏助手「边做边录图文 + MP4 教程」开关状态。
    fn ai_agent_set_record_tutorial(&self, enabled: bool) -> AiAgentSessionSnapshot;

    /// 执行「NN 企业级增强引擎 · 一键深度链路体检」（12 档包长黑洞扫描 + ECMP 4 路源端口并行测优 + 置信界 FEC 评分）。
    fn run_deep_link_checkup(&self) -> Result<DeepLinkCheckupReport, String> {
        Err("当前环境暂不支持一键深度链路体检".to_owned())
    }
}
