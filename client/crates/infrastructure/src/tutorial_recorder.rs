//! 图文操作教程实时录制引擎、点击高亮光圈标注器与持久化服务（`TutorialRecorderService`）。
//!
//! 复刻并超越 ToDesk「录制操作 → AI 生成教程 → 编辑并导出」完整闭环：
//! 1. **实时点击捕捉**：Windows 下后台轻量线程边沿检测左右键点击、坐标与双击，结合 `inspect_foreground_ui_tree`
//!    命中点击处 UI 控件语义名与角色，实时截取主屏并绘制半透明青蓝点击光圈 + 步骤编号圆标；
//! 2. **零依赖本地智能润色 + 可选 OpenAI 兼容 LLM 润色**（支持 `NNDESK_AI_API_URL` / `NNDESK_AI_API_KEY`）；
//! 3. **持久化管理**：落盘至 `<data_root>/tutorials/<id>/tutorial.json` 与 `step_XXX.png`，支持历史加载、编辑与删除；
//! 4. **四格式原生导出**：一键导出 PNG 长图 / PDF / Word (`.docx`) / Markdown。
//!
//! @author kongweiguang

mod watcher;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use nndesk_domain::{
    MAX_TUTORIAL_STEPS, TutorialActionKind, TutorialAiConfig, TutorialAnnotationKind,
    TutorialDocument, TutorialExportFormat, TutorialRecordingState, TutorialStep,
    TutorialStepAnnotation, TutorialStepCrop, TutorialStudioSnapshot, TutorialSummary,
    TutorialVideoArtifact, TutorialVideoRecordConfig, apply_ai_polish_json,
    should_upgrade_prev_click_to_double, smart_polish_tutorial_locally, synthesize_step_copy,
};
use uuid::Uuid;
use watcher::{CaptureProgress, CaptureWorker};
pub use watcher::{PendingSessionStep, TutorialCaptureSource};

use crate::{
    tutorial_ai_client::{
        TutorialStudioPersistedConfig, load_studio_config, resolve_effective_ai_config,
        save_studio_config, test_openai_ai_connection,
    },
    tutorial_export::export_tutorial,
    ui_accessibility::{capture_tutorial_snapshot, inspect_foreground_ui_tree},
};
#[cfg(feature = "desktop")]
use crate::tutorial_ai_client::request_openai_polish_with_config;

/// 在原始 PNG 截图的点击坐标处绘制青蓝高亮光圈、外环与编号徽章（复刻 ToDesk 图文教程点击标注视觉）。
#[cfg(feature = "desktop")]
pub fn annotate_screenshot_click_png(
    png_bytes: &[u8],
    click_x: Option<i32>,
    click_y: Option<i32>,
    screen_width: u32,
    screen_height: u32,
    step_no: u32,
) -> Result<Vec<u8>, String> {
    annotate_screenshot_with_overlays_png(
        png_bytes,
        click_x,
        click_y,
        screen_width,
        screen_height,
        step_no,
        &[],
        None,
    )
}

/// 完整二次渲染管线：原始底图 → 点击光圈 → 隐私马赛克打码 / 红框圈注 / 红色指示箭头 → 可选局部裁剪 → 左上角步骤编号圆标。
#[cfg(feature = "desktop")]
#[allow(clippy::too_many_arguments)]
pub fn annotate_screenshot_with_overlays_png(
    png_bytes: &[u8],
    click_x: Option<i32>,
    click_y: Option<i32>,
    screen_width: u32,
    screen_height: u32,
    step_no: u32,
    annotations: &[TutorialStepAnnotation],
    crop: Option<TutorialStepCrop>,
) -> Result<Vec<u8>, String> {
    use image::Rgba;

    let mut img = image::load_from_memory(png_bytes)
        .map_err(|err| format!("解码步骤截图 PNG 失败：{err}"))?
        .to_rgba8();
    let (iw, ih) = (img.width(), img.height());

    if let (Some(cx_raw), Some(cy_raw)) = (click_x, click_y)
        && screen_width > 0
        && screen_height > 0
    {
        let px = ((i64::from(cx_raw.max(0)) * i64::from(iw)) / i64::from(screen_width))
            .clamp(0, i64::from(iw.saturating_sub(1))) as i32;
        let py = ((i64::from(cy_raw.max(0)) * i64::from(ih)) / i64::from(screen_height))
            .clamp(0, i64::from(ih.saturating_sub(1))) as i32;

        // 半透明青色光晕 + 锐利蓝色外环 + 白色中心点
        crate::tutorial_export::draw_filled_circle(&mut img, px, py, 26, Rgba([0, 210, 255, 72]));
        draw_circle_ring(&mut img, px, py, 24, 3, Rgba([10, 132, 255, 235]));
        draw_circle_ring(&mut img, px, py, 27, 2, Rgba([255, 255, 255, 220]));
        crate::tutorial_export::draw_filled_circle(&mut img, px, py, 5, Rgba([10, 132, 255, 255]));
    }

    // 应用用户二次标注（隐私马赛克打码 / 红框圈注 / 红色指示箭头）
    for ann in annotations {
        apply_step_annotation(&mut img, *ann);
    }

    // 应用局部裁剪（在裁切后左上角重绘步骤编号徽章，保证裁完依然有清晰步标）
    if let Some(c) = crop {
        let rx0 = ((u64::from(c.x0.min(10_000)) * u64::from(iw)) / 10_000) as u32;
        let ry0 = ((u64::from(c.y0.min(10_000)) * u64::from(ih)) / 10_000) as u32;
        let rx1 = ((u64::from(c.x1.min(10_000)) * u64::from(iw)) / 10_000) as u32;
        let ry1 = ((u64::from(c.y1.min(10_000)) * u64::from(ih)) / 10_000) as u32;
        let cw = rx1.saturating_sub(rx0).max(32).min(iw.saturating_sub(rx0));
        let ch = ry1.saturating_sub(ry0).max(32).min(ih.saturating_sub(ry0));
        if cw >= 32 && ch >= 32 {
            img = image::imageops::crop_imm(&img, rx0, ry0, cw, ch).to_image();
        }
    }

    let (fw, fh) = (img.width(), img.height());
    // 左上角绘制醒目蓝色编号圆标（1 / 2 / 3...）
    crate::tutorial_export::draw_filled_circle(&mut img, 24, 24, 16, Rgba([10, 132, 255, 245]));
    draw_circle_ring(&mut img, 24, 24, 16, 2, Rgba([255, 255, 255, 235]));
    let num_str = step_no.to_string();
    let text_x = if num_str.len() == 1 { 19 } else { 13 };
    crate::tutorial_export::draw_ascii_banner(
        &mut img,
        text_x,
        17,
        &num_str,
        2,
        Rgba([255, 255, 255, 255]),
    );

    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(enc, img.as_raw(), fw, fh, image::ExtendedColorType::Rgba8)
        .map_err(|err| format!("重新编码标注 PNG 失败：{err}"))?;
    Ok(out)
}

