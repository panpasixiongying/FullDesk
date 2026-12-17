//! 桌面端 `ForkUiBridge` 完整实现与图文/跟鼠 MP4 共享启停协调器。
//!
//! 将图文教程录制、二次隐私打码/标注/裁剪、四格式导出、跟鼠 MP4（含 AAC 音轨）与 AI 边做边录
//! 收口至 `nndesk-desktop/src/fork/`，显著减轻上游 `ui_bridge.rs` 的合并冲突面。
//!
//! @author kongweiguang

use std::{future::Future, sync::Arc, time::Duration};

use nndesk_domain::{
    AiAgentSessionSnapshot, DeepLinkCheckupReport, TutorialAiConfig, TutorialAnnotationKind,
    TutorialExportFormat, TutorialRecordWindowTarget, TutorialRecordingState,
    TutorialStudioSnapshot, TutorialVideoRecordConfig, ZoomTimelineSegment,
};
use nndesk_ui::fork::ForkUiBridge;
use tokio::runtime::Handle;
use uuid::Uuid;

use crate::runtime::DesktopRuntime;

/// 桌面端 `ForkUiBridge` 适配器（轻量持有 `Arc<DesktopRuntime>`）。
pub struct DesktopForkUiBridge {
    runtime: Arc<DesktopRuntime>,
}

impl DesktopForkUiBridge {
    pub fn new(runtime: Arc<DesktopRuntime>) -> Self {
        Self { runtime }
    }
}

/// 组装包含实时跟鼠 MP4 录屏统计的完整图文工作室快照。
pub fn build_tutorial_studio_snapshot(rt: &DesktopRuntime) -> TutorialStudioSnapshot {
    let mut snap = rt.tutorial_recorder.snapshot();
    if let Some(rec) = rt
        .tutorial_video_recorder
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
    {
        let live = rec.live_stats();
        snap.video_recording_active = live.active;
        snap.video_elapsed_ms = live.elapsed_ms;
        snap.video_frames_encoded = live.frames_encoded;
        snap.video_current_zoom_x100 = live.current_zoom_x100;
        snap.video_camera_following = live.camera_following;
        snap.video_camera_manual_locked = live.camera_manual_locked;
        snap.video_camera_remaining_hold_ms = live.remaining_hold_ms;
        if live.last_error.is_some() {
            snap.video_last_warning = live.last_error;
        }
    }
    if snap.video_last_warning.is_none() {
        snap.video_last_warning = rt
            .tutorial_video_warning
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
    }
    snap
}

/// 统一启动「图文步骤录制 + 可选跟鼠平滑放大 MP4（含可选 AAC 音轨）」，供工作室界面与 AI 边做边录共用。
pub fn start_tutorial_recording_with_video(
    rt: &DesktopRuntime,
    title: Option<&str>,
    audit_actor: &str,
) -> Result<TutorialStudioSnapshot, String> {
    // 清理可能残留的旧录屏句柄
    let _ = rt
        .tutorial_video_recorder
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    *rt.tutorial_video_warning
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;

    let _snap = rt.tutorial_recorder.start_recording(title)?;
    let video_cfg = rt.tutorial_recorder.video_config();
    if video_cfg.record_video
        && let Some(dir) = rt.tutorial_recorder.active_tutorial_dir()
    {
        let mp4_path = dir.join("recording.mp4");
        match nndesk_media::AutoZoomScreenRecorder::start(mp4_path, video_cfg) {
            Ok(recorder) => {
                *rt.tutorial_video_recorder
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(recorder);
            }
            Err(err) => {
                *rt.tutorial_video_warning
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(err);
            }
        }
    }
    let _ = rt.session_audit.record(
        "tutorial-studio",
        audit_actor,
        "tutorial_start_recording",
        title.unwrap_or("新建操作教程"),
    );
    Ok(build_tutorial_studio_snapshot(rt))
}

