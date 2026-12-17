//! 原生桌面 + 远控 AI 控屏助手（Freefall 形态）基础设施实现：
//! - 复用 `TutorialAiConfig`（DeepSeek / 通义千问 / 豆包 / OpenAI / Ollama）发起 OpenAI 兼容多模态规划请求；
//! - 支持自动 Vision → 纯文本降级，输出 Freefall 逐行动作原语并结合 `#E1..#E60` UIA 锚点定位；
//! - Windows 原生 `SendInput` 前台执行器 + `PostMessageW` 后台窗口免抢鼠标执行器；
//! - Windows 原生双击 `Esc` 硬件急停检测与本机窗口标题聚焦。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nndesk_domain::{
    AiAgentAction, DoubleEscTracker, TutorialAiConfig, UiNodeSummary, format_ui_nodes_for_prompt,
    parse_freefall_action_lines,
};

/// 单步规划所依赖的屏幕与语义观测上下文。
#[derive(Clone, Debug)]
pub struct AiAgentObservation {
    pub window_title: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub ui_nodes: Vec<UiNodeSummary>,
    pub screenshot_data_uri: Option<String>,
}

const FREEFALL_AGENT_SYSTEM_PROMPT: &str = "\
你是 nnDesk 原生桌面 AI 控屏助手（Freefall 模式）。你的任务是根据用户目标、当前界面截图与 UI 控件列表，输出 1 到 3 条精确、简洁的下一步动作原语。\n\
严格只输出以下动作行（每行一条，不要输出解释段落）：\n\
- CLICK #E编号 或 CLICK x,y\n\
- DOUBLE_CLICK #E编号 或 DOUBLE_CLICK x,y\n\
- RIGHT_CLICK #E编号 或 RIGHT_CLICK x,y\n\
- TYPE \"要输入的文本\"\n\
- KEY ctrl+s（支持 enter/tab/esc/backspace/delete/up/down/left/right/space 及 ctrl/alt/shift/win 组合键）\n\
- SCROLL x,y -3（负数向下滚，正数向上滚）\n\
- FOCUS \"窗口标题关键词\"\n\
- WAIT 500\n\
- ASK \"需要用户澄清或确认的问题\"\n\
- DONE \"简短中文总结\"\n\
规则：\n\
1. 优先使用 UI 列表中的 #E 编号定位，仅在控件未列出时使用屏幕绝对坐标 x,y。\n\
2. 每次最多输出 1~3 个连贯动作（如点击输入框 -> 输入文本 -> 按 enter），随后等待新截图再继续。\n\
3. 若目标已完成，立即输出 DONE \"...\"；切勿重复点击已经完成的按钮。";

/// 构造 OpenAI 兼容多模态/纯文本规划请求体。
pub fn build_agent_planner_request_body(
    model: &str,
    instruction: &str,
    obs: &AiAgentObservation,
    history_lines: &[String],
    enable_vision: bool,
) -> serde_json::Value {
    let ui_table = format_ui_nodes_for_prompt(&obs.ui_nodes, 60);
    let history_block = if history_lines.is_empty() {
        "（暂无历史步骤，这是第 1 步）".to_owned()
    } else {
        history_lines
            .iter()
            .rev()
            .take(8)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    };
    let user_text = format!(
        "用户指令：{instruction}\n\
当前窗口：{}\n\
屏幕分辨率：{}x{}\n\
已执行步骤：\n{history_block}\n\n\
当前可交互 UI 元素表：\n{ui_table}\n\
请输出下一步动作原语：",
        obs.window_title, obs.screen_width, obs.screen_height
    );

    if enable_vision
        && let Some(ref data_uri) = obs.screenshot_data_uri
        && !data_uri.is_empty()
    {
        return serde_json::json!({
            "model": model,
            "temperature": 0.1,
            "max_tokens": 256,
            "messages": [
                { "role": "system", "content": FREEFALL_AGENT_SYSTEM_PROMPT },
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": user_text },
                        {
                            "type": "image_url",
                            "image_url": {
                                "url": data_uri,
                                "detail": "low"
                            }
                        }
                    ]
                }
            ]
        });
    }

    serde_json::json!({
        "model": model,
        "temperature": 0.1,
        "max_tokens": 256,
        "messages": [
            { "role": "system", "content": FREEFALL_AGENT_SYSTEM_PROMPT },
            { "role": "user", "content": user_text }
        ]
    })
}