#[cfg(feature = "desktop")]
fn apply_step_annotation(img: &mut image::RgbaImage, ann: TutorialStepAnnotation) {
    use image::Rgba;

    let (iw, ih) = (img.width(), img.height());
    if iw < 4 || ih < 4 {
        return;
    }
    let to_px = |nx: u16, ny: u16| -> (i32, i32) {
        let px = ((u64::from(nx.min(10_000)) * u64::from(iw - 1)) / 10_000) as i32;
        let py = ((u64::from(ny.min(10_000)) * u64::from(ih - 1)) / 10_000) as i32;
        (px, py)
    };

    match ann.kind {
        TutorialAnnotationKind::Mosaic => {
            let (nx0, ny0, nx1, ny1) = ann.ordered_rect();
            let (x0, y0) = to_px(nx0, ny0);
            let (x1, y1) = to_px(nx1, ny1);
            let block = (iw / 72).clamp(10, 18);
            let mut by = y0 as u32;
            while by <= y1 as u32 {
                let by_end = (by + block).min(y1 as u32 + 1).min(ih);
                let mut bx = x0 as u32;
                while bx <= x1 as u32 {
                    let bx_end = (bx + block).min(x1 as u32 + 1).min(iw);
                    let mut sr = 0u64;
                    let mut sg = 0u64;
                    let mut sb = 0u64;
                    let mut cnt = 0u64;
                    for py in by..by_end {
                        for px in bx..bx_end {
                            let p = img.get_pixel(px, py);
                            sr += u64::from(p[0]);
                            sg += u64::from(p[1]);
                            sb += u64::from(p[2]);
                            cnt += 1;
                        }
                    }
                    if let (Some(r), Some(g), Some(b)) =
                        (sr.checked_div(cnt), sg.checked_div(cnt), sb.checked_div(cnt))
                    {
                        let avg = Rgba([r as u8, g as u8, b as u8, 255]);
                        for py in by..by_end {
                            for px in bx..bx_end {
                                img.put_pixel(px, py, avg);
                            }
                        }
                    }
                    bx = bx_end;
                }
                by = by_end;
            }
        }
        TutorialAnnotationKind::RectBox => {
            let (nx0, ny0, nx1, ny1) = ann.ordered_rect();
            let (x0, y0) = to_px(nx0, ny0);
            let (x1, y1) = to_px(nx1, ny1);
            let red = Rgba([239, 68, 68, 245]);
            let tint = Rgba([239, 68, 68, 26]);
            for py in (y0 as u32)..=(y1 as u32).min(ih - 1) {
                for px in (x0 as u32)..=(x1 as u32).min(iw - 1) {
                    let on_border = px <= x0 as u32 + 3
                        || px + 3 >= x1 as u32
                        || py <= y0 as u32 + 3
                        || py + 3 >= y1 as u32;
                    crate::tutorial_export::blend_pixel(img, px, py, if on_border { red } else { tint });
                }
            }
        }
        TutorialAnnotationKind::Arrow => {
            let (x0, y0) = to_px(ann.x0, ann.y0);
            let (x1, y1) = to_px(ann.x1, ann.y1);
            let red = Rgba([239, 68, 68, 248]);
            draw_thick_line(img, x0, y0, x1, y1, 3, red);
            let dx = f64::from(x1 - x0);
            let dy = f64::from(y1 - y0);
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let ux = dx / len;
            let uy = dy / len;
            let head_len = 18.0_f64.min(len * 0.45).max(10.0);
            let head_half_w = head_len * 0.52;
            let base_x = f64::from(x1) - ux * head_len;
            let base_y = f64::from(y1) - uy * head_len;
            let lx = (base_x - uy * head_half_w).round() as i32;
            let ly = (base_y + ux * head_half_w).round() as i32;
            let rx = (base_x + uy * head_half_w).round() as i32;
            let ry = (base_y - ux * head_half_w).round() as i32;
            draw_filled_triangle(img, (x1, y1), (lx, ly), (rx, ry), red);
        }
    }
}

#[cfg(feature = "desktop")]
fn draw_thick_line(
    img: &mut image::RgbaImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    radius: i32,
    color: image::Rgba<u8>,
) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let t = f64::from(i) / f64::from(steps);
        let px = (f64::from(x0) + f64::from(x1 - x0) * t).round() as i32;
        let py = (f64::from(y0) + f64::from(y1 - y0) * t).round() as i32;
        crate::tutorial_export::draw_filled_circle(img, px, py, radius, color);
    }
}

