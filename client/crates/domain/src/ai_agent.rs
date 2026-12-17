//! 原生桌面 + 远控通吃 AI 控屏助手（Freefall 形态）纯领域模型：
//! - Freefall 风格流式逐行动作原语 DSL（支持 `#E1..#En` UIA 语义锚点 + 像素坐标双定位）；
//! - 硬编码本地代码级高危动作安全闸门（付款/删除/发送/破坏性命令/敏感快捷键强制人工确认）；
//! - Dry-Run 演练预览、Live 实时操作、BackgroundWindow 后台免抢鼠标三态模式；
//! - 双击 `Esc` 1 秒急停判定纯状态机。
//!
//! 本模块严格保持零 I/O、零网络、零平台依赖，满足 `xtask architecture` 领域层边界。

use serde::{Deserialize, Serialize};

use crate::UiNodeSummary;

/// 默认最大单轮自主执行步数，防止死循环与失控 Token 消耗。
pub const DEFAULT_AI_AGENT_MAX_STEPS: u8 = 8;
/// 单轮允许配置的最大步数上限。
pub const MAX_AI_AGENT_STEPS: u8 = 20;
/// 双击 `Esc` 急停时间窗口（毫秒）。
pub const DOUBLE_ESC_KILL_WINDOW_MS: u64 = 1000;

/// AI 控屏助手执行模式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum AiAgentExecMode {
    /// 演练预览模式（默认）：解析并可视化标出准备点击的落点与元素，不实际注入任何键鼠。
    #[default]
    DryRun,
    /// 实时执行模式：在本地或远端会话中真实执行点击、输入与滚轮（仍受高危闸门、动鼠即停、双击 Esc 保护）。
    Live,
    /// 后台窗口模式：仅向锁定目标窗口投递输入，不抢占用户主鼠标（仅本地窗口支持）。
    BackgroundWindow,
}

impl AiAgentExecMode {
    pub const ALL: [Self; 3] = [Self::DryRun, Self::Live, Self::BackgroundWindow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::DryRun => "演练预览",
            Self::Live => "实时操作",
            Self::BackgroundWindow => "后台免抢鼠",
        }
    }

    pub const fn short_hint(self) -> &'static str {
        match self {
            Self::DryRun => "仅标注计划落点与动作，不执行真实点击",
            Self::Live => "真实执行操作，受高危确认闸门与动鼠即停保护",
            Self::BackgroundWindow => "锁定本机指定应用窗口后台执行，不抢主鼠标",
        }
    }
}

/// AI 控屏助手作用目标（本机桌面 / 已连接远端设备 / 本机后台窗口）。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum AiAgentTargetScope {
    #[default]
    LocalDesktop,
    RemoteDevice {
        device_id: String,
        device_name: String,
    },
    BackgroundWindow {
        hwnd: u64,
        title: String,
    },
}

impl AiAgentTargetScope {
    pub fn display_label(&self) -> String {
        match self {
            Self::LocalDesktop => "本机桌面".to_owned(),
            Self::RemoteDevice { device_name, .. } => format!("远控 · {device_name}"),
            Self::BackgroundWindow { title, .. } => format!("后台窗口 · {title}"),
        }
    }
}

/// 鼠标按键类型。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum AiMouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// Freefall 风格流式单步动作原语。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AiAgentAction {
    Click {
        x: Option<i32>,
        y: Option<i32>,
        element_id: Option<String>,
        button: AiMouseButton,
        double: bool,
    },
    TypeText {
        text: String,
    },
    PressKey {
        chord: String,
    },
    Scroll {
        x: Option<i32>,
        y: Option<i32>,
        delta_y: i32,
    },
    FocusWindow {
        title: String,
    },
    Wait {
        ms: u32,
    },
    Done {
        summary: String,
    },
    AskUser {
        question: String,
    },
}