/// 统一停止录制、本地整理步骤并封口跟鼠 MP4（含 AAC 音轨），供工作室界面与 AI 边做边录共用。
pub fn stop_tutorial_and_video_recording(
    rt: &DesktopRuntime,
) -> Result<TutorialStudioSnapshot, String> {
    let active_video = rt
        .tutorial_video_recorder
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    let _ = rt.tutorial_recorder.stop_and_generate()?;
    if let Some(recorder) = active_video {
        match recorder.stop() {
            Ok(artifact) => {
                let _ = rt.tutorial_recorder.attach_video_artifact(artifact);
                *rt.tutorial_video_warning
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
            }
            Err(err) => {
                *rt.tutorial_video_warning
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(err);
            }
        }
    }
    Ok(build_tutorial_studio_snapshot(rt))
}

impl ForkUiBridge for DesktopForkUiBridge {
    fn tutorial_studio_snapshot(&self) -> TutorialStudioSnapshot {
        build_tutorial_studio_snapshot(&self.runtime)
    }

    fn tutorial_start_recording(
        &self,
        title: Option<&str>,
    ) -> Result<TutorialStudioSnapshot, String> {
        start_tutorial_recording_with_video(&self.runtime, title, "local-user")
    }

    fn tutorial_toggle_pause(&self) -> Result<TutorialStudioSnapshot, String> {
        let snap = self.runtime.tutorial_recorder.toggle_pause()?;
        if let Some(rec) = self
            .runtime
            .tutorial_video_recorder
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            rec.set_paused(snap.recording_state == TutorialRecordingState::Paused);
        }
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_stop_and_generate(&self) -> Result<TutorialStudioSnapshot, String> {
        stop_tutorial_and_video_recording(&self.runtime)
    }