#[cfg(feature = "desktop")]
fn draw_filled_triangle(
    img: &mut image::RgbaImage,
    p0: (i32, i32),
    p1: (i32, i32),
    p2: (i32, i32),
    color: image::Rgba<u8>,
) {
    let min_x = p0.0.min(p1.0).min(p2.0).max(0);
    let max_x = p0.0.max(p1.0).max(p2.0).min(img.width() as i32 - 1);
    let min_y = p0.1.min(p1.1).min(p2.1).max(0);
    let max_y = p0.1.max(p1.1).max(p2.1).min(img.height() as i32 - 1);
    let edge = |a: (i32, i32), b: (i32, i32), c: (i32, i32)| -> i64 {
        i64::from(c.0 - a.0) * i64::from(b.1 - a.1) - i64::from(c.1 - a.1) * i64::from(b.0 - a.0)
    };
    let area = edge(p0, p1, p2);
    if area == 0 {
        return;
    }
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let w0 = edge(p1, p2, (px, py));
            let w1 = edge(p2, p0, (px, py));
            let w2 = edge(p0, p1, (px, py));
            let inside = if area > 0 {
                w0 >= 0 && w1 >= 0 && w2 >= 0
            } else {
                w0 <= 0 && w1 <= 0 && w2 <= 0
            };
            if inside {
                crate::tutorial_export::blend_pixel(img, px as u32, py as u32, color);
            }
        }
    }
}

#[cfg(not(feature = "desktop"))]
pub fn annotate_screenshot_click_png(
    png_bytes: &[u8],
    _click_x: Option<i32>,
    _click_y: Option<i32>,
    _screen_width: u32,
    _screen_height: u32,
    _step_no: u32,
) -> Result<Vec<u8>, String> {
    Ok(png_bytes.to_vec())
}

#[cfg(not(feature = "desktop"))]
#[allow(clippy::too_many_arguments)]
pub fn annotate_screenshot_with_overlays_png(
    png_bytes: &[u8],
    _click_x: Option<i32>,
    _click_y: Option<i32>,
    _screen_width: u32,
    _screen_height: u32,
    _step_no: u32,
    _annotations: &[TutorialStepAnnotation],
    _crop: Option<TutorialStepCrop>,
) -> Result<Vec<u8>, String> {
    Ok(png_bytes.to_vec())
}

#[cfg(feature = "desktop")]
fn draw_circle_ring(
    img: &mut image::RgbaImage,
    cx: i32,
    cy: i32,
    radius: i32,
    thickness: i32,
    color: image::Rgba<u8>,
) {
    let outer_r2 = (radius + thickness).saturating_mul(radius + thickness);
    let inner_r = (radius - thickness).max(0);
    let inner_r2 = inner_r * inner_r;
    let w = img.width() as i32;
    let h = img.height() as i32;
    for dy in -(radius + thickness)..=(radius + thickness) {
        let py = cy + dy;
        if py < 0 || py >= h {
            continue;
        }
        for dx in -(radius + thickness)..=(radius + thickness) {
            let px = cx + dx;
            if px < 0 || px >= w {
                continue;
            }
            let d2 = dx * dx + dy * dy;
            if d2 <= outer_r2 && d2 >= inner_r2 {
                crate::tutorial_export::blend_pixel(img, px as u32, py as u32, color);
            }
        }
    }
}

struct RecorderInner {
    state: TutorialRecordingState,
    active: Option<TutorialDocument>,
    last_export_path: Option<String>,
    studio_config: TutorialStudioPersistedConfig,
    progress: Arc<CaptureProgress>,
}

/// 线程安全的图文教程录制、编辑、持久化与导出服务。
pub struct TutorialRecorderService {
    root_dir: PathBuf,
    inner: Arc<Mutex<RecorderInner>>,
    worker: Mutex<Option<CaptureWorker>>,
}

impl TutorialRecorderService {
    /// 初始化位于 `root_dir`（一般为 `<data_root>/tutorials`）的图文教程录制服务。
    pub fn new(root_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&root_dir);
        let studio_config = load_studio_config(&root_dir);
        Self {
            root_dir,
            worker: Mutex::new(None),
            inner: Arc::new(Mutex::new(RecorderInner {
                state: TutorialRecordingState::Idle,
                active: None,
                last_export_path: None,
                studio_config,
                progress: Arc::default(),
            })),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// 返回当前活跃教程的落盘目录（供同步跟鼠 MP4 录屏管线写入 `recording.mp4`）。
    pub fn active_tutorial_dir(&self) -> Option<PathBuf> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.active.as_ref().map(|d| self.tutorial_dir(d.id))
    }