impl AiAgentAction {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Click {
                button: AiMouseButton::Right,
                ..
            } => "右键点击",
            Self::Click { double: true, .. } => "双击",
            Self::Click { .. } => "点击",
            Self::TypeText { .. } => "输入文本",
            Self::PressKey { .. } => "按键/快捷键",
            Self::Scroll { .. } => "滚轮滚动",
            Self::FocusWindow { .. } => "切换窗口",
            Self::Wait { .. } => "等待",
            Self::Done { .. } => "完成任务",
            Self::AskUser { .. } => "请求确认",
        }
    }

    pub fn human_summary(&self, resolved_label: Option<&str>) -> String {
        match self {
            Self::Click {
                x,
                y,
                element_id,
                button,
                double,
            } => {
                let verb = if *double {
                    "双击"
                } else if *button == AiMouseButton::Right {
                    "右键"
                } else {
                    "点击"
                };
                if let Some(label) = resolved_label.filter(|s| !s.trim().is_empty()) {
                    if let (Some(px), Some(py)) = (x, y) {
                        return format!("{verb}「{label}」({px}, {py})");
                    }
                    return format!("{verb}「{label}」");
                }
                if let Some(id) = element_id {
                    return format!("{verb} 元素 {id}");
                }
                format!(
                    "{verb} ({}, {})",
                    x.unwrap_or_default(),
                    y.unwrap_or_default()
                )
            }
            Self::TypeText { text } => {
                let preview: String = text.chars().take(48).collect();
                if text.chars().count() > 48 {
                    format!("输入「{preview}…」")
                } else {
                    format!("输入「{preview}」")
                }
            }
            Self::PressKey { chord } => format!("按下快捷键 {chord}"),
            Self::Scroll { delta_y, .. } => {
                if *delta_y < 0 {
                    format!("向下滚动 {} 格", delta_y.unsigned_abs())
                } else {
                    format!("向上滚动 {delta_y} 格")
                }
            }
            Self::FocusWindow { title } => format!("切换至窗口「{title}」"),
            Self::Wait { ms } => format!("等待 {ms}ms"),
            Self::Done { summary } => format!("完成：{summary}"),
            Self::AskUser { question } => format!("询问用户：{question}"),
        }
    }
}

/// 硬编码本地安全闸门判定等级。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SafetyRiskLevel {
    Safe,
    ConfirmRequired { reason: String },
    Blocked { reason: String },
}

impl SafetyRiskLevel {
    pub fn is_safe(&self) -> bool {
        matches!(self, Self::Safe)
    }
}

/// 代码级硬编码高危动作安全闸门：不依赖大模型自觉，在本地代码层强拦截敏感操作。
pub fn evaluate_action_safety(
    action: &AiAgentAction,
    element_label: Option<&str>,
    active_window_title: Option<&str>,
) -> SafetyRiskLevel {
    let label_lower = element_label.unwrap_or_default().to_ascii_lowercase();
    let label_raw = element_label.unwrap_or_default();
    let win_lower = active_window_title.unwrap_or_default().to_ascii_lowercase();
    let win_raw = active_window_title.unwrap_or_default();

    match action {
        AiAgentAction::Done { .. } | AiAgentAction::Wait { .. } | AiAgentAction::AskUser { .. } => {
            SafetyRiskLevel::Safe
        }
        AiAgentAction::TypeText { text } => {
            let lower = text.to_ascii_lowercase();
            const BLOCKED_CMD_PATTERNS: &[&str] = &[
                "rm -rf /",
                "rm -rf ~",
                "format c:",
                "rd /s /q c:\\",
                "del /f /s /q c:\\",
                "mkfs.",
                "dd if=",
            ];
            for pat in BLOCKED_CMD_PATTERNS {
                if lower.contains(pat) {
                    return SafetyRiskLevel::Blocked {
                        reason: format!("检测到极高危破坏性命令模式「{pat}」，已由本地安全闸门直接拦截"),
                    };
                }
            }
            const CONFIRM_CMD_PATTERNS: &[&str] = &[
                "rm -rf",
                "remove-item -recurse",
                "del /s",
                "drop table",
                "drop database",
                "shutdown ",
                "restart-computer",
                "net user",
                "reg delete",
            ];
            for pat in CONFIRM_CMD_PATTERNS {
                if lower.contains(pat) {
                    return SafetyRiskLevel::ConfirmRequired {
                        reason: format!("输入内容包含敏感系统/删除指令「{pat}」，需人工确认"),
                    };
                }
            }
            if contains_any(&label_lower, label_raw, CREDENTIAL_KEYWORDS_EN, CREDENTIAL_KEYWORDS_ZH) {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: "目标输入框疑似密码或安全凭据字段，需人工确认".to_owned(),
                };
            }
            SafetyRiskLevel::Safe
        }
        AiAgentAction::PressKey { chord } => {
            let norm = normalize_key_chord(chord);
            if matches!(
                norm.as_str(),
                "alt+f4" | "ctrl+alt+del" | "ctrl+alt+delete" | "shift+delete" | "shift+del" | "win+l"
            ) {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: format!("快捷键「{chord}」可能关闭程序、永久删除或锁屏，需人工确认"),
                };
            }
            if (norm == "enter" || norm == "ctrl+enter")
                && contains_any(&win_lower, win_raw, CHAT_OR_PAY_WINDOW_EN, CHAT_OR_PAY_WINDOW_ZH)
            {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: format!(
                        "当前窗口「{}」疑似聊天/邮件/支付界面，按 {chord} 可能立即发送或提交，需人工确认",
                        active_window_title.unwrap_or("未知窗口")
                    ),
                };
            }
            SafetyRiskLevel::Safe
        }
        AiAgentAction::Click { .. } => {
            if contains_any(&label_lower, label_raw, PAYMENT_KEYWORDS_EN, PAYMENT_KEYWORDS_ZH) {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: format!("目标控件「{label_raw}」涉及支付/转账/下单，需人工确认"),
                };
            }
            if contains_any(&label_lower, label_raw, DELETE_KEYWORDS_EN, DELETE_KEYWORDS_ZH) {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: format!("目标控件「{label_raw}」涉及删除/清空/卸载，需人工确认"),
                };
            }
            if contains_any(&label_lower, label_raw, SEND_KEYWORDS_EN, SEND_KEYWORDS_ZH) {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: format!("目标控件「{label_raw}」涉及对外发送/发布/提交，需人工确认"),
                };
            }
            if contains_any(&label_lower, label_raw, POWER_KEYWORDS_EN, POWER_KEYWORDS_ZH) {
                return SafetyRiskLevel::ConfirmRequired {
                    reason: format!("目标控件「{label_raw}」涉及关机/重启/注销，需人工确认"),
                };
            }
            SafetyRiskLevel::Safe
        }
        AiAgentAction::Scroll { .. } | AiAgentAction::FocusWindow { .. } => SafetyRiskLevel::Safe,
    }
}

