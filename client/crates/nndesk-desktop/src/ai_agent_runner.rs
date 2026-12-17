//! `nndesk-pro` 内置原生 AI 控屏助手（Freefall 形态，本机 + 远控 + 后台窗口通吃）：
//! - 复用 `TutorialAiConfig`（DeepSeek / 通义千问 / 豆包 / OpenAI / Ollama + Vision）零重复配置；
//! - 观测层：本机前景 / 锁定后台窗口 / 活跃远控会话（画面缩略图 + 远端/本机 UIA 语义树）；
//! - 执行层：演练预览（Dry-Run）、本机前台 `SendInput`、本机后台免抢鼠标 `PostMessageW`、远控协议输入注入；
//! - 安全三件套：硬编码本地高危确认闸门 + 动鼠即停（联动 `HumanPauseTracker`）+ 1 秒双击 `Esc` 急停松键。

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use nndesk_application::ports::media::PixelFormat;
use nndesk_domain::{
    AiAgentAction, AiAgentDryRunMarker, AiAgentExecMode, AiAgentPendingConfirm, AiAgentPhase,
    AiAgentRunRequest, AiAgentSessionSnapshot, AiAgentStepRecord, AiAgentStepStatus,
    AiAgentTargetScope, AiMouseButton, DEFAULT_AI_AGENT_MAX_STEPS, DoubleEscTracker,
    MAX_AI_AGENT_STEPS, SafetyRiskLevel, evaluate_action_safety, resolve_action_target,
};
use nndesk_infrastructure::{
    AiAgentObservation, capture_local_screen_snapshot, encode_bytes_base64,
    encode_pixels_to_thumbnail_png, execute_local_background_window_action,
    execute_local_desktop_action, inspect_foreground_ui_tree, inspect_local_window_ui_tree,
    now_unix_ms, poll_double_esc_kill, release_local_modifier_keys,
    request_agent_plan_with_config, resolve_effective_ai_config, sample_local_cursor_pos,
};
use nndesk_protocol::{
    ControlMessage, DatagramPacket, KeyState, MouseButton, NormalizedCoord, ReliableInputEvent,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use crate::{
    mcp_bridge_server::{map_mcp_key_to_scancode, parse_mcp_modifiers},
    runtime::DesktopRuntime,
    viewer_session::LiveViewerSession,
};

struct AiAgentState {
    phase: AiAgentPhase,
    exec_mode: AiAgentExecMode,
    target_scope: AiAgentTargetScope,
    instruction: String,
    steps: Vec<AiAgentStepRecord>,
    pending_confirm: Option<AiAgentPendingConfirm>,
    confirm_tx: Option<(String, oneshot::Sender<bool>)>,
    last_dry_run_marker: Option<AiAgentDryRunMarker>,
    summary: Option<String>,
    error: Option<String>,
    max_steps: u8,
    task_generation: u64,
    cancel: Option<CancellationToken>,
    record_tutorial: bool,
    last_recorded_tutorial_id: Option<Uuid>,
}

impl Default for AiAgentState {
    fn default() -> Self {
        Self {
            phase: AiAgentPhase::Idle,
            exec_mode: AiAgentExecMode::DryRun,
            target_scope: AiAgentTargetScope::LocalDesktop,
            instruction: String::new(),
            steps: Vec::new(),
            pending_confirm: None,
            confirm_tx: None,
            last_dry_run_marker: None,
            summary: None,
            error: None,
            max_steps: DEFAULT_AI_AGENT_MAX_STEPS,
            task_generation: 0,
            cancel: None,
            record_tutorial: false,
            last_recorded_tutorial_id: None,
        }
    }
}

/// 桌面端内置 AI 控屏助手服务（挂载在 `DesktopRuntime`）。
pub struct AiAgentService {
    state: Mutex<AiAgentState>,
    self_moving_cursor: AtomicBool,
}

impl Default for AiAgentService {
    fn default() -> Self {
        Self::new()
    }
}

impl AiAgentService {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(AiAgentState::default()),
            self_moving_cursor: AtomicBool::new(false),
        }
    }

    /// 读取当前助手实时状态快照（同步反映当前 BYOM 模型配置与人工暂停状态）。
    pub fn snapshot(&self, rt: &DesktopRuntime) -> AiAgentSessionSnapshot {
        let ai_cfg = resolve_effective_ai_config(&rt.tutorial_recorder.snapshot().ai_config);
        let active_model_label = if ai_cfg.is_configured() {
            format!("{} · {}", ai_cfg.provider_preset.label(), ai_cfg.model.trim())
        } else {
            "未配置模型（点右上角配置）".to_owned()
        };
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        AiAgentSessionSnapshot {
            phase: guard.phase,
            exec_mode: guard.exec_mode,
            target_scope: guard.target_scope.clone(),
            instruction: guard.instruction.clone(),
            active_model_label,
            model_configured: ai_cfg.is_configured(),
            steps: guard.steps.clone(),
            pending_confirm: guard.pending_confirm.clone(),
            last_dry_run_marker: guard.last_dry_run_marker.clone(),
            summary: guard.summary.clone(),
            error: guard.error.clone(),
            max_steps: guard.max_steps,
            human_paused: rt.mcp_human_pause.is_paused(),
            record_tutorial: guard.record_tutorial,
            last_recorded_tutorial_id: guard.last_recorded_tutorial_id,
        }
    }

    /// 切换「AI 边做边录图文 + 跟鼠 MP4 教程」开关状态。
    pub fn set_record_tutorial(
        &self,
        enabled: bool,
        rt: &DesktopRuntime,
    ) -> AiAgentSessionSnapshot {
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.record_tutorial = enabled;
        }
        self.snapshot(rt)
    }

    /// 切换默认执行模式（演练预览 / 实时操作 / 后台免抢鼠）。
    pub fn set_exec_mode(&self, mode: AiAgentExecMode, rt: &DesktopRuntime) -> AiAgentSessionSnapshot {
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.exec_mode = mode;
        }
        self.snapshot(rt)
    }

    /// 切换作用目标（本机桌面 / 活跃远控设备 / 本机后台窗口）。
    pub fn set_target_scope(
        &self,
        scope: AiAgentTargetScope,
        rt: &DesktopRuntime,
    ) -> AiAgentSessionSnapshot {
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.target_scope = scope;
        }
        self.snapshot(rt)
    }

    /// 立即急停当前任务并释放本机修饰键。
    pub fn stop(&self, rt: &DesktopRuntime, reason: Option<&str>) -> AiAgentSessionSnapshot {
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cancel) = guard.cancel.take() {
                cancel.cancel();
            }
            if let Some((_, tx)) = guard.confirm_tx.take() {
                let _ = tx.send(false);
            }
            guard.pending_confirm = None;
            if guard.phase.is_active() {
                guard.phase = AiAgentPhase::Stopped;
                if let Some(msg) = reason {
                    guard.summary = Some(msg.to_owned());
                }
            }
        }
        release_local_modifier_keys();
        self.snapshot(rt)
    }

    /// 清空历史轨迹与预览落点，回到就绪态。
    pub fn clear_history(&self, rt: &DesktopRuntime) -> AiAgentSessionSnapshot {
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if !guard.phase.is_active() {
                guard.steps.clear();
                guard.pending_confirm = None;
                guard.last_dry_run_marker = None;
                guard.summary = None;
                guard.error = None;
                guard.phase = AiAgentPhase::Idle;
            }
        }
        self.snapshot(rt)
    }

    /// 人工响应高危动作确认请求（`approved = true` 放行，`false` 拦截并停止）。
    pub fn confirm_pending(
        &self,
        confirm_id: &str,
        approved: bool,
        rt: &DesktopRuntime,
    ) -> Result<AiAgentSessionSnapshot, String> {
        let tx = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let matches = guard
                .confirm_tx
                .as_ref()
                .is_some_and(|(id, _)| id == confirm_id);
            if !matches {
                return Err("该确认请求已过期或已处理".to_owned());
            }
            guard.pending_confirm = None;
            guard.confirm_tx.take().map(|(_, tx)| tx)
        };
        if let Some(tx) = tx {
            let _ = tx.send(approved);
        }
        Ok(self.snapshot(rt))
    }

    /// 启动一轮新的 AI 控屏任务（异步在 `DesktopRuntime` 执行，UI 通过轮询快照实时刷新）。
    pub fn start_task(
        self: &Arc<Self>,
        rt: Arc<DesktopRuntime>,
        req: AiAgentRunRequest,
    ) -> Result<AiAgentSessionSnapshot, String> {
        let instruction = req.instruction.trim().to_owned();
        if instruction.is_empty() {
            return Err("请先输入你想让 AI 执行的指令".to_owned());
        }
        let ai_cfg = resolve_effective_ai_config(&rt.tutorial_recorder.snapshot().ai_config);
        if !ai_cfg.is_configured() {
            return Err(
                "尚未配置 AI 模型：请点击「配置 AI 模型」填写 DeepSeek / 通义 / 豆包 / OpenAI / Ollama"
                    .to_owned(),
            );
        }
        if req.exec_mode == AiAgentExecMode::BackgroundWindow
            && !matches!(req.target_scope, AiAgentTargetScope::BackgroundWindow { .. })
        {
            return Err("后台免抢鼠模式请先选择一个要锁定的本机应用窗口".to_owned());
        }
        if req.exec_mode != AiAgentExecMode::DryRun && rt.mcp_human_pause.is_paused() {
            return Err("当前处于「人工暂停 AI」状态，请先在底栏点击「恢复 AI」后再执行实时操作".to_owned());
        }

        let max_steps = req.max_steps.clamp(1, MAX_AI_AGENT_STEPS);
        let cancel = CancellationToken::new();
        let generation = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(prev) = guard.cancel.take() {
                prev.cancel();
            }
            if let Some((_, tx)) = guard.confirm_tx.take() {
                let _ = tx.send(false);
            }
            guard.task_generation = guard.task_generation.wrapping_add(1);
            let generation = guard.task_generation;
            guard.phase = AiAgentPhase::Observing;
            guard.exec_mode = req.exec_mode;
            guard.target_scope = req.target_scope.clone();
            guard.instruction = instruction.clone();
            guard.steps.clear();
            guard.pending_confirm = None;
            guard.last_dry_run_marker = None;
            guard.summary = None;
            guard.error = None;
            guard.max_steps = max_steps;
            guard.cancel = Some(cancel.clone());
            guard.record_tutorial = req.record_tutorial;
            if req.record_tutorial {
                guard.last_recorded_tutorial_id = None;
            }
            generation
        };

        let _ = rt.session_audit.record(
            "ai-agent",
            "local-user",
            "ai_agent_started",
            &format!(
                "mode={:?} target={} instruction={}",
                req.exec_mode,
                req.target_scope.display_label(),
                instruction.chars().take(80).collect::<String>()
            ),
        );

        let record_tutorial = req.record_tutorial;
        let svc = Arc::clone(self);
        let rt_for_loop = Arc::clone(&rt);
        rt.runtime_handle.spawn(async move {
            svc.run_agent_loop(
                rt_for_loop,
                generation,
                ai_cfg,
                instruction,
                req.exec_mode,
                req.target_scope,
                max_steps,
                record_tutorial,
                cancel,
            )
            .await;
        });

        Ok(self.snapshot(&rt))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agent_loop(
        self: Arc<Self>,
        rt: Arc<DesktopRuntime>,
        generation: u64,
        ai_cfg: nndesk_domain::TutorialAiConfig,
        instruction: String,
        exec_mode: AiAgentExecMode,
        target_scope: AiAgentTargetScope,
        max_steps: u8,
        record_tutorial: bool,
        cancel: CancellationToken,
    ) {
        // 若用户开启「边做边录图文 + MP4 教程」，自动启动图文教程 + 跟鼠 MP4 录制
        let mut tutorial_recording_active = false;
        if record_tutorial && self.is_current_generation(generation) && !cancel.is_cancelled() {
            let short_title: String = instruction.chars().take(28).collect();
            let tut_title = format!("AI 实操教程：{short_title}");
            if crate::fork::start_tutorial_recording_with_video(&rt, Some(&tut_title), "ai-agent")
                .is_ok()
            {
                // 暂停 OS 鼠标监听防止与 AI 精确语义步双录，同时保持跟鼠 MP4 持续录制
                let _ = rt.tutorial_recorder.toggle_pause();
                tutorial_recording_active = true;
            }
        }
        // 启动 50ms 急停看门狗：监听双击 Esc、动鼠即停（Live 本机模式）与底栏人工暂停
        let watchdog_cancel = cancel.clone();
        let watchdog_svc = Arc::clone(&self);
        let watchdog_rt = Arc::clone(&rt);
        let watch_local_mouse = exec_mode == AiAgentExecMode::Live
            && matches!(target_scope, AiAgentTargetScope::LocalDesktop);
        let watchdog_handle = tokio::spawn(async move {
            let mut esc_tracker = DoubleEscTracker::new();
            let mut prev_esc_down = false;
            let mut last_cursor = sample_local_cursor_pos();
            while !watchdog_cancel.is_cancelled() {
                if watchdog_rt.mcp_human_pause.is_paused() && exec_mode != AiAgentExecMode::DryRun {
                    watchdog_svc.trip_human_kill(
                        generation,
                        &watchdog_cancel,
                        "检测到人工暂停 AI，已立即急停并释放按键",
                    );
                    break;
                }
                if poll_double_esc_kill(&mut esc_tracker, &mut prev_esc_down) {
                    watchdog_svc.trip_human_kill(
                        generation,
                        &watchdog_cancel,
                        "检测到 1 秒内双击 Esc 急停，已立即中止并释放按键",
                    );
                    break;
                }
                if watch_local_mouse {
                    let now_pos = sample_local_cursor_pos();
                    if !watchdog_svc.self_moving_cursor.load(Ordering::Relaxed)
                        && let (Some((lx, ly)), Some((cx, cy))) = (last_cursor, now_pos)
                    {
                        let dx = (cx - lx).abs();
                        let dy = (cy - ly).abs();
                        if dx > 28 || dy > 28 {
                            watchdog_svc.trip_human_kill(
                                generation,
                                &watchdog_cancel,
                                "检测到本地人工动鼠接管，已触发「动鼠即停」并交还控制权",
                            );
                            break;
                        }
                    }
                    last_cursor = now_pos;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });

        let mut history_lines: Vec<String> = Vec::new();
        let mut step_counter: u32 = 0;

        for round in 0..max_steps {
            if cancel.is_cancelled() || !self.is_current_generation(generation) {
                break;
            }
            self.set_phase(generation, AiAgentPhase::Observing);
            let (obs, raw_png_for_tutorial) =
                match observe_target_with_png(&rt, &target_scope, ai_cfg.enable_vision, tutorial_recording_active).await {
                    Ok(o) => o,
                    Err(err) => {
                        self.finish_failed(generation, err);
                        break;
                    }
                };
            if cancel.is_cancelled() || !self.is_current_generation(generation) {
                break;
            }

            self.set_phase(generation, AiAgentPhase::Planning);
            let (actions, _raw) = tokio::select! {
                _ = cancel.cancelled() => break,
                res = request_agent_plan_with_config(&ai_cfg, &instruction, &obs, &history_lines) => {
                    match res {
                        Ok(pair) => pair,
                        Err(err) => {
                            self.finish_failed(generation, err);
                            break;
                        }
                    }
                }
            };

            let mut stop_loop = false;
            for action in actions {
                if cancel.is_cancelled() || !self.is_current_generation(generation) {
                    stop_loop = true;
                    break;
                }
                step_counter = step_counter.saturating_add(1);
                let resolved = resolve_action_target(&action, &obs.ui_nodes);
                let coords = resolved.as_ref().map(|(x, y, _)| (*x, *y));
                let elem_label = resolved.as_ref().and_then(|(_, _, lbl)| lbl.clone());
                let action_summary = action.human_summary(elem_label.as_deref());

                match &action {
                    AiAgentAction::Done { summary } => {
                        self.push_step(generation, AiAgentStepRecord {
                            step_index: step_counter,
                            action_summary: action_summary.clone(),
                            detail: summary.clone(),
                            status: AiAgentStepStatus::Executed,
                            risk_note: None,
                            preview_coords: None,
                            element_label: None,
                            timestamp_ms: now_unix_ms(),
                        });
                        self.finish_completed(generation, summary.clone());
                        stop_loop = true;
                        break;
                    }
                    AiAgentAction::AskUser { question } => {
                        self.push_step(generation, AiAgentStepRecord {
                            step_index: step_counter,
                            action_summary: action_summary.clone(),
                            detail: question.clone(),
                            status: AiAgentStepStatus::Planned,
                            risk_note: Some("模型需要你补充信息或确认".to_owned()),
                            preview_coords: None,
                            element_label: None,
                            timestamp_ms: now_unix_ms(),
                        });
                        self.finish_completed(generation, format!("需要你确认：{question}"));
                        stop_loop = true;
                        break;
                    }
                    _ => {}
                }

                let safety = evaluate_action_safety(
                    &action,
                    elem_label.as_deref(),
                    Some(obs.window_title.as_str()),
                );
                if let SafetyRiskLevel::Blocked { reason } = safety {
                    warn!("AI 控屏安全闸门直接拦截：{action_summary} -> {reason}");
                    let _ = rt.session_audit.record(
                        "ai-agent",
                        "safety-gate",
                        "action_blocked",
                        &format!("{action_summary}: {reason}"),
                    );
                    self.push_step(generation, AiAgentStepRecord {
                        step_index: step_counter,
                        action_summary,
                        detail: reason.clone(),
                        status: AiAgentStepStatus::Blocked,
                        risk_note: Some(reason.clone()),
                        preview_coords: coords,
                        element_label: elem_label,
                        timestamp_ms: now_unix_ms(),
                    });
                    self.finish_failed(generation, reason);
                    stop_loop = true;
                    break;
                }

                // 演练预览模式：仅记录与标出落点，绝不注入真实键鼠
                if exec_mode == AiAgentExecMode::DryRun {
                    let risk_note = match safety {
                        SafetyRiskLevel::ConfirmRequired { reason } => Some(reason),
                        _ => None,
                    };
                    if let Some((px, py)) = coords {
                        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        if guard.task_generation == generation {
                            guard.last_dry_run_marker = Some(AiAgentDryRunMarker {
                                x: px,
                                y: py,
                                screen_width: obs.screen_width,
                                screen_height: obs.screen_height,
                                label: elem_label
                                    .clone()
                                    .unwrap_or_else(|| format!("({px}, {py})")),
                                action_kind: action.kind_label().to_owned(),
                            });
                        }
                    }
                    self.push_step(generation, AiAgentStepRecord {
                        step_index: step_counter,
                        action_summary: action_summary.clone(),
                        detail: format!(
                            "演练预览（未真实点击）· 目标：{}",
                            target_scope.display_label()
                        ),
                        status: AiAgentStepStatus::DryRunPreview,
                        risk_note,
                        preview_coords: coords,
                        element_label: elem_label.clone(),
                        timestamp_ms: now_unix_ms(),
                    });
                    if tutorial_recording_active && self.is_current_generation(generation) {
                        record_ai_action_into_tutorial(
                            &rt,
                            &action,
                            &obs,
                            elem_label.as_deref(),
                            coords,
                            raw_png_for_tutorial.as_deref(),
                            true,
                        );
                    }
                    history_lines.push(format!("{step_counter}. [演练预览] {action_summary}"));
                    continue;
                }

                // 实时 / 后台模式：高危动作必须停下等待人工确认
                if let SafetyRiskLevel::ConfirmRequired { reason } = safety {
                    let confirm_id = Uuid::new_v4().to_string();
                    let (tx, rx) = oneshot::channel();
                    let registered = {
                        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        if guard.task_generation == generation && !cancel.is_cancelled() {
                            guard.phase = AiAgentPhase::AwaitingConfirm;
                            guard.pending_confirm = Some(AiAgentPendingConfirm {
                                confirm_id: confirm_id.clone(),
                                action_summary: action_summary.clone(),
                                reason: reason.clone(),
                                preview_coords: coords,
                                element_label: elem_label.clone(),
                            });
                            guard.confirm_tx = Some((confirm_id, tx));
                            true
                        } else {
                            false
                        }
                    };
                    if !registered {
                        stop_loop = true;
                        break;
                    }
                    let approved = tokio::select! {
                        _ = cancel.cancelled() => false,
                        res = rx => res.unwrap_or(false),
                    };
                    if !approved {
                        self.push_step(generation, AiAgentStepRecord {
                            step_index: step_counter,
                            action_summary: action_summary.clone(),
                            detail: "人工拒绝或急停，已拦截该高危动作".to_owned(),
                            status: AiAgentStepStatus::Rejected,
                            risk_note: Some(reason),
                            preview_coords: coords,
                            element_label: elem_label,
                            timestamp_ms: now_unix_ms(),
                        });
                        if !cancel.is_cancelled() {
                            self.finish_completed(
                                generation,
                                "高危动作已由你人工拦截，任务安全结束".to_owned(),
                            );
                        }
                        stop_loop = true;
                        break;
                    }
                }

                self.set_phase(generation, AiAgentPhase::Executing);
                let exec_res = self
                    .dispatch_action(&rt, &target_scope, exec_mode, &action, coords, &obs)
                    .await;
                match exec_res {
                    Ok(()) => {
                        info!("AI 控屏已执行：{action_summary}");
                        let _ = rt.session_audit.record(
                            "ai-agent",
                            "executor",
                            "action_executed",
                            &format!("{} -> {action_summary}", target_scope.display_label()),
                        );
                        self.push_step(generation, AiAgentStepRecord {
                            step_index: step_counter,
                            action_summary: action_summary.clone(),
                            detail: format!("已在 {} 执行", target_scope.display_label()),
                            status: AiAgentStepStatus::Executed,
                            risk_note: None,
                            preview_coords: coords,
                            element_label: elem_label.clone(),
                            timestamp_ms: now_unix_ms(),
                        });
                        if tutorial_recording_active && self.is_current_generation(generation) {
                            record_ai_action_into_tutorial(
                                &rt,
                                &action,
                                &obs,
                                elem_label.as_deref(),
                                coords,
                                raw_png_for_tutorial.as_deref(),
                                false,
                            );
                        }
                        history_lines.push(format!("{step_counter}. [已执行] {action_summary}"));
                    }
                    Err(err) => {
                        self.push_step(generation, AiAgentStepRecord {
                            step_index: step_counter,
                            action_summary: action_summary.clone(),
                            detail: err.clone(),
                            status: AiAgentStepStatus::Failed,
                            risk_note: Some(err.clone()),
                            preview_coords: coords,
                            element_label: elem_label,
                            timestamp_ms: now_unix_ms(),
                        });
                        self.finish_failed(generation, err);
                        stop_loop = true;
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(180)).await;
            }

            if stop_loop {
                break;
            }
            if exec_mode == AiAgentExecMode::DryRun {
                self.finish_completed(
                    generation,
                    "演练预览已完成：上方已标注计划落点与动作，确认安全后可切至「实时操作」执行"
                        .to_owned(),
                );
                break;
            }
            if round + 1 >= max_steps {
                self.finish_completed(
                    generation,
                    format!("已达到单轮最大步数上限（{max_steps} 步）并安全收尾"),
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(320)).await;
        }

        cancel.cancel();
        watchdog_handle.abort();

        // 仅在仍属当前活动任务代次时封口教程并清理运行态句柄，彻底防止旧任务收尾误杀新任务的急停/确认通道与录制。
        let recorded_tutorial_id =
            if tutorial_recording_active && self.is_current_generation(generation) {
                crate::fork::stop_tutorial_and_video_recording(&rt)
                    .ok()
                    .and_then(|snap| snap.active_tutorial.map(|d| d.id))
            } else {
                None
            };

        self.cleanup_task_state(generation, recorded_tutorial_id);
    }

    async fn dispatch_action(
        &self,
        rt: &DesktopRuntime,
        scope: &AiAgentTargetScope,
        exec_mode: AiAgentExecMode,
        action: &AiAgentAction,
        coords: Option<(i32, i32)>,
        obs: &AiAgentObservation,
    ) -> Result<(), String> {
        match scope {
            AiAgentTargetScope::RemoteDevice { device_id, .. } => {
                let session = find_live_session(rt, device_id)
                    .ok_or_else(|| format!("未找到远端设备 `{device_id}` 的活跃远控会话"))?;
                dispatch_remote_action(&session, action, coords, obs.screen_width, obs.screen_height)
                    .await
            }
            AiAgentTargetScope::BackgroundWindow { hwnd, .. }
                if exec_mode == AiAgentExecMode::BackgroundWindow =>
            {
                let h = *hwnd;
                let act = action.clone();
                tokio::task::spawn_blocking(move || {
                    execute_local_background_window_action(h, &act, coords)
                })
                .await
                .map_err(|e| format!("后台窗口执行线程异常：{e}"))?
            }
            AiAgentTargetScope::LocalDesktop | AiAgentTargetScope::BackgroundWindow { .. } => {
                self.self_moving_cursor.store(true, Ordering::Relaxed);
                let act = action.clone();
                let res = tokio::task::spawn_blocking(move || {
                    execute_local_desktop_action(&act, coords)
                })
                .await
                .map_err(|e| format!("本机动作执行线程异常：{e}"))?;
                tokio::time::sleep(Duration::from_millis(40)).await;
                self.self_moving_cursor.store(false, Ordering::Relaxed);
                res
            }
        }
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .task_generation
            == generation
    }

    fn set_phase(&self, generation: u64, phase: AiAgentPhase) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.task_generation == generation
            && guard.phase != AiAgentPhase::PausedByHuman
            && guard.phase != AiAgentPhase::Stopped
        {
            guard.phase = phase;
        }
    }

    fn push_step(&self, generation: u64, step: AiAgentStepRecord) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.task_generation == generation {
            guard.steps.push(step);
        }
    }

    fn finish_completed(&self, generation: u64, summary: String) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.task_generation == generation
            && guard.phase != AiAgentPhase::PausedByHuman
            && guard.phase != AiAgentPhase::Stopped
        {
            guard.phase = AiAgentPhase::Completed;
            guard.summary = Some(summary);
        }
    }

    fn finish_failed(&self, generation: u64, err: String) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.task_generation == generation
            && guard.phase != AiAgentPhase::PausedByHuman
            && guard.phase != AiAgentPhase::Stopped
        {
            guard.phase = AiAgentPhase::Failed;
            guard.error = Some(err);
        }
    }

    fn trip_human_kill(&self, generation: u64, cancel: &CancellationToken, reason: &str) {
        cancel.cancel();
        release_local_modifier_keys();
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.task_generation != generation {
            return;
        }
        if let Some((_, tx)) = guard.confirm_tx.take() {
            let _ = tx.send(false);
        }
        guard.pending_confirm = None;
        guard.phase = AiAgentPhase::PausedByHuman;
        guard.summary = Some(reason.to_owned());
    }

    fn cleanup_task_state(&self, generation: u64, recorded_tutorial_id: Option<Uuid>) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.task_generation != generation {
            return;
        }
        guard.cancel = None;
        guard.pending_confirm = None;
        guard.confirm_tx = None;
        if let Some(tid) = recorded_tutorial_id {
            guard.last_recorded_tutorial_id = Some(tid);
        }
    }
}