    /// 每次启动分配独立计数器，HUD 只读取已写入的步骤数，不轮询历史教程目录。
    pub fn live_step_count(&self) -> Arc<AtomicUsize> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(&guard.progress.steps)
    }

    /// 读取当前持久化的跟鼠 MP4 录屏配置。
    pub fn video_config(&self) -> TutorialVideoRecordConfig {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .studio_config
            .video_config
            .clone()
    }

    /// 更新并原子持久化跟鼠 MP4 录屏配置。
    pub fn update_video_config(
        &self,
        video_config: TutorialVideoRecordConfig,
    ) -> Result<TutorialStudioSnapshot, String> {
        let snapshot_cfg = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.studio_config.video_config = video_config;
            guard.studio_config.clone()
        };
        save_studio_config(&self.root_dir, &snapshot_cfg)?;
        Ok(self.snapshot())
    }

    /// 更新并原子持久化外部 AI 模型与多模态 Vision 配置。
    pub fn update_ai_config(
        &self,
        ai_config: TutorialAiConfig,
    ) -> Result<TutorialStudioSnapshot, String> {
        let snapshot_cfg = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.studio_config.ai_config = ai_config;
            guard.studio_config.clone()
        };
        save_studio_config(&self.root_dir, &snapshot_cfg)?;
        Ok(self.snapshot())
    }

    /// 发起外部 AI 模型连通性测试，返回耗时与模型诊断文本。
    pub async fn test_ai_connection(&self, ai_config: TutorialAiConfig) -> Result<String, String> {
        let effective = resolve_effective_ai_config(&ai_config);
        test_openai_ai_connection(&effective).await
    }

    /// 将同步录制的跟鼠放大 MP4 视频产物绑定到当前活跃教程并持久化落盘。
    pub fn attach_video_artifact(
        &self,
        artifact: TutorialVideoArtifact,
    ) -> Result<TutorialStudioSnapshot, String> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(doc) = guard.active.as_mut() {
                doc.video_artifact = Some(artifact);
                doc.updated_at_ms = current_unix_ms();
                let dir = self.tutorial_dir(doc.id);
                save_tutorial_doc(&dir, doc)?;
            }
        }
        Ok(self.snapshot())
    }

    /// 更新当前活跃教程视频产物的镜头放大时间轴片段列表并持久化落盘（同步刷新 `camera_events.json`）。
    pub fn update_video_zoom_segments(
        &self,
        segments: Vec<nndesk_domain::ZoomTimelineSegment>,
    ) -> Result<TutorialStudioSnapshot, String> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let doc = guard
                .active
                .as_mut()
                .ok_or_else(|| "当前没有已打开的图文教程".to_owned())?;
            let video = doc
                .video_artifact
                .as_mut()
                .ok_or_else(|| "当前教程暂无关联的 MP4 视频产物".to_owned())?;
            video.zoom_segments = segments.clone();
            if let Some(timeline_path) = &video.timeline_json_path
                && let Ok(text) = serde_json::to_string_pretty(&segments)
            {
                let _ = fs::write(timeline_path, text);
            }
            doc.updated_at_ms = current_unix_ms();
            let dir = self.tutorial_dir(doc.id);
            save_tutorial_doc(&dir, doc)?;
        }
        Ok(self.snapshot())
    }

    /// 返回当前录制态、活跃教程与全部历史已保存教程摘要。
    pub fn snapshot(&self) -> TutorialStudioSnapshot {
        let (recording_state, active_tutorial, last_export_path, studio_config, mut capture_warning) = {
            let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (
                guard.state,
                guard.active.clone(),
                guard.last_export_path.clone(),
                guard.studio_config.clone(),
                guard.progress.warning(),
            )
        };
        if recording_state == TutorialRecordingState::Idle
            && active_tutorial.as_ref().is_some_and(|doc| doc.steps.is_empty())
        {
            let reason = capture_warning.unwrap_or_else(|| {
                "请重新录制，在目标应用或远程画布中点击，或使用「补截步骤」。".to_owned()
            });
            capture_warning = Some(format!("未采集到图文步骤。{reason}"));
        }
        let effective_ai = resolve_effective_ai_config(&studio_config.ai_config);
        let saved_tutorials = self.list_saved_summaries();
        TutorialStudioSnapshot {
            recording_state,
            capture_warning,
            active_tutorial,
            saved_tutorials,
            last_export_path,
            external_ai_configured: effective_ai.is_configured(),
            ai_config: studio_config.ai_config,
            video_config: studio_config.video_config,
            video_recording_active: false,
            video_elapsed_ms: 0,
            video_frames_encoded: 0,
            video_last_warning: None,
            video_current_zoom_x100: 100,
            video_camera_following: false,
            video_camera_manual_locked: false,
            video_camera_remaining_hold_ms: 0,
        }
    }

    /// 开启一次新的操作录制，创建教程目录并拉起后台点击监听线程。
    pub fn start_recording(&self, title: Option<&str>) -> Result<TutorialStudioSnapshot, String> {
        self.start_recording_for(title, TutorialCaptureSource::Desktop)
    }

    /// 由启动入口明确选择自动采集范围。会话只接收其画布事件，AI 由执行器提供步骤。
    pub fn start_recording_for(
        &self,
        title: Option<&str>,
        source: TutorialCaptureSource,
    ) -> Result<TutorialStudioSnapshot, String> {
        let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        let region = {
            let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.state != TutorialRecordingState::Idle {
                return Err("已有教程正在录制，请先完成当前录制".to_owned());
            }
            let cfg = &guard.studio_config.video_config;
            if cfg.record_video { cfg.capture_region } else { None }
        };
        let now_ms = current_unix_ms();
        let doc_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("新建操作教程 {}", format_compact_clock(now_ms)));
        let doc = TutorialDocument::new(doc_title, now_ms);
        let dir = self.tutorial_dir(doc.id);
        let progress = Arc::new(CaptureProgress::default());
        let next = CaptureWorker::spawn(self, source, region, Arc::clone(&progress))?;
        fs::create_dir_all(&dir).map_err(|err| format!("创建教程目录失败：{err}"))?;
        save_tutorial_doc(&dir, &doc)?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.state = if source == TutorialCaptureSource::Agent {
                TutorialRecordingState::Paused
            } else {
                TutorialRecordingState::Recording
            };
            guard.active = Some(doc);
            guard.last_export_path = None;
            guard.progress = progress;
        }
        *worker = next;
        if let Some(worker) = worker.as_ref() {
            worker.set_paused(false);
        }
        Ok(self.snapshot())
    }

    /// 暂停或继续当前录制。
    pub fn toggle_pause(&self) -> Result<TutorialStudioSnapshot, String> {
        let worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match guard.state {
            TutorialRecordingState::Recording => guard.state = TutorialRecordingState::Paused,
            TutorialRecordingState::Paused => guard.state = TutorialRecordingState::Recording,
            TutorialRecordingState::Idle => {
                return Err("当前未处于录制状态".to_owned());
            }
        }
        if let Some(worker) = worker.as_ref() {
            worker.set_paused(guard.state == TutorialRecordingState::Paused);
        }
        drop(guard);
        Ok(self.snapshot())
    }

    /// 停止录制并自动执行智能步骤合并与图文教程生成。
    pub fn stop_and_generate(&self) -> Result<TutorialStudioSnapshot, String> {
        let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        drop(worker.take());
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.state = TutorialRecordingState::Idle;
        if let Some(doc) = guard.active.as_mut() {
            let before = doc.steps.len();
            if before > 0 {
                smart_polish_tutorial_locally(doc);
            }
            let dir = self.tutorial_dir(doc.id);
            if doc.steps.len() != before {
                reannotate_steps_after_reorder(&dir, doc);
            }
            doc.updated_at_ms = current_unix_ms();
            save_tutorial_doc(&dir, doc)?;
            let count = doc.steps.len();
            guard.progress.steps.store(count, Ordering::Relaxed);
        }
        drop(guard);
        Ok(self.snapshot())
    }

    /// 手动抓拍当前屏幕并追加为一步（适用于录制中随时插入关键说明，或远控画布主动喂入步骤）。
    pub fn capture_manual_step(
        &self,
        action_kind: TutorialActionKind,
        note: Option<&str>,
        click_xy: Option<(i32, i32)>,
    ) -> Result<TutorialStudioSnapshot, String> {
        let (window_title, _, _, nodes) = inspect_foreground_ui_tree(48);
        let (elem_name, elem_role) = click_xy
            .and_then(|(x, y)| hit_test_ui_node(&nodes, x, y))
            .unwrap_or_else(|| (String::new(), String::new()));
        let region = self.worker.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|worker| worker.region);
        let (screen_w, screen_h, screenshot_png) = capture_tutorial_snapshot(region)?;
        let click_xy = click_xy.map(|(x, y)| region.map_or((x, y), |r| (x - r.x, y - r.y)));

        self.append_captured_step(
            action_kind,
            window_title,
            elem_name,
            elem_role,
            note,
            click_xy,
            (screen_w, screen_h),
            Some(&screenshot_png),
        )?;
        Ok(self.snapshot())
    }

    /// 底层统一追加一步：自动标注点击光圈与编号并落盘 PNG + 更新 `tutorial.json`。
    #[allow(clippy::too_many_arguments)]
    pub fn append_captured_step(
        &self,
        action_kind: TutorialActionKind,
        window_title: String,
        ui_element_name: String,
        ui_element_role: String,
        detail: Option<&str>,
        click_xy: Option<(i32, i32)>,
        screen_dims: (u32, u32),
        raw_screenshot_png: Option<&[u8]>,
    ) -> Result<TutorialStep, String> {
        let result = append_captured_step_shared(
            &self.root_dir,
            &self.inner,
            action_kind,
            window_title,
            ui_element_name,
            ui_element_role,
            detail,
            click_xy,
            screen_dims,
            raw_screenshot_png,
            current_unix_ms(),
        );
        if let Err(err) = &result {
            self.inner.lock().unwrap_or_else(|p| p.into_inner()).progress.warn(err.clone());
        }
        result
    }

    /// 触发 AI 智能润色（优先使用用户在界面保存的 AI 配置与多模态 Vision 看图，其次兼容环境变量 `NNDESK_AI_*`，未配置时执行本地离线智能整理）。
    pub async fn ai_polish_active_tutorial(&self) -> Result<TutorialStudioSnapshot, String> {
        let (mut doc, stored_ai) = {
            let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let active = guard
                .active
                .clone()
                .ok_or_else(|| "请先录制或打开一份教程后再执行 AI 生成/润色".to_owned())?;
            if active.steps.is_empty() {
                return Err("暂无可整理的操作，请先录制或补截步骤".to_owned());
            }
            (active, guard.studio_config.ai_config.clone())
        };
        smart_polish_tutorial_locally(&mut doc);
        let dir = self.tutorial_dir(doc.id);
        let effective_ai = resolve_effective_ai_config(&stored_ai);

        #[cfg(feature = "desktop")]
        if effective_ai.is_configured() {
            let reply = request_openai_polish_with_config(&effective_ai, &doc, &dir).await?;
            apply_ai_polish_json(&mut doc, &reply)?;
        }

        doc.updated_at_ms = current_unix_ms();
        reannotate_steps_after_reorder(&dir, &mut doc);
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.active.as_ref().map(|d| d.id) != Some(doc.id) {
                return Err("当前教程已切换，请重新整理".to_owned());
            }
            save_tutorial_doc(&dir, &doc)?;
            guard.progress.steps.store(doc.steps.len(), Ordering::Relaxed);
            guard.active = Some(doc);
        }
        Ok(self.snapshot())
    }

    /// 更新活跃教程主标题与摘要并立即保存。
    pub fn update_active_meta(
        &self,
        title: String,
        summary: Option<String>,
    ) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            doc.title = trimmed.to_owned();
        }
        if let Some(s) = summary {
            doc.summary = s.trim().to_owned();
        }
        doc.updated_at_ms = current_unix_ms();
        let dir = self.tutorial_dir(doc.id);
        save_tutorial_doc(&dir, doc)?;
        drop(guard);
        Ok(self.snapshot())
    }

    /// 编辑单步标题与说明、或移动/删除指定步骤。
    pub fn update_step_text(
        &self,
        step_id: Uuid,
        title: String,
        description: String,
    ) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let step = doc
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| "未找到对应的教程步骤".to_owned())?;
        if !title.trim().is_empty() {
            step.title = title.trim().to_owned();
        }
        step.description = description.trim().to_owned();
        doc.updated_at_ms = current_unix_ms();
        let dir = self.tutorial_dir(doc.id);
        save_tutorial_doc(&dir, doc)?;
        drop(guard);
        Ok(self.snapshot())
    }

    pub fn move_step(&self, step_id: Uuid, delta: i32) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        if doc.move_step(step_id, delta) {
            let dir = self.tutorial_dir(doc.id);
            reannotate_steps_after_reorder(&dir, doc);
            doc.updated_at_ms = current_unix_ms();
            save_tutorial_doc(&dir, doc)?;
        }
        drop(guard);
        Ok(self.snapshot())
    }

    pub fn remove_step(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        if doc.remove_step(step_id) {
            let dir = self.tutorial_dir(doc.id);
            reannotate_steps_after_reorder(&dir, doc);
            doc.updated_at_ms = current_unix_ms();
            save_tutorial_doc(&dir, doc)?;
            let count = doc.steps.len();
            guard.progress.steps.store(count, Ordering::Relaxed);
        }
        drop(guard);
        Ok(self.snapshot())
    }

    /// 向指定步骤追加一条二次标注（马赛克隐私打码 / 红框圈注 / 红色指示箭头）并立即无损重绘截图。
    pub fn add_step_annotation(
        &self,
        step_id: Uuid,
        kind: TutorialAnnotationKind,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Result<TutorialStudioSnapshot, String> {
        let Some(ann) = TutorialStepAnnotation::new_clamped(kind, x0, y0, x1, y1) else {
            return Err("拖拽选区过小，请在截图上拉出更大区域".to_owned());
        };
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let dir = self.tutorial_dir(doc.id);
        let step = doc
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| "未找到对应的教程步骤".to_owned())?;
        step.annotations.push(ann);
        reannotate_single_step(&dir, step)?;
        doc.updated_at_ms = current_unix_ms();
        save_tutorial_doc(&dir, doc)?;
        drop(guard);
        Ok(self.snapshot())
    }

    /// 撤销指定步骤的最后一条标注并立即重绘截图。
    pub fn undo_step_annotation(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let dir = self.tutorial_dir(doc.id);
        let step = doc
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| "未找到对应的教程步骤".to_owned())?;
        if step.annotations.pop().is_some() {
            reannotate_single_step(&dir, step)?;
            doc.updated_at_ms = current_unix_ms();
            save_tutorial_doc(&dir, doc)?;
        }
        drop(guard);
        Ok(self.snapshot())
    }

    /// 清空指定步骤的全部二次标注并立即还原底图。
    pub fn clear_step_annotations(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let dir = self.tutorial_dir(doc.id);
        let step = doc
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| "未找到对应的教程步骤".to_owned())?;
        if !step.annotations.is_empty() {
            step.annotations.clear();
            reannotate_single_step(&dir, step)?;
            doc.updated_at_ms = current_unix_ms();
            save_tutorial_doc(&dir, doc)?;
        }
        drop(guard);
        Ok(self.snapshot())
    }

    /// 为指定步骤设置局部裁剪框（归一化 `0..=10000`）并立即无损重绘截图。
    pub fn set_step_crop(
        &self,
        step_id: Uuid,
        x0: u16,
        y0: u16,
        x1: u16,
        y1: u16,
    ) -> Result<TutorialStudioSnapshot, String> {
        let Some(crop) = TutorialStepCrop::new_clamped(x0, y0, x1, y1) else {
            return Err("裁剪框过小（至少需占原图 5% 宽高），请重新框选".to_owned());
        };
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let dir = self.tutorial_dir(doc.id);
        let step = doc
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| "未找到对应的教程步骤".to_owned())?;
        step.crop = Some(crop);
        reannotate_single_step(&dir, step)?;
        doc.updated_at_ms = current_unix_ms();
        save_tutorial_doc(&dir, doc)?;
        drop(guard);
        Ok(self.snapshot())
    }

    /// 重置指定步骤的局部裁剪框并恢复全图视野。
    pub fn reset_step_crop(&self, step_id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let doc = guard
            .active
            .as_mut()
            .ok_or_else(|| "当前未打开任何教程".to_owned())?;
        let dir = self.tutorial_dir(doc.id);
        let step = doc
            .steps
            .iter_mut()
            .find(|s| s.id == step_id)
            .ok_or_else(|| "未找到对应的教程步骤".to_owned())?;
        if step.crop.take().is_some() {
            reannotate_single_step(&dir, step)?;
            doc.updated_at_ms = current_unix_ms();
            save_tutorial_doc(&dir, doc)?;
        }
        drop(guard);
        Ok(self.snapshot())
    }

    /// 打开历史已保存教程供编辑或导出。
    pub fn open_tutorial(&self, id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        drop(worker.take());
        let dir = self.tutorial_dir(id);
        let doc = load_tutorial_doc(&dir)?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.state = TutorialRecordingState::Idle;
            guard.progress = Arc::default();
            guard.progress.steps.store(doc.steps.len(), Ordering::Relaxed);
            guard.active = Some(doc);
            guard.last_export_path = None;
        }
        Ok(self.snapshot())
    }

    /// 关闭当前编辑中的教程回到 3 步引导首页。
    pub fn close_active_tutorial(&self) -> TutorialStudioSnapshot {
        let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        drop(worker.take());
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.state = TutorialRecordingState::Idle;
            guard.active = None;
            guard.progress = Arc::default();
        }
        self.snapshot()
    }

    /// 删除指定历史教程目录。
    pub fn delete_tutorial(&self, id: Uuid) -> Result<TutorialStudioSnapshot, String> {
        let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        let active = self.inner.lock().unwrap_or_else(|p| p.into_inner())
            .active.as_ref().is_some_and(|doc| doc.id == id);
        if active {
            drop(worker.take());
        }
        let dir = self.tutorial_dir(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|err| format!("删除教程目录失败：{err}"))?;
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.active.as_ref().is_some_and(|d| d.id == id) {
                guard.active = None;
                guard.state = TutorialRecordingState::Idle;
                guard.progress = Arc::default();
            }
        }
        Ok(self.snapshot())
    }

    /// 读取指定教程内单步 PNG 截图字节（供 GPUI 界面直接渲染预览）。
    pub fn load_step_screenshot_bytes(
        &self,
        tutorial_id: Uuid,
        file_name: &str,
    ) -> Option<Vec<u8>> {
        if file_name.contains('/') || file_name.contains('\\') || file_name.contains("..") {
            return None;
        }
        fs::read(self.tutorial_dir(tutorial_id).join(file_name)).ok()
    }

    /// 将当前活跃教程导出为指定格式（Png / Pdf / Word / Markdown），返回输出文件路径。
    pub fn export_active_tutorial(
        &self,
        format: TutorialExportFormat,
    ) -> Result<(PathBuf, TutorialStudioSnapshot), String> {
        let doc = {
            let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .active
                .clone()
                .ok_or_else(|| "当前没有可导出的教程，请先录制或打开一份教程".to_owned())?
        };
        let dir = self.tutorial_dir(doc.id);
        let export_dir = dir.join("exports");
        let out_path = export_tutorial(&doc, &dir, &export_dir, format)?;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.last_export_path = Some(out_path.to_string_lossy().into_owned());
        }
        Ok((out_path, self.snapshot()))
    }

    /// 在系统文件管理器中安全定位最近导出的教程文件（强制校验路径位于本教程根目录下，防任意命令执行）。
    pub fn reveal_export_path(&self, target_path: &str) -> Result<(), String> {
        let trimmed = target_path.trim();
        if trimmed.is_empty() {
            return Err("导出文件路径为空".to_owned());
        }
        let canon_root =
            fs::canonicalize(&self.root_dir).map_err(|err| format!("定位教程根目录失败：{err}"))?;
        let canon_target = fs::canonicalize(Path::new(trimmed))
            .map_err(|err| format!("导出文件不存在或不可访问：{err}"))?;
        if !canon_target.starts_with(&canon_root) {
            return Err("拒绝访问教程目录之外的文件路径".to_owned());
        }

        #[cfg(windows)]
        {
            std::process::Command::new("explorer.exe")
                .arg(format!("/select,{}", canon_target.display()))
                .spawn()
                .map_err(|err| format!("打开资源管理器失败：{err}"))?;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg("-R")
                .arg(&canon_target)
                .spawn()
                .map_err(|err| format!("打开 Finder 失败：{err}"))?;
            Ok(())
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let parent = canon_target.parent().unwrap_or(&canon_root);
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|err| format!("打开文件管理器失败：{err}"))?;
            Ok(())
        }
    }

    fn tutorial_dir(&self, id: Uuid) -> PathBuf {
        self.root_dir.join(id.to_string())
    }

    fn list_saved_summaries(&self) -> Vec<TutorialSummary> {
        let Ok(read_dir) = fs::read_dir(&self.root_dir) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        for entry in read_dir.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            if let Ok(doc) = load_tutorial_doc(&entry.path()) {
                items.push(TutorialSummary {
                    id: doc.id,
                    title: doc.title,
                    step_count: doc.steps.len(),
                    ai_polished: doc.ai_polished,
                    updated_at_ms: doc.updated_at_ms,
                });
            }
        }
        items.sort_by_key(|item| std::cmp::Reverse(item.updated_at_ms));
        items
    }

}