const PAYMENT_KEYWORDS_EN: &[&str] = &[
    "pay",
    "payment",
    "purchase",
    "checkout",
    "buy now",
    "place order",
    "transfer",
    "wire",
    "confirm order",
];
const PAYMENT_KEYWORDS_ZH: &[&str] = &[
    "支付",
    "付款",
    "立即支付",
    "确认支付",
    "转账",
    "下单",
    "立即购买",
    "结算",
    "提现",
];
const DELETE_KEYWORDS_EN: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "uninstall",
    "purge",
    "empty trash",
    "format",
    "destroy",
];
const DELETE_KEYWORDS_ZH: &[&str] = &[
    "删除",
    "永久删除",
    "清空",
    "卸载",
    "格式化",
    "销毁",
    "清除全部",
];
const SEND_KEYWORDS_EN: &[&str] = &[
    "send",
    "publish",
    "broadcast",
    "reply all",
    "post comment",
    "submit order",
];
const SEND_KEYWORDS_ZH: &[&str] = &["发送", "群发", "发布", "推送", "立即提交"];
const POWER_KEYWORDS_EN: &[&str] = &["shut down", "shutdown", "restart", "reboot", "sign out"];
const POWER_KEYWORDS_ZH: &[&str] = &["关机", "重启", "重新启动", "注销"];
const CREDENTIAL_KEYWORDS_EN: &[&str] = &["password", "passcode", "secret", "otp", "2fa", "token"];
const CREDENTIAL_KEYWORDS_ZH: &[&str] = &["密码", "口令", "验证码", "支付密码", "私钥"];
const CHAT_OR_PAY_WINDOW_EN: &[&str] = &[
    "wechat",
    "slack",
    "telegram",
    "discord",
    "outlook",
    "mail",
    "alipay",
    "paypal",
    "checkout",
];
const CHAT_OR_PAY_WINDOW_ZH: &[&str] = &[
    "微信",
    "企业微信",
    "钉钉",
    "飞书",
    "邮箱",
    "支付宝",
    "收银台",
    "转账",
];

fn contains_any(lower: &str, raw: &str, en: &[&str], zh: &[&str]) -> bool {
    en.iter().any(|kw| lower.contains(kw)) || zh.iter().any(|kw| raw.contains(kw))
}

fn normalize_key_chord(chord: &str) -> String {
    chord
        .trim()
        .to_ascii_lowercase()
        .replace(' ', "")
        .replace("control+", "ctrl+")
        .replace("command+", "win+")
        .replace("meta+", "win+")
        .replace("return", "enter")
}