#[cfg(test)]
#[path = "../tests/suites/ai_agent_generation_race.rs"]
mod generation_race_tests;

fn find_live_session(rt: &DesktopRuntime, device_id: &str) -> Option<Arc<LiveViewerSession>> {
    let sessions = rt.viewer_sessions.lock().unwrap_or_else(|p| p.into_inner());
    sessions
        .iter()
        .rev()
        .find(|s| {
            let snap = s.snapshot();
            !snap.phase.is_terminal()
                && (s
                    .device_id()
                    .map(|id| id.0.to_string() == device_id)
                    .unwrap_or(false)
                    || s.effective_device_id().0.to_string() == device_id
                    || s.session_id().0.to_string() == device_id
                    || snap.target_endpoint.as_str() == device_id
                    || s.device_name().eq_ignore_ascii_case(device_id))
        })
        .cloned()
}

/// 将 AI 控屏单步动作精准写入活跃图文教程并同步触发跟鼠 MP4 镜头推近。
fn record_ai_action_into_tutorial(
    rt: &DesktopRuntime,
    action: &AiAgentAction,
    obs: &AiAgentObservation,
    elem_label: Option<&str>,
    coords: Option<(i32, i32)>,
    raw_png: Option<&[u8]>,
    is_dry_run: bool,
) {
    use nndesk_domain::TutorialActionKind;

    let (kind, detail): (TutorialActionKind, Option<String>) = match action {
        AiAgentAction::Click {
            button: AiMouseButton::Right,
            ..
        } => (TutorialActionKind::RightClick, None),
        AiAgentAction::Click { double: true, .. } => (TutorialActionKind::DoubleClick, None),
        AiAgentAction::Click { .. } => (TutorialActionKind::LeftClick, None),
        AiAgentAction::TypeText { text } => (TutorialActionKind::TextInput, Some(text.clone())),
        AiAgentAction::PressKey { chord } => (TutorialActionKind::KeyShortcut, Some(chord.clone())),
        AiAgentAction::FocusWindow { title } => {
            (TutorialActionKind::WindowSwitch, Some(title.clone()))
        }
        other => (
            TutorialActionKind::ManualNote,
            Some(other.human_summary(elem_label)),
        ),
    };
    let effective_detail = if is_dry_run {
        Some(format!(
            "AI 演练预演：{}",
            detail.unwrap_or_else(|| action.human_summary(elem_label))
        ))
    } else {
        detail
    };

    if let Some((px, py)) = coords
        && let Some(rec) = rt
            .tutorial_video_recorder
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
    {
        rec.notify_click_screen(px, py);
    }

    let _ = rt.tutorial_recorder.append_captured_step(
        kind,
        obs.window_title.clone(),
        elem_label.unwrap_or_default().to_owned(),
        String::new(),
        effective_detail.as_deref(),
        coords,
        (obs.screen_width, obs.screen_height),
        raw_png,
    );
}