    fn tutorial_capture_manual_step(
        &self,
        note: Option<&str>,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.capture_manual_step(
            nndesk_domain::TutorialActionKind::ManualNote,
            note,
            None,
        )?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_ai_polish(&self) -> Result<TutorialStudioSnapshot, String> {
        let rec = Arc::clone(&self.runtime.tutorial_recorder);
        await_off_gui_fork(
            &self.runtime.runtime_handle,
            Duration::from_secs(40),
            async move { rec.ai_polish_active_tutorial().await },
        )?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_update_meta(
        &self,
        title: &str,
        summary: Option<&str>,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime
            .tutorial_recorder
            .update_active_meta(title.to_owned(), summary.map(str::to_owned))?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_update_step_text(
        &self,
        step_id: Uuid,
        title: &str,
        description: &str,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.update_step_text(
            step_id,
            title.to_owned(),
            description.to_owned(),
        )?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_move_step(
        &self,
        step_id: Uuid,
        delta: i32,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.move_step(step_id, delta)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_remove_step(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.remove_step(step_id)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_add_step_annotation(
        &self,
        step_id: Uuid,
        kind: TutorialAnnotationKind,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime
            .tutorial_recorder
            .add_step_annotation(step_id, kind, x0, y0, x1, y1)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_undo_step_annotation(
        &self,
        step_id: Uuid,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime
            .tutorial_recorder
            .undo_step_annotation(step_id)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_clear_step_annotations(
        &self,
        step_id: Uuid,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime
            .tutorial_recorder
            .clear_step_annotations(step_id)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_set_step_crop(
        &self,
        step_id: Uuid,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime
            .tutorial_recorder
            .set_step_crop(step_id, x0, y0, x1, y1)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_reset_step_crop(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.reset_step_crop(step_id)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_open(&self, id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let _ = self
            .runtime
            .tutorial_video_recorder
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        self.runtime.tutorial_recorder.open_tutorial(id)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_close_active(&self) -> TutorialStudioSnapshot {
        let _ = self
            .runtime
            .tutorial_video_recorder
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        self.runtime.tutorial_recorder.close_active_tutorial();
        self.tutorial_studio_snapshot()
    }

    fn tutorial_delete(&self, id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.delete_tutorial(id)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_step_screenshot_png(&self, tutorial_id: Uuid, file_name: &str) -> Option<Vec<u8>> {
        self.runtime
            .tutorial_recorder
            .load_step_screenshot_bytes(tutorial_id, file_name)
    }

    fn tutorial_export(
        &self,
        format: TutorialExportFormat,
    ) -> Result<(String, TutorialStudioSnapshot), String> {
        let (path, _snap) = self
            .runtime
            .tutorial_recorder
            .export_active_tutorial(format)?;
        let path_str = path.to_string_lossy().into_owned();
        let _ = self.runtime.session_audit.record(
            "tutorial-studio",
            "local-user",
            "tutorial_export",
            &format!("format={} path={path_str}", format.label()),
        );
        Ok((path_str, self.tutorial_studio_snapshot()))
    }

    fn tutorial_reveal_export(&self, path: &str) -> Result<(), String> {
        self.runtime.tutorial_recorder.reveal_export_path(path)
    }

    fn tutorial_update_video_config(
        &self,
        config: TutorialVideoRecordConfig,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime
            .tutorial_recorder
            .update_video_config(config)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_update_ai_config(
        &self,
        config: TutorialAiConfig,
    ) -> Result<TutorialStudioSnapshot, String> {
        self.runtime.tutorial_recorder.update_ai_config(config)?;
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_test_ai_connection(&self, config: TutorialAiConfig) -> Result<String, String> {
        let rec = Arc::clone(&self.runtime.tutorial_recorder);
        await_off_gui_fork(
            &self.runtime.runtime_handle,
            Duration::from_secs(20),
            async move { rec.test_ai_connection(config).await },
        )
    }

    fn tutorial_list_record_windows(&self) -> Vec<TutorialRecordWindowTarget> {
        enumerate_visible_record_windows()
    }

    fn tutorial_toggle_live_camera_zoom(&self) -> Result<TutorialStudioSnapshot, String> {
        let guard = self
            .runtime
            .tutorial_video_recorder
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(rec) = guard.as_ref() else {
            return Err("当前未处于跟鼠 MP4 录制状态".to_owned());
        };
        rec.toggle_manual_zoom();
        drop(guard);
        Ok(self.tutorial_studio_snapshot())
    }

    fn tutorial_update_video_timeline(
        &self,
        segments: Vec<ZoomTimelineSegment>,
        rerender: bool,
    ) -> Result<TutorialStudioSnapshot, String> {
        let snap = self
            .runtime
            .tutorial_recorder
            .update_video_zoom_segments(segments.clone())?;
        if !rerender {
            return Ok(self.tutorial_studio_snapshot());
        }
        let video = snap
            .active_tutorial
            .as_ref()
            .and_then(|doc| doc.video_artifact.clone())
            .ok_or_else(|| "当前教程尚未生成 MP4 视频，无法重渲染".to_owned())?;
        let raw_path_str = video
            .raw_source_path
            .clone()
            .ok_or_else(|| "本次录制未保留全景原片缓存，暂不支持无损重渲染".to_owned())?;
        let raw_path = std::path::PathBuf::from(&raw_path_str);
        if !raw_path.exists() {
            return Err(format!("未找到全景原片缓存文件：{raw_path_str}"));
        }
        let out_mp4 = std::path::PathBuf::from(&video.full_path);
        let cfg = self.runtime.tutorial_recorder.video_config();
        let timeline_json_path = video.timeline_json_path.clone();

        let artifact = nndesk_media::rerender_mp4_with_timeline(
            &raw_path,
            &out_mp4,
            &cfg,
            &segments,
            timeline_json_path,
        )?;
        self.runtime
            .tutorial_recorder
            .attach_video_artifact(artifact)?;
        let _ = self.runtime.session_audit.record(
            "tutorial-studio",
            "local-user",
            "tutorial_video_timeline_rerender",
            &format!(
                "segments={} enabled={}",
                segments.len(),
                segments.iter().filter(|s| s.enabled).count()
            ),
        );
        Ok(self.tutorial_studio_snapshot())
    }

    fn ai_agent_set_record_tutorial(&self, enabled: bool) -> AiAgentSessionSnapshot {
        self.runtime
            .ai_agent
            .set_record_tutorial(enabled, &self.runtime)
    }

    fn run_deep_link_checkup(&self) -> Result<DeepLinkCheckupReport, String> {
        let (uu_cfg, stealth_knock_token) = {
            let settings = self
                .runtime
                .cached_settings
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            (
                settings.uu_engine.clone(),
                settings.stealth_knock_token.clone(),
            )
        };
        let server_url = self.runtime.prefs.ui_preferences().server_url;
        await_off_gui_fork(
            &self.runtime.runtime_handle,
            Duration::from_secs(12),
            async move {
                Ok(nndesk_transport::run_deep_link_checkup(
                    &server_url,
                    &uu_cfg,
                    stealth_knock_token.as_deref(),
                )
                .await)
            },
        )
    }
}

fn await_off_gui_fork<T, F>(handle: &Handle, timeout: Duration, fut: F) -> Result<T, String>
where
    T: Send + 'static,
    F: Future<Output = Result<T, String>> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    handle.spawn(async move {
        let _ = tx.send(fut.await);
    });
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(_) => Err("操作超时，请检查网络连接或稍后重试".to_owned()),
    }
}

/// 枚举当前桌面可见的顶层应用窗口及其屏幕矩形，供跟鼠录屏一键锁定单窗边界（绝不越界拍到其他窗口）。
pub fn enumerate_visible_record_windows() -> Vec<TutorialRecordWindowTarget> {
    #[cfg(windows)]
    {
        use nndesk_domain::TutorialRecordRegion;
        use windows_sys::{
            Win32::{
                Foundation::{HWND, LPARAM, RECT},
                UI::WindowsAndMessaging::{
                    EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
                    GetWindowTextW, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
                },
            },
            core::BOOL,
        };

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let list = unsafe { &mut *(lparam as *mut Vec<TutorialRecordWindowTarget>) };
            if list.len() >= 8 {
                return 0;
            }
            if unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } {
                return 1;
            }
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex_style & WS_EX_TOOLWINDOW) != 0 {
                return 1;
            }
            let title_len = unsafe { GetWindowTextLengthW(hwnd) };
            if title_len <= 0 {
                return 1;
            }
            let mut title_buf = vec![0u16; (title_len as usize) + 1];
            let copied =
                unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
            if copied <= 0 {
                return 1;
            }
            let title = String::from_utf16_lossy(&title_buf[..copied as usize])
                .trim()
                .to_owned();
            if title.is_empty() || title.eq_ignore_ascii_case("Program Manager") {
                return 1;
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
                return 1;
            }
            let w = rect.right.saturating_sub(rect.left);
            let h = rect.bottom.saturating_sub(rect.top);
            if w < 240 || h < 160 || rect.right <= 0 || rect.bottom <= 0 {
                return 1;
            }
            list.push(TutorialRecordWindowTarget {
                id: format!("hwnd:{:x}", hwnd as usize),
                title,
                region: TutorialRecordRegion {
                    x: rect.left.max(0),
                    y: rect.top.max(0),
                    width: w as u32,
                    height: h as u32,
                },
            });
            1
        }

        let mut results: Vec<TutorialRecordWindowTarget> = Vec::new();
        // SAFETY: `results` 栈上存活于整个同步 `EnumWindows` 回调生命周期内。
        unsafe {
            let _ = EnumWindows(Some(enum_proc), (&mut results as *mut Vec<_>) as LPARAM);
        }
        results
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}