/// 解析 Freefall 风格流式逐行动作原语（同时兼容 Markdown 代码块与 JSON 数组降级格式）。
pub fn parse_freefall_action_lines(raw: &str) -> Vec<AiAgentAction> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. 优先尝试标准逐行 DSL
    let mut actions = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with("```")
            || line.starts_with("//")
            || (line.starts_with('#') && !line.starts_with("#E"))
        {
            continue;
        }
        // 允许模型输出序号前缀如 `1. CLICK #E3`
        let clean = strip_list_prefix(line);
        if let Some(action) = parse_single_dsl_line(clean) {
            actions.push(action);
        }
    }
    if !actions.is_empty() {
        return actions;
    }

    // 2. JSON 兜底（兼容偏好 JSON 输出的模型）
    if let Some(json_slice) = extract_json_block(trimmed)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(json_slice)
    {
        if let Some(arr) = val.get("actions").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(a) = parse_single_dsl_line(s)
                {
                    actions.push(a);
                }
            }
        } else if let Some(s) = val.get("action").and_then(|v| v.as_str())
            && let Some(a) = parse_single_dsl_line(s)
        {
            actions.push(a);
        }
    }
    actions
}

fn strip_list_prefix(line: &str) -> &str {
    let s = line.trim_start_matches(['-', '*', '•']).trim_start();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < bytes.len() && (bytes[i] == b'.' || bytes[i] == b')') {
        s[i + 1..].trim_start()
    } else {
        s
    }
}

fn parse_single_dsl_line(line: &str) -> Option<AiAgentAction> {
    let mut parts = line.splitn(2, char::is_whitespace);
    let cmd = parts.next()?.trim().to_ascii_uppercase();
    let arg = parts.next().unwrap_or("").trim();

    match cmd.as_str() {
        "CLICK" | "DOUBLE_CLICK" | "RIGHT_CLICK" | "MIDDLE_CLICK" => {
            let (button, double) = match cmd.as_str() {
                "DOUBLE_CLICK" => (AiMouseButton::Left, true),
                "RIGHT_CLICK" => (AiMouseButton::Right, false),
                "MIDDLE_CLICK" => (AiMouseButton::Middle, false),
                _ => (AiMouseButton::Left, false),
            };
            let first_token = arg.split_whitespace().next().unwrap_or("");
            if first_token.starts_with("#E") || first_token.starts_with("#e") {
                return Some(AiAgentAction::Click {
                    x: None,
                    y: None,
                    element_id: Some(first_token.to_ascii_uppercase()),
                    button,
                    double,
                });
            }
            if let Some((x, y)) = parse_coord_pair(arg) {
                return Some(AiAgentAction::Click {
                    x: Some(x),
                    y: Some(y),
                    element_id: None,
                    button,
                    double,
                });
            }
            None
        }
        "TYPE" | "INPUT" => {
            let text = unquote_arg(arg);
            if text.is_empty() {
                None
            } else {
                Some(AiAgentAction::TypeText { text })
            }
        }
        "KEY" | "HOTKEY" | "PRESS" => {
            let chord = unquote_arg(arg);
            if chord.is_empty() {
                None
            } else {
                Some(AiAgentAction::PressKey { chord })
            }
        }
        "SCROLL" => {
            let tokens: Vec<&str> = arg.split_whitespace().collect();
            match tokens.as_slice() {
                [delta] => delta.parse::<i32>().ok().map(|d| AiAgentAction::Scroll {
                    x: None,
                    y: None,
                    delta_y: d.clamp(-20, 20),
                }),
                [xy, delta] => {
                    let (x, y) = parse_coord_pair(xy)?;
                    let d = delta.parse::<i32>().ok()?;
                    Some(AiAgentAction::Scroll {
                        x: Some(x),
                        y: Some(y),
                        delta_y: d.clamp(-20, 20),
                    })
                }
                [xs, ys, delta] => {
                    let x = xs.trim_end_matches(',').parse::<i32>().ok()?;
                    let y = ys.trim_end_matches(',').parse::<i32>().ok()?;
                    let d = delta.parse::<i32>().ok()?;
                    Some(AiAgentAction::Scroll {
                        x: Some(x),
                        y: Some(y),
                        delta_y: d.clamp(-20, 20),
                    })
                }
                _ => None,
            }
        }
        "FOCUS" | "WINDOW" => {
            let title = unquote_arg(arg);
            if title.is_empty() {
                None
            } else {
                Some(AiAgentAction::FocusWindow { title })
            }
        }
        "WAIT" | "SLEEP" => {
            let ms = arg
                .split_whitespace()
                .next()
                .and_then(|s| s.trim_end_matches("ms").parse::<u32>().ok())
                .unwrap_or(500)
                .clamp(50, 5000);
            Some(AiAgentAction::Wait { ms })
        }
        "DONE" | "FINISH" => Some(AiAgentAction::Done {
            summary: {
                let s = unquote_arg(arg);
                if s.is_empty() {
                    "操作已完成".to_owned()
                } else {
                    s
                }
            },
        }),
        "ASK" | "CONFIRM" => Some(AiAgentAction::AskUser {
            question: {
                let s = unquote_arg(arg);
                if s.is_empty() {
                    "请确认下一步操作".to_owned()
                } else {
                    s
                }
            },
        }),
        _ => None,
    }
}