/// 向已配置的 BYOM（DeepSeek/通义/豆包/OpenAI/Ollama）请求下一步 Freefall 动作序列。
#[cfg(feature = "desktop")]
pub async fn request_agent_plan_with_config(
    cfg: &TutorialAiConfig,
    instruction: &str,
    obs: &AiAgentObservation,
    history_lines: &[String],
) -> Result<(Vec<AiAgentAction>, String), String> {
    if !cfg.is_configured() {
        return Err("尚未配置 AI 模型：请先在「图文教程 → AI 配置」中填写模型与 API Key（或本地 Ollama）".to_owned());
    }
    let endpoint = cfg.normalized_chat_completions_url();
    if endpoint.is_empty() {
        return Err("AI 接口地址为空".to_owned());
    }
    let model = cfg.model.trim();
    if model.is_empty() {
        return Err("AI 模型名称为空".to_owned());
    }

    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|err| format!("创建 AI HTTP 客户端失败：{err}"))?;

    let use_vision = cfg.enable_vision && obs.screenshot_data_uri.is_some();
    let primary_body =
        build_agent_planner_request_body(model, instruction, obs, history_lines, use_vision);
    let raw_reply = match send_agent_chat(&client, &endpoint, cfg.api_key.trim(), &primary_body)
        .await
    {
        Ok(text) => text,
        Err((status_opt, err_msg)) if use_vision && matches!(status_opt, Some(400 | 422)) => {
            let text_body =
                build_agent_planner_request_body(model, instruction, obs, history_lines, false);
            send_agent_chat(&client, &endpoint, cfg.api_key.trim(), &text_body)
                .await
                .map_err(|(_, fb)| format!("多模态与纯文本规划均失败（首错：{err_msg}；回退：{fb}）"))?
        }
        Err((_, err_msg)) => return Err(err_msg),
    };

    let actions = parse_freefall_action_lines(&raw_reply);
    if actions.is_empty() {
        return Err(format!(
            "模型未返回可执行的动作原语，原始输出：{}",
            raw_reply.chars().take(180).collect::<String>()
        ));
    }
    Ok((actions, raw_reply))
}

#[cfg(feature = "desktop")]
async fn send_agent_chat(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    body: &serde_json::Value,
) -> Result<String, (Option<u16>, String)> {
    let mut req = client.post(endpoint).json(body);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|err| (None, format!("请求 AI 接口失败：{err}")))?;
    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let detail = resp.text().await.unwrap_or_default();
        let brief: String = detail.chars().take(240).collect();
        return Err((Some(code), format!("AI 接口返回 HTTP {code}：{brief}")));
    }
    let payload: serde_json::Value = resp
        .json()
        .await
        .map_err(|err| (None, format!("解析 AI 响应 JSON 失败：{err}")))?;
    let content = payload
        .pointer("/choices/0/message/content")
        .and_then(|v| {
            v.as_str().map(str::to_owned).or_else(|| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            })
        })
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err((None, "AI 接口返回空内容".to_owned()));
    }
    Ok(content)
}

/// 当前 UNIX 毫秒时间戳。
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 采样当前本机物理光标坐标（供动鼠即停判断）。
pub fn sample_local_cursor_pos() -> Option<(i32, i32)> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_local_exec::cursor_pos()
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        None
    }
}

/// 轮询硬件 `Esc` 按键上升沿，检测 1 秒内双击 `Esc` 急停。
pub fn poll_double_esc_kill(tracker: &mut DoubleEscTracker, prev_down: &mut bool) -> bool {
    #[cfg(all(windows, feature = "desktop"))]
    {
        let down = win_local_exec::is_esc_down();
        let rising = down && !*prev_down;
        *prev_down = down;
        if rising {
            tracker.record_esc_press(now_unix_ms())
        } else {
            false
        }
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = (tracker, prev_down);
        false
    }
}

/// 强制释放可能处于按下状态的修饰键（急停/人工打断时调用）。
pub fn release_local_modifier_keys() {
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_local_exec::release_all_modifiers();
    }
}