/// 串行分配编号与保存步骤，使自动捕捉与手动补截在同一时刻也不会覆盖彼此的图片。
#[allow(clippy::too_many_arguments)]
fn append_captured_step_shared(
    root_dir: &Path,
    inner: &Arc<Mutex<RecorderInner>>,
    action_kind: TutorialActionKind,
    window_title: String,
    ui_element_name: String,
    ui_element_role: String,
    detail: Option<&str>,
    click_xy: Option<(i32, i32)>,
    screen_dims: (u32, u32),
    raw_screenshot_png: Option<&[u8]>,
    now_ms: u64,
) -> Result<TutorialStep, String> {
    let mut guard = inner.lock().unwrap_or_else(|p| p.into_inner());
    let progress = Arc::clone(&guard.progress);
    let doc = guard.active.as_mut().ok_or_else(|| "当前没有活跃的教程文档".to_owned())?;
    let dir = root_dir.join(doc.id.to_string());

    // 双击去重：紧邻同一位置的 LeftClick 自动就地升级为 DoubleClick，避免连录两张重复截图
    if action_kind == TutorialActionKind::DoubleClick
        && let Some(xy) = click_xy
        && let Some(last) = doc.steps.last_mut()
        && should_upgrade_prev_click_to_double(last, xy, now_ms)
    {
            let (new_title, new_desc) = synthesize_step_copy(
                TutorialActionKind::DoubleClick,
                &last.window_title,
                &last.ui_element_name,
                &last.ui_element_role,
                detail,
            );
            last.action_kind = TutorialActionKind::DoubleClick;
            last.title = new_title;
            last.description = new_desc;
            last.timestamp_ms = now_ms;
            let upgraded = last.clone();
            doc.updated_at_ms = now_ms;
            save_tutorial_doc(&dir, doc)?;
            return Ok(upgraded);
    }

    if doc.steps.len() >= MAX_TUTORIAL_STEPS {
        return Err(format!("单份教程最多支持 {MAX_TUTORIAL_STEPS} 个步骤"));
    }
    let step_no = (doc.steps.len() + 1) as u32;
    fs::create_dir_all(&dir).map_err(|err| format!("创建教程目录失败：{err}"))?;
    let step_id = Uuid::new_v4();

    let screenshot_file = if let Some(raw_png) = raw_screenshot_png {
        // 保留原始无编号底图，以便后续删除/移动步骤重排时自动重绘正确编号徽章
        let raw_dir = dir.join("raw");
        fs::create_dir_all(&raw_dir).map_err(|err| format!("创建步骤原图目录失败：{err}"))?;
        fs::write(raw_dir.join(format!("{step_id}.png")), raw_png)
            .map_err(|err| format!("保存步骤原图失败：{err}"))?;
        let annotated = annotate_screenshot_click_png(
            raw_png,
            click_xy.map(|p| p.0),
            click_xy.map(|p| p.1),
            screen_dims.0,
            screen_dims.1,
            step_no,
        )?;
        let fname = format!("step_{step_no:03}.png");
        fs::write(dir.join(&fname), &annotated)
            .map_err(|err| format!("保存步骤截图失败：{err}"))?;
        Some(fname)
    } else {
        progress.warn("部分步骤未取得画面，已保留文字说明。".to_owned());
        None
    };

    let (title, description) = synthesize_step_copy(
        action_kind,
        &window_title,
        &ui_element_name,
        &ui_element_role,
        detail,
    );
    let step = TutorialStep {
        id: step_id,
        step_no,
        timestamp_ms: now_ms,
        action_kind,
        title,
        description,
        window_title,
        ui_element_name,
        ui_element_role,
        click_x: click_xy.map(|p| p.0),
        click_y: click_xy.map(|p| p.1),
        screen_width: screen_dims.0,
        screen_height: screen_dims.1,
        screenshot_file,
        annotations: Vec::new(),
        crop: None,
    };

    let previous_update = doc.updated_at_ms;
    doc.steps.push(step.clone());
    doc.updated_at_ms = now_ms;
    if let Err(err) = save_tutorial_doc(&dir, doc) {
        doc.steps.pop();
        doc.updated_at_ms = previous_update;
        return Err(err);
    }
    progress.steps.store(doc.steps.len(), Ordering::Relaxed);
    Ok(step)
}