fn parse_coord_pair(raw: &str) -> Option<(i32, i32)> {
    let cleaned = raw
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .replace('，', ",");
    if let Some((a, b)) = cleaned.split_once(',') {
        let x = a.trim().parse::<i32>().ok()?;
        let y = b
            .split_whitespace()
            .next()?
            .trim_end_matches(')')
            .parse::<i32>()
            .ok()?;
        return Some((x, y));
    }
    let mut nums = cleaned.split_whitespace();
    let x = nums.next()?.parse::<i32>().ok()?;
    let y = nums.next()?.parse::<i32>().ok()?;
    Some((x, y))
}

fn unquote_arg(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\n", "\n")
            .replace("\\\\", "\\")
    } else {
        s.to_owned()
    }
}

fn extract_json_block(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (end >= start).then_some(&raw[start..=end])
}

/// 将动作中的 `#E1..#En` 语义锚点或像素坐标解析为实际屏幕坐标与可读元素名。
pub fn resolve_action_target(
    action: &AiAgentAction,
    nodes: &[UiNodeSummary],
) -> Option<(i32, i32, Option<String>)> {
    match action {
        AiAgentAction::Click {
            x, y, element_id, ..
        } => {
            if let Some(eid) = element_id {
                if let Some(idx_str) = eid.strip_prefix("#E").or_else(|| eid.strip_prefix("#e"))
                    && let Ok(one_based) = idx_str.parse::<usize>()
                    && one_based >= 1
                    && let Some(node) = nodes.get(one_based - 1)
                {
                    let label = format_node_label(node);
                    return Some((node.center_x, node.center_y, Some(label)));
                }
                if let Some(node) = nodes.iter().find(|n| n.node_id == *eid) {
                    let label = format_node_label(node);
                    return Some((node.center_x, node.center_y, Some(label)));
                }
            }
            if let (Some(px), Some(py)) = (x, y) {
                // 反查命中的 UIA 控件名，供安全闸门与演练标注使用
                let hit_label = find_deepest_node_at(*px, *py, nodes).map(format_node_label);
                return Some((*px, *py, hit_label));
            }
            None
        }
        AiAgentAction::Scroll { x, y, .. } => match (x, y) {
            (Some(px), Some(py)) => Some((*px, *py, None)),
            _ => None,
        },
        _ => None,
    }
}

fn find_deepest_node_at(x: i32, y: i32, nodes: &[UiNodeSummary]) -> Option<&UiNodeSummary> {
    nodes
        .iter()
        .filter(|n| {
            n.visible
                && n.width > 0
                && n.height > 0
                && x >= n.x
                && x <= n.x.saturating_add(n.width as i32)
                && y >= n.y
                && y <= n.y.saturating_add(n.height as i32)
        })
        .min_by_key(|n| u64::from(n.width).saturating_mul(u64::from(n.height)))
}

fn format_node_label(node: &UiNodeSummary) -> String {
    if node.name.trim().is_empty() {
        node.role.clone()
    } else {
        format!("{} ({})", node.name.trim(), node.role)
    }
}

/// 将 UI 节点列表格式化为紧凑 Set-of-Mark 元素索引表（`#E1`..`#En`），节省大模型 Token。
pub fn format_ui_nodes_for_prompt(nodes: &[UiNodeSummary], max_items: usize) -> String {
    if nodes.is_empty() {
        return "（当前窗口未检出可交互 UIA 子控件，请结合截图坐标定位）".to_owned();
    }
    let mut out = String::new();
    for (i, n) in nodes.iter().take(max_items).enumerate() {
        let idx = i + 1;
        let name = if n.name.trim().is_empty() {
            "-"
        } else {
            n.name.trim()
        };
        out.push_str(&format!(
            "#E{idx} [{}] \"{}\" center=({},{}) rect=({},{},{}x{})\n",
            n.role, name, n.center_x, n.center_y, n.x, n.y, n.width, n.height
        ));
    }
    out
}