async fn observe_target_with_png(
    rt: &DesktopRuntime,
    scope: &AiAgentTargetScope,
    include_vision: bool,
    capture_raw_png: bool,
) -> Result<(AiAgentObservation, Option<Vec<u8>>), String> {
    let need_png = include_vision || capture_raw_png;
    match scope {
        AiAgentTargetScope::RemoteDevice {
            device_id,
            device_name,
        } => {
            let session = find_live_session(rt, device_id).ok_or_else(|| {
                format!("设备「{device_name}」当前没有活跃的远控会话，请先打开远控窗口后再操作")
            })?;
            let (win_title, mut width, mut height, nodes) = match session
                .request_remote_ui_tree(60, Duration::from_secs(3))
                .await
            {
                Ok(tree) => tree,
                Err(_) => (device_name.clone(), 1920, 1080, Vec::new()),
            };
            let raw_png = if let Some(frame) = session.last_frame_snapshot() {
                width = frame.width.max(1);
                height = frame.height.max(1);
                if need_png {
                    let is_bgra = matches!(frame.pixel_format, PixelFormat::Bgra8);
                    encode_pixels_to_thumbnail_png(
                        &frame.data,
                        frame.width,
                        frame.height,
                        is_bgra,
                        1280,
                    )
                    .ok()
                    .map(|(_, _, png)| png)
                } else {
                    None
                }
            } else {
                None
            };
            let screenshot_data_uri = if include_vision {
                raw_png
                    .as_deref()
                    .map(|png| format!("data:image/png;base64,{}", encode_bytes_base64(png)))
            } else {
                None
            };
            Ok((
                AiAgentObservation {
                    window_title: win_title,
                    screen_width: width,
                    screen_height: height,
                    ui_nodes: nodes,
                    screenshot_data_uri,
                },
                if capture_raw_png { raw_png } else { None },
            ))
        }
        AiAgentTargetScope::BackgroundWindow { hwnd, .. } => {
            let h = *hwnd;
            tokio::task::spawn_blocking(move || {
                let (window_title, screen_width, screen_height, ui_nodes) =
                    inspect_local_window_ui_tree(h, 60);
                let raw_png = if need_png {
                    capture_local_screen_snapshot(1280)
                        .ok()
                        .and_then(|(_, _, _, png_opt)| png_opt)
                } else {
                    None
                };
                let screenshot_data_uri = if include_vision {
                    raw_png
                        .as_deref()
                        .map(|png| format!("data:image/png;base64,{}", encode_bytes_base64(png)))
                } else {
                    None
                };
                Ok((
                    AiAgentObservation {
                        window_title,
                        screen_width,
                        screen_height,
                        ui_nodes,
                        screenshot_data_uri,
                    },
                    if capture_raw_png { raw_png } else { None },
                ))
            })
            .await
            .map_err(|e| format!("采集后台窗口状态失败：{e}"))?
        }
        AiAgentTargetScope::LocalDesktop => tokio::task::spawn_blocking(move || {
            let (window_title, mut screen_width, mut screen_height, ui_nodes) =
                inspect_foreground_ui_tree(60);
            let raw_png = if need_png {
                match capture_local_screen_snapshot(1280) {
                    Ok((w, h, _, png_opt)) => {
                        if w > 0 && h > 0 {
                            screen_width = w;
                            screen_height = h;
                        }
                        png_opt
                    }
                    Err(_) => None,
                }
            } else {
                None
            };
            let screenshot_data_uri = if include_vision {
                raw_png
                    .as_deref()
                    .map(|png| format!("data:image/png;base64,{}", encode_bytes_base64(png)))
            } else {
                None
            };
            Ok((
                AiAgentObservation {
                    window_title,
                    screen_width,
                    screen_height,
                    ui_nodes,
                    screenshot_data_uri,
                },
                if capture_raw_png { raw_png } else { None },
            ))
        })
        .await
        .map_err(|e| format!("采集本机画面与 UI 树失败：{e}"))?,
    }
}