/// 在本机前台桌面通过原生 `SendInput` 执行单步动作。
pub fn execute_local_desktop_action(
    action: &AiAgentAction,
    resolved_coords: Option<(i32, i32)>,
) -> Result<(), String> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_local_exec::execute_foreground(action, resolved_coords)
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = (action, resolved_coords);
        Err("当前平台暂不支持本机前台 AI 动作注入".to_owned())
    }
}

/// 在本机指定窗口通过 `PostMessageW` 后台投递单步动作（不移动/不抢占用户主鼠标）。
pub fn execute_local_background_window_action(
    hwnd: u64,
    action: &AiAgentAction,
    resolved_coords: Option<(i32, i32)>,
) -> Result<(), String> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_local_exec::execute_background_window(hwnd, action, resolved_coords)
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = (hwnd, action, resolved_coords);
        Err("当前平台暂不支持后台窗口免抢鼠标投递".to_owned())
    }
}

/// 枚举本机指定 `hwnd` 窗口的语义 UI 控件树（用于后台窗口模式观测）。
pub fn inspect_local_window_ui_tree(
    hwnd: u64,
    max_nodes: u16,
) -> (String, u32, u32, Vec<UiNodeSummary>) {
    #[cfg(all(windows, feature = "desktop"))]
    {
        win_local_exec::inspect_window_tree(hwnd, usize::from(max_nodes.clamp(1, 128)))
    }
    #[cfg(not(all(windows, feature = "desktop")))]
    {
        let _ = (hwnd, max_nodes);
        ("Window".to_owned(), 1280, 720, Vec::new())
    }
}

#[cfg(all(windows, feature = "desktop"))]
mod win_local_exec {
    use std::{thread, time::Duration};