/// 双击 `Esc` 急停判定纯状态机（1 秒内连续两次按下 `Esc` 返回 `true`）。
#[derive(Clone, Debug, Default)]
pub struct DoubleEscTracker {
    last_press_ms: Option<u64>,
}

impl DoubleEscTracker {
    pub fn new() -> Self {
        Self {
            last_press_ms: None,
        }
    }

    pub fn record_esc_press(&mut self, now_ms: u64) -> bool {
        let triggered = self
            .last_press_ms
            .is_some_and(|prev| now_ms.saturating_sub(prev) <= DOUBLE_ESC_KILL_WINDOW_MS);
        if triggered {
            self.last_press_ms = None;
            true
        } else {
            self.last_press_ms = Some(now_ms);
            false
        }
    }

    pub fn reset(&mut self) {
        self.last_press_ms = None;
    }
}

/// AI 控屏助手会话运行阶段。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum AiAgentPhase {
    #[default]
    Idle,
    Observing,
    Planning,
    AwaitingConfirm,
    Executing,
    Completed,
    PausedByHuman,
    Stopped,
    Failed,
}

impl AiAgentPhase {
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Observing | Self::Planning | Self::AwaitingConfirm | Self::Executing
        )
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "就绪",
            Self::Observing => "观察屏幕与 UI 树",
            Self::Planning => "AI 规划动作中",
            Self::AwaitingConfirm => "等待人工高危确认",
            Self::Executing => "执行动作中",
            Self::Completed => "任务已完成",
            Self::PausedByHuman => "已触发人工急停",
            Self::Stopped => "已停止",
            Self::Failed => "执行失败",
        }
    }
}

/// 单步动作记录状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AiAgentStepStatus {
    Planned,
    DryRunPreview,
    AwaitingConfirm,
    Executed,
    Rejected,
    Blocked,
    Failed,
}

/// 单步执行轨迹记录。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AiAgentStepRecord {
    pub step_index: u32,
    pub action_summary: String,
    pub detail: String,
    pub status: AiAgentStepStatus,
    pub risk_note: Option<String>,
    pub preview_coords: Option<(i32, i32)>,
    pub element_label: Option<String>,
    pub timestamp_ms: u64,
}

/// 高危动作人工确认请求载荷。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AiAgentPendingConfirm {
    pub confirm_id: String,
    pub action_summary: String,
    pub reason: String,
    pub preview_coords: Option<(i32, i32)>,
    pub element_label: Option<String>,
}

/// Dry-Run 演练落点可视化标记。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AiAgentDryRunMarker {
    pub x: i32,
    pub y: i32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub label: String,
    pub action_kind: String,
}

/// 启动 AI 控屏任务的请求载荷。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AiAgentRunRequest {
    pub instruction: String,
    pub exec_mode: AiAgentExecMode,
    pub target_scope: AiAgentTargetScope,
    pub max_steps: u8,
    /// 是否在 AI 执行过程中同步录制图文步骤截图与跟鼠 MP4 教程。
    #[serde(default)]
    pub record_tutorial: bool,
}

/// AI 控屏助手实时状态快照（供 UI 悬浮指令条与会话叠加层渲染）。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct AiAgentSessionSnapshot {
    pub phase: AiAgentPhase,
    pub exec_mode: AiAgentExecMode,
    pub target_scope: AiAgentTargetScope,
    pub instruction: String,
    pub active_model_label: String,
    pub model_configured: bool,
    pub steps: Vec<AiAgentStepRecord>,
    pub pending_confirm: Option<AiAgentPendingConfirm>,
    pub last_dry_run_marker: Option<AiAgentDryRunMarker>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub max_steps: u8,
    pub human_paused: bool,
    /// 当前是否开启了「边做边录图文 + MP4 教程」开关。
    #[serde(default)]
    pub record_tutorial: bool,
    /// 最近一次 AI 边做边录自动生成的图文教程 ID（便于一键跳转编辑/导出）。
    #[serde(default)]
    pub last_recorded_tutorial_id: Option<uuid::Uuid>,
}