async fn dispatch_remote_action(
    session: &LiveViewerSession,
    action: &AiAgentAction,
    coords: Option<(i32, i32)>,
    screen_width: u32,
    screen_height: u32,
) -> Result<(), String> {
    let transport = session
        .active_transport()
        .ok_or_else(|| "远控会话传输通道尚未就绪".to_owned())?;
    let display_id = session.snapshot().active_display_id.unwrap_or(0);
    let to_norm = |x: i32, y: i32| -> (u16, u16) {
        let xn = ((f64::from(x.max(0)) / f64::from(screen_width.max(1))) * 65535.0)
            .round()
            .clamp(0.0, 65535.0) as u16;
        let yn = ((f64::from(y.max(0)) / f64::from(screen_height.max(1))) * 65535.0)
            .round()
            .clamp(0.0, 65535.0) as u16;
        (xn, yn)
    };

    match action {
        AiAgentAction::Click {
            x,
            y,
            button,
            double,
            ..
        } => {
            let (px, py) = coords
                .or_else(|| x.zip(*y))
                .ok_or_else(|| "缺少远端点击目标坐标".to_owned())?;
            let (x_norm, y_norm) = to_norm(px, py);
            let mouse_btn = match button {
                AiMouseButton::Left => MouseButton::Left,
                AiMouseButton::Right => MouseButton::Right,
                AiMouseButton::Middle => MouseButton::Middle,
            };
            let pos = Some(NormalizedCoord {
                x: x_norm,
                y: y_norm,
            });
            let _ = transport
                .send_datagram(&DatagramPacket::MouseMove {
                    seq: 0,
                    display_id,
                    x_norm,
                    y_norm,
                })
                .await;
            let clicks = if *double { 2 } else { 1 };
            for i in 0..clicks {
                transport
                    .send_control(&ControlMessage::InputReliable(
                        ReliableInputEvent::MouseButton {
                            button: mouse_btn,
                            state: KeyState::Pressed,
                            display_id,
                            pos,
                        },
                    ))
                    .await
                    .map_err(|e| e.to_string())?;
                transport
                    .send_control(&ControlMessage::InputReliable(
                        ReliableInputEvent::MouseButton {
                            button: mouse_btn,
                            state: KeyState::Released,
                            display_id,
                            pos,
                        },
                    ))
                    .await
                    .map_err(|e| e.to_string())?;
                if i + 1 < clicks {
                    tokio::time::sleep(Duration::from_millis(45)).await;
                }
            }
            Ok(())
        }
        AiAgentAction::TypeText { text } => transport
            .send_control(&ControlMessage::InputReliable(
                ReliableInputEvent::UnicodeText { text: text.clone() },
            ))
            .await
            .map_err(|e| e.to_string()),
        AiAgentAction::PressKey { chord } => {
            let mut mods = Vec::new();
            let mut main_key = None;
            for part in chord.split('+').map(str::trim).filter(|s| !s.is_empty()) {
                match part.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => mods.push("ctrl".to_owned()),
                    "alt" | "menu" => mods.push("alt".to_owned()),
                    "shift" => mods.push("shift".to_owned()),
                    "win" | "meta" | "cmd" | "super" => mods.push("meta".to_owned()),
                    k => main_key = Some(k.to_owned()),
                }
            }
            let key = main_key.ok_or_else(|| format!("未识别远端按键：{chord}"))?;
            let (scancode, hid_usage) = map_mcp_key_to_scancode(&key)
                .ok_or_else(|| format!("远端暂不支持的键名：{key}"))?;
            let mod_flags = parse_mcp_modifiers(&mods);
            transport
                .send_control(&ControlMessage::InputReliable(ReliableInputEvent::Key {
                    scancode,
                    hid_usage: Some(hid_usage),
                    state: KeyState::Pressed,
                    modifiers: mod_flags,
                }))
                .await
                .map_err(|e| e.to_string())?;
            transport
                .send_control(&ControlMessage::InputReliable(ReliableInputEvent::Key {
                    scancode,
                    hid_usage: Some(hid_usage),
                    state: KeyState::Released,
                    modifiers: mod_flags,
                }))
                .await
                .map_err(|e| e.to_string())
        }
        AiAgentAction::Scroll { x, y, delta_y } => {
            if let Some((px, py)) = coords.or_else(|| x.zip(*y)) {
                let (x_norm, y_norm) = to_norm(px, py);
                let _ = transport
                    .send_datagram(&DatagramPacket::MouseMove {
                        seq: 0,
                        display_id,
                        x_norm,
                        y_norm,
                    })
                    .await;
            }
            transport
                .send_control(&ControlMessage::InputReliable(
                    ReliableInputEvent::MouseWheel {
                        delta_x: 0,
                        delta_y: (delta_y.saturating_mul(120))
                            .clamp(i32::from(i16::MIN), i32::from(i16::MAX))
                            as i16,
                        high_resolution: false,
                    },
                ))
                .await
                .map_err(|e| e.to_string())
        }
        AiAgentAction::Wait { ms } => {
            tokio::time::sleep(Duration::from_millis(u64::from(*ms))).await;
            Ok(())
        }
        AiAgentAction::FocusWindow { .. }
        | AiAgentAction::Done { .. }
        | AiAgentAction::AskUser { .. } => Ok(()),
    }
}