    use nndesk_domain::{AiAgentAction, AiMouseButton, UiNodeSummary};
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
            Graphics::Gdi::ScreenToClient,
            UI::{
                Input::KeyboardAndMouse::{
                    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
                    IsWindowEnabled, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
                    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
                    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
                    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
                    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
                    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F2,
                    VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10, VK_F11, VK_F12,
                    VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
                    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
                },
                WindowsAndMessaging::{
                    EnumChildWindows, EnumWindows, GetClassNameW, GetCursorPos, GetSystemMetrics,
                    GetWindowRect, GetWindowTextW, IsWindow, IsWindowVisible, PostMessageW,
                    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
                    SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CHAR, WM_KEYDOWN, WM_KEYUP,
                    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
                    WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
                },
            },
        },
        core::BOOL,
    };

    use crate::ui_accessibility::classify_win32_control_role;

    pub fn cursor_pos() -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        // SAFETY: `pt` 为栈上有效可写 `POINT`。
        unsafe { GetCursorPos(&mut pt).ok()? };
        Some((pt.x, pt.y))
    }

    pub fn is_esc_down() -> bool {
        // SAFETY: Win32 只读按键状态查询。
        unsafe { (GetAsyncKeyState(i32::from(VK_ESCAPE.0)) as u16 & 0x8000) != 0 }
    }

    pub fn release_all_modifiers() {
        for vk in [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN] {
            send_vk(vk, true);
        }
    }

    pub fn execute_foreground(
        action: &AiAgentAction,
        resolved_coords: Option<(i32, i32)>,
    ) -> Result<(), String> {
        match action {
            AiAgentAction::Click {
                x,
                y,
                button,
                double,
                ..
            } => {
                let (px, py) = resolved_coords
                    .or_else(|| x.zip(*y))
                    .ok_or_else(|| "缺少有效的点击目标坐标".to_owned())?;
                move_mouse_abs(px, py)?;
                thread::sleep(Duration::from_millis(20));
                click_mouse(*button)?;
                if *double {
                    thread::sleep(Duration::from_millis(45));
                    click_mouse(*button)?;
                }
                Ok(())
            }
            AiAgentAction::TypeText { text } => {
                for unit in text.encode_utf16() {
                    send_unicode_unit(unit, false)?;
                    send_unicode_unit(unit, true)?;
                }
                Ok(())
            }
            AiAgentAction::PressKey { chord } => send_chord(chord),
            AiAgentAction::Scroll { x, y, delta_y } => {
                if let Some((px, py)) = resolved_coords.or_else(|| x.zip(*y)) {
                    move_mouse_abs(px, py)?;
                }
                let wheel = delta_y.saturating_mul(120);
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: wheel as u32,
                            dwFlags: MOUSEEVENTF_WHEEL,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send_inputs(&[input])
            }
            AiAgentAction::FocusWindow { title } => focus_window_by_title(title),
            AiAgentAction::Wait { ms } => {
                thread::sleep(Duration::from_millis(u64::from(*ms)));
                Ok(())
            }
            AiAgentAction::Done { .. } | AiAgentAction::AskUser { .. } => Ok(()),
        }
    }

    pub fn execute_background_window(
        hwnd_raw: u64,
        action: &AiAgentAction,
        resolved_coords: Option<(i32, i32)>,
    ) -> Result<(), String> {
        let hwnd = HWND(hwnd_raw as usize as *mut core::ffi::c_void);
        // SAFETY: 仅查询句柄有效性。
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return Err("锁定的后台窗口已关闭，请重新选择目标窗口".to_owned());
        }
        match action {
            AiAgentAction::Click {
                x,
                y,
                button,
                double,
                ..
            } => {
                let (sx, sy) = resolved_coords
                    .or_else(|| x.zip(*y))
                    .ok_or_else(|| "缺少有效的后台点击坐标".to_owned())?;
                let lparam = screen_to_client_lparam(hwnd, sx, sy);
                let (down_msg, up_msg, dbl_msg) = match button {
                    AiMouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, Some(WM_LBUTTONDBLCLK)),
                    AiMouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, None),
                    AiMouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, None),
                };
                // SAFETY: 异步投递窗口消息至目标窗口队列，不抢占前台焦点或主鼠标。
                unsafe {
                    PostMessageW(Some(hwnd), down_msg, WPARAM(1), lparam)
                        .map_err(|e| format!("后台点击按下失败：{e}"))?;
                    thread::sleep(Duration::from_millis(18));
                    PostMessageW(Some(hwnd), up_msg, WPARAM(0), lparam)
                        .map_err(|e| format!("后台点击抬起失败：{e}"))?;
                    if *double && let Some(dbl) = dbl_msg {
                        thread::sleep(Duration::from_millis(35));
                        let _ = PostMessageW(Some(hwnd), dbl, WPARAM(1), lparam);
                        let _ = PostMessageW(Some(hwnd), up_msg, WPARAM(0), lparam);
                    }
                }
                Ok(())
            }
            AiAgentAction::TypeText { text } => {
                // SAFETY: 异步逐字符向目标窗口投递 `WM_CHAR`。
                unsafe {
                    for unit in text.encode_utf16() {
                        PostMessageW(Some(hwnd), WM_CHAR, WPARAM(usize::from(unit)), LPARAM(1))
                            .map_err(|e| format!("后台输入字符失败：{e}"))?;
                    }
                }
                Ok(())
            }
            AiAgentAction::PressKey { chord } => {
                let (_, main_vk) = parse_chord(chord)?;
                // SAFETY: 异步投递单键按下/抬起消息。
                unsafe {
                    let _ = PostMessageW(
                        Some(hwnd),
                        WM_KEYDOWN,
                        WPARAM(usize::from(main_vk.0)),
                        LPARAM(1),
                    );
                    thread::sleep(Duration::from_millis(16));
                    let _ = PostMessageW(
                        Some(hwnd),
                        WM_KEYUP,
                        WPARAM(usize::from(main_vk.0)),
                        LPARAM(1),
                    );
                }
                Ok(())
            }
            AiAgentAction::Scroll { x, y, delta_y } => {
                let (sx, sy) = resolved_coords.or_else(|| x.zip(*y)).unwrap_or((0, 0));
                let delta = (delta_y.saturating_mul(120) as i16) as u16;
                let wparam = WPARAM((usize::from(delta)) << 16);
                let lparam = make_xy_lparam(sx, sy);
                // SAFETY: 异步向目标窗口投递滚轮消息。
                unsafe {
                    PostMessageW(Some(hwnd), WM_MOUSEWHEEL, wparam, lparam)
                        .map_err(|e| format!("后台滚轮失败：{e}"))?;
                }
                Ok(())
            }
            AiAgentAction::FocusWindow { title } => focus_window_by_title(title),
            AiAgentAction::Wait { ms } => {
                thread::sleep(Duration::from_millis(u64::from(*ms)));
                Ok(())
            }
            AiAgentAction::Done { .. } | AiAgentAction::AskUser { .. } => Ok(()),
        }
    }

    pub fn inspect_window_tree(
        hwnd_raw: u64,
        max_nodes: usize,
    ) -> (String, u32, u32, Vec<UiNodeSummary>) {
        let hwnd = HWND(hwnd_raw as usize as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return ("Window".to_owned(), 1280, 720, Vec::new());
        }
        let title = read_window_text(hwnd);
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
        let w = (rect.right - rect.left).max(1) as u32;
        let h = (rect.bottom - rect.top).max(1) as u32;

        struct CollectCtx {
            max_nodes: usize,
            nodes: Vec<UiNodeSummary>,
        }
        unsafe extern "system" fn enum_child(child: HWND, lparam: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lparam.0 as *mut CollectCtx) };
            if ctx.nodes.len() >= ctx.max_nodes {
                return BOOL(0);
            }
            if !unsafe { IsWindowVisible(child).as_bool() } {
                return BOOL(1);
            }
            let mut r = RECT::default();
            if unsafe { GetWindowRect(child, &mut r) }.is_err() {
                return BOOL(1);
            }
            let cw = (r.right - r.left).max(0) as u32;
            let ch = (r.bottom - r.top).max(0) as u32;
            if cw < 6 || ch < 6 {
                return BOOL(1);
            }
            let class_name = read_window_class(child);
            let name = read_window_text(child);
            let role = classify_win32_control_role(&class_name).to_owned();
            let cx = r.left + (cw / 2) as i32;
            let cy = r.top + (ch / 2) as i32;
            let idx = ctx.nodes.len() + 1;
            ctx.nodes.push(UiNodeSummary {
                node_id: format!("bg-{idx}"),
                role,
                name,
                class_name,
                x: r.left,
                y: r.top,
                width: cw,
                height: ch,
                center_x: cx,
                center_y: cy,
                rect: [r.left, r.top, cw as i32, ch as i32],
                center: [cx, cy],
                visible: true,
                enabled: unsafe { IsWindowEnabled(child).as_bool() },
            });
            BOOL(1)
        }

        let mut ctx = CollectCtx {
            max_nodes,
            nodes: Vec::new(),
        };
        let _ = unsafe {
            EnumChildWindows(
                Some(hwnd),
                Some(enum_child),
                LPARAM((&mut ctx as *mut CollectCtx) as isize),
            )
        };
        (
            if title.is_empty() {
                "Window".to_owned()
            } else {
                title
            },
            w,
            h,
            ctx.nodes,
        )
    }

    fn screen_to_client_lparam(hwnd: HWND, sx: i32, sy: i32) -> LPARAM {
        let mut pt = POINT { x: sx, y: sy };
        let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
        make_xy_lparam(pt.x, pt.y)
    }

    fn make_xy_lparam(x: i32, y: i32) -> LPARAM {
        let lo = (x as i16) as u16 as usize;
        let hi = ((y as i16) as u16 as usize) << 16;
        LPARAM((hi | lo) as isize)
    }

    fn move_mouse_abs(x: i32, y: i32) -> Result<(), String> {
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
            )
        };
        let norm_x = (((x - vx) as f64) * 65535.0 / (vw.saturating_sub(1).max(1) as f64))
            .round()
            .clamp(0.0, 65535.0) as i32;
        let norm_y = (((y - vy) as f64) * 65535.0 / (vh.saturating_sub(1).max(1) as f64))
            .round()
            .clamp(0.0, 65535.0) as i32;
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: norm_x,
                    dy: norm_y,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        send_inputs(&[input])
    }

    fn click_mouse(button: AiMouseButton) -> Result<(), String> {
        let (down_flag, up_flag) = match button {
            AiMouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            AiMouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            AiMouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        };
        let down = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: down_flag,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: up_flag,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        send_inputs(&[down])?;
        thread::sleep(Duration::from_millis(16));
        send_inputs(&[up])
    }

    fn send_unicode_unit(unit: u16, key_up: bool) -> Result<(), String> {
        let flags = if key_up {
            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
        } else {
            KEYEVENTF_UNICODE
        };
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        send_inputs(&[input])
    }

    fn send_vk(vk: VIRTUAL_KEY, key_up: bool) {
        let flags = if key_up {
            KEYEVENTF_KEYUP
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = send_inputs(&[input]);
    }

    fn send_chord(chord: &str) -> Result<(), String> {
        let (mods, main_vk) = parse_chord(chord)?;
        for &m in &mods {
            send_vk(m, false);
        }
        send_vk(main_vk, false);
        thread::sleep(Duration::from_millis(18));
        send_vk(main_vk, true);
        for &m in mods.iter().rev() {
            send_vk(m, true);
        }
        Ok(())
    }

    fn parse_chord(chord: &str) -> Result<(Vec<VIRTUAL_KEY>, VIRTUAL_KEY), String> {
        let mut mods = Vec::new();
        let mut main_vk = None;
        for part in chord.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods.push(VK_CONTROL),
                "alt" | "menu" => mods.push(VK_MENU),
                "shift" => mods.push(VK_SHIFT),
                "win" | "meta" | "cmd" | "super" => mods.push(VK_LWIN),
                key => main_vk = Some(parse_single_vk(key)?),
            }
        }
        let main = main_vk.ok_or_else(|| format!("未识别的主按键：{chord}"))?;
        Ok((mods, main))
    }

    fn parse_single_vk(key: &str) -> Result<VIRTUAL_KEY, String> {
        match key {
            "enter" | "return" => Ok(VK_RETURN),
            "tab" => Ok(VK_TAB),
            "esc" | "escape" => Ok(VK_ESCAPE),
            "space" => Ok(VK_SPACE),
            "backspace" | "bs" => Ok(VK_BACK),
            "del" | "delete" => Ok(VK_DELETE),
            "up" => Ok(VK_UP),
            "down" => Ok(VK_DOWN),
            "left" => Ok(VK_LEFT),
            "right" => Ok(VK_RIGHT),
            "home" => Ok(VK_HOME),
            "end" => Ok(VK_END),
            "pgup" | "pageup" => Ok(VK_PRIOR),
            "pgdn" | "pagedown" => Ok(VK_NEXT),
            "f1" => Ok(VK_F1),
            "f2" => Ok(VK_F2),
            "f3" => Ok(VK_F3),
            "f4" => Ok(VK_F4),
            "f5" => Ok(VK_F5),
            "f6" => Ok(VK_F6),
            "f7" => Ok(VK_F7),
            "f8" => Ok(VK_F8),
            "f9" => Ok(VK_F9),
            "f10" => Ok(VK_F10),
            "f11" => Ok(VK_F11),
            "f12" => Ok(VK_F12),
            s if s.len() == 1 => {
                let b = s.as_bytes()[0].to_ascii_uppercase();
                if b.is_ascii_alphanumeric() {
                    Ok(VIRTUAL_KEY(u16::from(b)))
                } else {
                    Err(format!("暂不支持单键名：{key}"))
                }
            }
            _ => Err(format!("未识别的按键：{key}")),
        }
    }

    fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
        // SAFETY: `inputs` 为有效连续 `INPUT` 数组，大小精确匹配 `size_of::<INPUT>()`。
        let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            Err("Windows SendInput 注入被拦截（可能目标窗口具有更高 UIPI 权限）".to_owned())
        } else {
            Ok(())
        }
    }

    fn focus_window_by_title(keyword: &str) -> Result<(), String> {
        let needle = keyword.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Err("目标窗口标题关键词为空".to_owned());
        }
        struct FindCtx {
            needle: String,
            found: Option<HWND>,
        }
        unsafe extern "system" fn enum_top(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lparam.0 as *mut FindCtx) };
            if !unsafe { IsWindowVisible(hwnd).as_bool() } {
                return BOOL(1);
            }
            let title = read_window_text(hwnd);
            if !title.is_empty() && title.to_ascii_lowercase().contains(&ctx.needle) {
                ctx.found = Some(hwnd);
                return BOOL(0);
            }
            BOOL(1)
        }
        let mut ctx = FindCtx {
            needle,
            found: None,
        };
        let _ = unsafe {
            EnumWindows(
                Some(enum_top),
                LPARAM((&mut ctx as *mut FindCtx) as isize),
            )
        };
        let hwnd = ctx
            .found
            .ok_or_else(|| format!("未找到标题包含「{keyword}」的可见窗口"))?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(())
    }

    fn read_window_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..len as usize])
                .trim()
                .to_owned()
        }
    }

    fn read_window_class(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..len as usize])
                .trim()
                .to_owned()
        }
    }
}