/// 检查环境变量是否已完整配置外部 OpenAI 兼容润色大模型。
pub fn is_external_ai_configured() -> bool {
    matches!(
        (
            std::env::var("NNDESK_AI_API_URL"),
            std::env::var("NNDESK_AI_API_KEY")
        ),
        (Ok(u), Ok(k)) if !u.trim().is_empty() && !k.trim().is_empty()
    )
}

/// 基于保留的原始底图 `raw/<id>.png` 无损重绘单步截图（包含点击光圈、打码/标注、局部裁剪与编号圆标）。
fn reannotate_single_step(dir: &Path, step: &mut TutorialStep) -> Result<(), String> {
    let raw_dir = dir.join("raw");
    let raw_path = raw_dir.join(format!("{}.png", step.id));
    let raw_bytes = if let Ok(bytes) = fs::read(&raw_path) {
        bytes
    } else if let Some(fname) = step.screenshot_file.as_deref() {
        // 兼容老版历史教程：若尚无 raw 底图，首次标注前将现存截图备份为 raw
        let existing = fs::read(dir.join(fname))
            .map_err(|err| format!("读取历史步骤截图失败：{err}"))?;
        let _ = fs::create_dir_all(&raw_dir);
        let _ = fs::write(&raw_path, &existing);
        existing
    } else {
        return Err("该步骤没有可标注的截图文件".to_owned());
    };
    let annotated = annotate_screenshot_with_overlays_png(
        &raw_bytes,
        step.click_x,
        step.click_y,
        step.screen_width,
        step.screen_height,
        step.step_no,
        &step.annotations,
        step.crop,
    )?;
    let new_fname = format!("step_{:03}.png", step.step_no);
    fs::write(dir.join(&new_fname), &annotated)
        .map_err(|err| format!("写入重绘步骤截图失败：{err}"))?;
    step.screenshot_file = Some(new_fname);
    Ok(())
}

/// 当步骤发生上移/下移/删除/合并后，若存在保留的原始底图 `raw/<id>.png`，
/// 自动以最新 `step_no` 重新绘制点击光圈、二次标注、裁剪与左上角编号徽章，确保图片与文案 100% 一致。
fn reannotate_steps_after_reorder(dir: &Path, doc: &mut TutorialDocument) {
    let raw_dir = dir.join("raw");
    for step in &mut doc.steps {
        let raw_path = raw_dir.join(format!("{}.png", step.id));
        let Ok(raw_bytes) = fs::read(&raw_path) else {
            continue;
        };
        if let Ok(annotated) = annotate_screenshot_with_overlays_png(
            &raw_bytes,
            step.click_x,
            step.click_y,
            step.screen_width,
            step.screen_height,
            step.step_no,
            &step.annotations,
            step.crop,
        ) {
            let new_fname = format!("step_{:03}.png", step.step_no);
            if fs::write(dir.join(&new_fname), &annotated).is_ok() {
                step.screenshot_file = Some(new_fname);
            }
        }
    }
}

fn save_tutorial_doc(dir: &Path, doc: &TutorialDocument) -> Result<(), String> {
    let encoded =
        serde_json::to_vec_pretty(doc).map_err(|err| format!("序列化教程 JSON 失败：{err}"))?;
    let tmp = dir.join("tutorial.json.tmp");
    let final_path = dir.join("tutorial.json");
    fs::write(&tmp, encoded).map_err(|err| format!("写入教程临时文件失败：{err}"))?;
    fs::rename(&tmp, &final_path).map_err(|err| format!("原子落盘 tutorial.json 失败：{err}"))
}

fn load_tutorial_doc(dir: &Path) -> Result<TutorialDocument, String> {
    let bytes =
        fs::read(dir.join("tutorial.json")).map_err(|err| format!("读取教程文档失败：{err}"))?;
    serde_json::from_slice(&bytes).map_err(|err| format!("解析教程 JSON 失败：{err}"))
}

fn hit_test_ui_node(
    nodes: &[nndesk_domain::UiNodeSummary],
    x: i32,
    y: i32,
) -> Option<(String, String)> {
    nodes
        .iter()
        .filter(|n| {
            x >= n.x
                && y >= n.y
                && x <= n.x.saturating_add(n.width as i32)
                && y <= n.y.saturating_add(n.height as i32)
        })
        .min_by_key(|n| u64::from(n.width).saturating_mul(u64::from(n.height)))
        .map(|n| (n.name.clone(), n.role.clone()))
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_compact_clock(now_ms: u64) -> String {
    let secs = (now_ms / 1000) % 86_400;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    format!("{h:02}:{m:02}")
}
