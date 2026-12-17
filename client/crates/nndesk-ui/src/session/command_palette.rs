//! 远程会话全局模糊命令面板（Command Palette · `Ctrl+Alt+K` / `⌃⌥K`）：
//! - 借鉴 VS Code / Raycast 键盘流交互，支持中文、英文与拼音首字母多词模糊检索；
//! - 覆盖 22 项高频远控动作与「灵感工坊」演示特效（聚光灯/激光笔/点击波纹/按键弹幕/像素放大镜/光学滤镜/白板/隐私屏/终端/切屏等）；
//! - 键盘 `↑` / `↓` 选定、`Enter` 秒执行、`Esc` 或点击遮罩关闭并自动归还远端键鼠焦点。

use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, Hsla, KeyDownEvent, MouseButton, SharedString, Window,
    component::{
        Sizable as _,
        input::{Input, InputState},
    },
    div, prelude::*, px,
};
use nndesk_application::IdrReason;

use crate::{
    session::{
        RemoteSessionView,
        capabilities::{BannerTone, SessionFeature},
        stage_fx::VisualLensMode,
    },
    theme::ThemeTokens,
};

/// 命令面板可执行动作枚举。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PaletteCommandId {
    EnablePresentationBundle,
    ToggleSpotlight,
    ToggleLaserPointer,
    ToggleClickRipples,
    ToggleKeystrokeHud,
    TogglePixelLoupe,
    VisualLensNightWarm,
    VisualLensDarkDim,
    VisualLensHighContrast,
    VisualLensInkFocus,
    VisualLensStandard,
    ResetAllStageFx,
    ToggleWhiteboard,
    TogglePrivacyScreen,
    CaptureScreenshot,
    OpenFileTransfer,
    OpenRemoteTerminal,
    OpenPortForward,
    ToggleTelemetryHud,
    ToggleFullscreen,
    ToggleMiniWindow,
    NextDisplay,
    RefreshRemoteFrame,
    StartDemoTimer5m,
    StartDemoTimer15m,
    StartDemoTimer25m,
    OpenMacroDeck,
    OpenShortcutCheatsheet,
}

/// 单条命令面板静态元数据。
#[derive(Clone, Copy, Debug)]
pub struct PaletteCommandSpec {
    pub id: PaletteCommandId,
    pub category: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub keywords: &'static str,
    pub shortcut: &'static str,
}

/// 全量命令注册表（按高频演示/滤镜/工具顺序排列）。
pub const PALETTE_COMMANDS: &[PaletteCommandSpec] = &[
    PaletteCommandSpec {
        id: PaletteCommandId::EnablePresentationBundle,
        category: "特效",
        title: "一键开启「全套演示模式」",
        subtitle: "同时启用聚光灯 + 霓虹激光笔 + 点击波纹 + 按键弹幕",
        keywords: "yanshi demo presentation bundle ys qtsy show",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleSpotlight,
        category: "特效",
        title: "聚光灯演示模式（Spotlight）",
        subtitle: "柔暗四周画面，发光聚焦框实时跟随指针高亮讲解区",
        keywords: "juguang spotlight focus jgd light",
        shortcut: "Ctrl+Alt+S",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleLaserPointer,
        category: "特效",
        title: "霓虹激光笔拖尾（Laser Pointer）",
        subtitle: "电光青/流光金/熔岩橙三色发光尾迹，0.9 秒自动渐隐免清屏",
        keywords: "jiguang laser pointer trail jgb",
        shortcut: "Ctrl+Alt+L",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleClickRipples,
        category: "特效",
        title: "点击波纹涟漪特效（Click Pulse）",
        subtitle: "左键电光蓝 / 右键珊瑚橙 / 中键流光金扩散脉冲环",
        keywords: "bowen ripple click pulse dianji bw",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleKeystrokeHud,
        category: "特效",
        title: "实时按键弹幕 HUD（隐私脱敏）",
        subtitle: "底部磨砂胶囊展示快捷键组合，默认隐藏普通打字防密码泄露",
        keywords: "anjian keystroke hud danmu shortcut aj",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TogglePixelLoupe,
        category: "特效",
        title: "像素坐标放大镜准星（Pixel Loupe）",
        subtitle: "叠加高精度十字准星，实时显示远端物理坐标 (X, Y) 与缩放比",
        keywords: "xiangsu loupe pixel coord zuobiao xs",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::VisualLensNightWarm,
        category: "滤镜",
        title: "画布滤镜 · 深夜暖光护眼",
        subtitle: "柔和过滤冷蓝光，深夜远程值班与读代码更护眼",
        keywords: "huyan warm night filter lens lvjing hy",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::VisualLensDarkDim,
        category: "滤镜",
        title: "画布滤镜 · 极客暗黑调暗",
        subtitle: "降低刺眼纯白远端窗口亮度 24%，缓解视觉疲劳",
        keywords: "anhei dark dim filter lens lvjing ah",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::VisualLensHighContrast,
        category: "滤镜",
        title: "画布滤镜 · 高对比聚焦",
        subtitle: "边缘轻暗角聚焦，突出中心代码与表格区域",
        keywords: "gaoduibi contrast focus filter lens lvjing gdb",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::VisualLensInkFocus,
        category: "滤镜",
        title: "画布滤镜 · 水墨专注",
        subtitle: "冷灰低饱和专注滤镜，排查复杂日志减少干扰",
        keywords: "shuimo ink gray mono focus lvjing sm",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::VisualLensStandard,
        category: "滤镜",
        title: "还原原彩画布（关闭滤镜）",
        subtitle: "关闭当前光学滤镜，恢复零叠加原始色彩输出",
        keywords: "yuancai standard normal reset filter yc",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ResetAllStageFx,
        category: "特效",
        title: "关闭全部演示特效与滤镜",
        subtitle: "一键清空聚光灯、激光笔、波纹、弹幕、准星与滤镜",
        keywords: "guanbi clear reset fx off gb",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleWhiteboard,
        category: "协作",
        title: "屏幕白板批注",
        subtitle: "画笔 / 箭头 / 矩形 / 荧光笔同步标注远端屏幕",
        keywords: "baiban whiteboard draw annotate bb",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TogglePrivacyScreen,
        category: "安全",
        title: "隐私屏防偷窥",
        subtitle: "黑屏遮蔽远端物理显示器，防止旁人窥屏",
        keywords: "yinsi privacy curtain black ysp",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::CaptureScreenshot,
        category: "工具",
        title: "截取远端高清画面",
        subtitle: "即时捕获远端高清静态帧并保存到剪贴板",
        keywords: "jietu screenshot capture snap jt",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::OpenFileTransfer,
        category: "工具",
        title: "打开双向文件传输",
        subtitle: "高速拖拽传输文件与目录",
        keywords: "wenjian file transfer upload download wj",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::OpenRemoteTerminal,
        category: "工具",
        title: "打开远程持久化终端",
        subtitle: "后台 Shell 直连远端，不抢占桌面焦点",
        keywords: "zhongduan terminal shell cmd bash zd",
        shortcut: "Ctrl+Alt+T",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::OpenPortForward,
        category: "工具",
        title: "端口映射转发管理",
        subtitle: "将远端内网端口安全映射到本机",
        keywords: "duankou port forward tunnel dk",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleTelemetryHud,
        category: "监控",
        title: "显示 / 隐藏性能监控浮窗",
        subtitle: "查看实时帧率、RTT 延迟、丢包与 FF 数据面护航评分",
        keywords: "hud telemetry stats fps rtt ping jk",
        shortcut: "Ctrl+Alt+H",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleFullscreen,
        category: "窗口",
        title: "切换独占全屏",
        subtitle: "沉浸式全屏操控远端桌面",
        keywords: "quanping fullscreen qp",
        shortcut: "Ctrl+Alt+F",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleMiniWindow,
        category: "窗口",
        title: "切换小窗悬浮模式",
        subtitle: "紧凑置顶小窗实时监看远端状态",
        keywords: "xiaochuang mini pip float xc",
        shortcut: "Ctrl+Alt+U",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::NextDisplay,
        category: "显示",
        title: "切换下一个远端显示器",
        subtitle: "多显示器主机快速轮切目标屏幕",
        keywords: "qieping display monitor next screen qp",
        shortcut: "Ctrl+Alt+→",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::RefreshRemoteFrame,
        category: "画面",
        title: "强制刷新远端画面（请求 IDR）",
        subtitle: "弱网恢复或画面静止时主动请求关键帧",
        keywords: "shuaxin refresh idr keyframe sx",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::StartDemoTimer5m,
        category: "计时",
        title: "启动 5 分钟演示倒计时",
        subtitle: "画布左上悬浮极简倒计时胶囊，最后 60 秒琥珀金提醒",
        keywords: "daojishi timer 5 countdown demo djs",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::StartDemoTimer15m,
        category: "计时",
        title: "启动 15 分钟协助 / 讲解倒计时",
        subtitle: "适合远程带教、面试或会议限时演示",
        keywords: "daojishi timer 15 countdown djs",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::StartDemoTimer25m,
        category: "计时",
        title: "启动 25 分钟番茄钟专注计时",
        subtitle: "配合深夜暖光护眼滤镜沉浸远程写代码",
        keywords: "fanqie pomodoro timer 25 daojishi fqz",
        shortcut: "",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::OpenMacroDeck,
        category: "效率",
        title: "打开快捷宏工坊与连招录制器",
        subtitle: "8 组高频系统连招 + 实时按键录制重放（最多 16 步防卡键）",
        keywords: "hong macro deck lianzhao luzhi hm",
        shortcut: "Ctrl+Alt+J",
    },
    PaletteCommandSpec {
        id: PaletteCommandId::OpenShortcutCheatsheet,
        category: "帮助",
        title: "查看远控快捷键速查表",
        subtitle: "一屏速览全部会话、多屏与灵感工坊特效快捷键",
        keywords: "kuaijiejian shortcut help cheatsheet kjj",
        shortcut: "",
    },
];

/// 纯函数多词模糊检索：支持中文、英文与拼音首字母，按标题前缀 > 标题包含 > 关键字命中排序。
pub fn filter_palette_commands(query: &str) -> Vec<&'static PaletteCommandSpec> {
    let trimmed = query.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return PALETTE_COMMANDS.iter().collect();
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut scored: Vec<(u8, usize, &'static PaletteCommandSpec)> = Vec::new();
    for (idx, cmd) in PALETTE_COMMANDS.iter().enumerate() {
        let title_l = cmd.title.to_ascii_lowercase();
        let sub_l = cmd.subtitle.to_ascii_lowercase();
        let kw_l = cmd.keywords.to_ascii_lowercase();
        let cat_l = cmd.category.to_ascii_lowercase();
        let sc_l = cmd.shortcut.to_ascii_lowercase();

        let all_match = tokens.iter().all(|tok| {
            title_l.contains(tok)
                || sub_l.contains(tok)
                || kw_l.contains(tok)
                || cat_l.contains(tok)
                || sc_l.contains(tok)
        });
        if !all_match {
            continue;
        }
        let rank = if title_l.starts_with(&trimmed) {
            0
        } else if title_l.contains(&trimmed) {
            1
        } else if kw_l.split_whitespace().any(|k| k.starts_with(&trimmed)) {
            2
        } else {
            3
        };
        scored.push((rank, idx, cmd));
    }
    scored.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    scored.into_iter().map(|(_, _, cmd)| cmd).collect()
}

/// 命令面板会话内状态。
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected_index: usize,
    pub input: Entity<InputState>,
}

impl CommandPaletteState {
    pub fn new(window: &mut Window, cx: &mut Context<RemoteSessionView>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索命令、特效或拼音（如：聚光灯 / jgb / 护眼 / 白板 / 终端）…")
        });
        Self {
            open: false,
            query: String::new(),
            selected_index: 0,
            input,
        }
    }
}

impl RemoteSessionView {
    /// 打开或关闭会话命令面板（`Ctrl+Alt+K`）。
    pub(crate) fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.open {
            self.close_command_palette(window, cx);
        } else {
            self.close_topbar_popovers();
            if self.control_center.open {
                self.control_center.close_menu();
                self.fullscreen_hud.set_menu_open(false);
            }
            self.release_input_guard(cx);
            self.reset_os_input_hooks();
            self.command_palette.open = true;
            self.command_palette.query.clear();
            self.command_palette.selected_index = 0;
            self.command_palette.input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            self.sync_local_cursor_visibility();
            cx.notify();
        }
    }

    /// 关闭命令面板并无缝恢复远端画布键鼠捕获。
    pub(crate) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.command_palette.open {
            return;
        }
        self.command_palette.open = false;
        self.command_palette.query.clear();
        self.command_palette.selected_index = 0;
        self.restore_canvas_capture_state(window, cx);
    }

    /// 处理命令面板展开时的上下方向键、回车执行与 Esc 关闭。
    pub(crate) fn handle_command_palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.command_palette.open {
            return false;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let m = event.keystroke.modifiers;
        if m.control && m.alt && !m.shift && !m.platform && key == "k" {
            self.close_command_palette(window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return true;
        }
        let filtered = filter_palette_commands(&self.command_palette.query);
        match key.as_str() {
            "escape" | "esc" => {
                self.close_command_palette(window, cx);
                cx.stop_propagation();
                window.prevent_default();
                true
            }
            "up" | "arrowup" => {
                if !filtered.is_empty() {
                    self.command_palette.selected_index = if self.command_palette.selected_index == 0
                    {
                        filtered.len() - 1
                    } else {
                        self.command_palette.selected_index - 1
                    };
                    cx.notify();
                }
                cx.stop_propagation();
                window.prevent_default();
                true
            }
            "down" | "arrowdown" => {
                if !filtered.is_empty() {
                    self.command_palette.selected_index =
                        (self.command_palette.selected_index + 1) % filtered.len();
                    cx.notify();
                }
                cx.stop_propagation();
                window.prevent_default();
                true
            }
            "enter" | "return" => {
                if let Some(cmd) = filtered.get(self.command_palette.selected_index) {
                    let id = cmd.id;
                    self.execute_palette_command(id, window, cx);
                } else {
                    self.close_command_palette(window, cx);
                }
                cx.stop_propagation();
                window.prevent_default();
                true
            }
            _ => false,
        }
    }

    /// 执行单条命令面板指令，并在完成后关闭面板恢复远端焦点。
    pub(crate) fn execute_palette_command(
        &mut self,
        id: PaletteCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_command_palette(window, cx);
        match id {
            PaletteCommandId::EnablePresentationBundle => {
                self.stage_fx.spotlight_enabled = true;
                self.stage_fx.laser_enabled = true;
                self.stage_fx.click_ripples_enabled = true;
                self.stage_fx.keystroke_hud_enabled = true;
                self.show_banner_with_tone(
                    BannerTone::Success,
                    "已一键开启「全套演示模式」：聚光灯 + 激光笔 + 点击波纹 + 按键弹幕",
                    cx,
                );
            }
            PaletteCommandId::ToggleSpotlight => self.toggle_stage_spotlight(cx),
            PaletteCommandId::ToggleLaserPointer => self.toggle_stage_laser(cx),
            PaletteCommandId::ToggleClickRipples => {
                self.stage_fx.click_ripples_enabled = !self.stage_fx.click_ripples_enabled;
                self.show_banner_note(
                    if self.stage_fx.click_ripples_enabled {
                        "已开启点击波纹涟漪特效（左蓝 / 右橙 / 中金）"
                    } else {
                        "已关闭点击波纹涟漪特效"
                    },
                    cx,
                );
            }
            PaletteCommandId::ToggleKeystrokeHud => {
                self.stage_fx.keystroke_hud_enabled = !self.stage_fx.keystroke_hud_enabled;
                self.show_banner_note(
                    if self.stage_fx.keystroke_hud_enabled {
                        "已开启实时按键弹幕 HUD（已启用密码防泄露脱敏，仅显示组合键与功能键）"
                    } else {
                        "已关闭实时按键弹幕 HUD"
                    },
                    cx,
                );
            }
            PaletteCommandId::TogglePixelLoupe => {
                self.stage_fx.pixel_loupe_enabled = !self.stage_fx.pixel_loupe_enabled;
                self.show_banner_note(
                    if self.stage_fx.pixel_loupe_enabled {
                        "已开启像素坐标放大镜准星"
                    } else {
                        "已关闭像素坐标放大镜准星"
                    },
                    cx,
                );
            }
            PaletteCommandId::VisualLensNightWarm => {
                self.set_visual_lens_mode(VisualLensMode::NightWarm, cx);
            }
            PaletteCommandId::VisualLensDarkDim => {
                self.set_visual_lens_mode(VisualLensMode::DarkDim, cx);
            }
            PaletteCommandId::VisualLensHighContrast => {
                self.set_visual_lens_mode(VisualLensMode::HighContrast, cx);
            }
            PaletteCommandId::VisualLensInkFocus => {
                self.set_visual_lens_mode(VisualLensMode::InkFocus, cx);
            }
            PaletteCommandId::VisualLensStandard => {
                self.set_visual_lens_mode(VisualLensMode::Standard, cx);
            }
            PaletteCommandId::ResetAllStageFx => {
                self.stage_fx.reset_all();
                self.show_banner_note("已关闭全部演示特效与画布滤镜", cx);
            }
            PaletteCommandId::ToggleWhiteboard => {
                let next = !self.whiteboard.enabled;
                let ev = self.whiteboard.set_enabled(next);
                let _ = self.bridge.send_whiteboard_event(ev);
                self.show_banner_note(
                    if next {
                        "已开启屏幕白板批注模式"
                    } else {
                        "已关闭屏幕白板批注"
                    },
                    cx,
                );
            }
            PaletteCommandId::TogglePrivacyScreen => {
                self.toggle_privacy_screen(cx);
            }
            PaletteCommandId::CaptureScreenshot => match self.bridge.capture_screenshot() {
                Ok(msg) => self.show_banner_with_tone(BannerTone::Success, msg, cx),
                Err(err) => self.show_error_banner(err, cx),
            },
            PaletteCommandId::OpenFileTransfer => match self.bridge.open_file_transfer() {
                Ok(()) => {
                    self.reset_os_input_hooks();
                    self.show_banner_note("已打开文件传输窗口", cx);
                }
                Err(err) => self.show_error_banner(err, cx),
            },
            PaletteCommandId::OpenRemoteTerminal => {
                if self.feature_capability(SessionFeature::RemoteTerminal).enabled {
                    self.open_remote_terminal_window(Some(window), cx);
                } else {
                    self.show_banner_with_tone(BannerTone::Info, "当前被控端暂不支持远程终端", cx);
                }
            }
            PaletteCommandId::OpenPortForward => {
                self.open_session_port_forward_modal(window, cx);
            }
            PaletteCommandId::ToggleTelemetryHud => self.toggle_telemetry_hud(cx),
            PaletteCommandId::ToggleFullscreen => self.toggle_fullscreen(window, cx),
            PaletteCommandId::ToggleMiniWindow => self.toggle_mini_window_mode(window, cx),
            PaletteCommandId::NextDisplay => self.switch_next_display(cx),
            PaletteCommandId::RefreshRemoteFrame => {
                let _ = self.bridge.request_idr(IdrReason::ManualRefresh);
                self.show_banner_note("已向远端请求立即刷新画面关键帧", cx);
            }
            PaletteCommandId::StartDemoTimer5m => self.start_demo_timer(5, cx),
            PaletteCommandId::StartDemoTimer15m => self.start_demo_timer(15, cx),
            PaletteCommandId::StartDemoTimer25m => self.start_demo_timer(25, cx),
            PaletteCommandId::OpenMacroDeck => self.toggle_macro_deck(window, cx),
            PaletteCommandId::OpenShortcutCheatsheet => {
                self.release_input_guard(cx);
                self.reset_os_input_hooks();
                self.shortcut_cheatsheet_open = true;
                self.sync_local_cursor_visibility();
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_stage_spotlight(&mut self, cx: &mut Context<Self>) {
        self.stage_fx.spotlight_enabled = !self.stage_fx.spotlight_enabled;
        self.show_banner_note(
            if self.stage_fx.spotlight_enabled {
                "已开启聚光灯演示模式（Ctrl+Alt+S 关闭，右上悬浮条可切换窗口大小）"
            } else {
                "已关闭聚光灯演示模式"
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn toggle_stage_laser(&mut self, cx: &mut Context<Self>) {
        self.stage_fx.laser_enabled = !self.stage_fx.laser_enabled;
        if !self.stage_fx.laser_enabled {
            self.stage_fx.laser_trail.clear();
        }
        self.show_banner_note(
            if self.stage_fx.laser_enabled {
                "已开启霓虹激光笔拖尾（Ctrl+Alt+L 关闭，右上悬浮条可一键换色）"
            } else {
                "已关闭霓虹激光笔"
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn set_visual_lens_mode(&mut self, mode: VisualLensMode, cx: &mut Context<Self>) {
        self.stage_fx.visual_lens = mode;
        self.show_banner_note(
            format!("画布光学滤镜已切换：{}（{}）", mode.short_label(), mode.description()),
            cx,
        );
        cx.notify();
    }

    fn is_palette_command_active(&self, id: PaletteCommandId) -> bool {
        match id {
            PaletteCommandId::ToggleSpotlight => self.stage_fx.spotlight_enabled,
            PaletteCommandId::ToggleLaserPointer => self.stage_fx.laser_enabled,
            PaletteCommandId::ToggleClickRipples => self.stage_fx.click_ripples_enabled,
            PaletteCommandId::ToggleKeystrokeHud => self.stage_fx.keystroke_hud_enabled,
            PaletteCommandId::TogglePixelLoupe => self.stage_fx.pixel_loupe_enabled,
            PaletteCommandId::VisualLensNightWarm => {
                self.stage_fx.visual_lens == VisualLensMode::NightWarm
            }
            PaletteCommandId::VisualLensDarkDim => {
                self.stage_fx.visual_lens == VisualLensMode::DarkDim
            }
            PaletteCommandId::VisualLensHighContrast => {
                self.stage_fx.visual_lens == VisualLensMode::HighContrast
            }
            PaletteCommandId::VisualLensInkFocus => {
                self.stage_fx.visual_lens == VisualLensMode::InkFocus
            }
            PaletteCommandId::ToggleWhiteboard => self.whiteboard.enabled,
            PaletteCommandId::TogglePrivacyScreen => self.control_ack.privacy_screen_enabled,
            PaletteCommandId::ToggleTelemetryHud => self.hud_visible,
            PaletteCommandId::ToggleMiniWindow => self.mini_window_mode,
            _ => false,
        }
    }
}

/// 渲染居中毛玻璃风格全局命令面板。
pub(crate) fn render_command_palette(
    view: &RemoteSessionView,
    theme: ThemeTokens,
    cx: &mut Context<RemoteSessionView>,
) -> AnyElement {
    let filtered = filter_palette_commands(&view.command_palette.query);
    let selected = view
        .command_palette
        .selected_index
        .min(filtered.len().saturating_sub(1));

    let mut list = div()
        .id("command-palette-list")
        .flex()
        .flex_col()
        .gap(px(3.0))
        .max_h(px(360.0))
        .overflow_y_scroll()
        .p(px(6.0));

    if filtered.is_empty() {
        list = list.child(
            div()
                .px(px(14.0))
                .py(px(24.0))
                .text_size(theme.text_sm)
                .text_color(theme.muted)
                .child("未找到匹配的命令，试试输入「聚光灯」「激光笔」「护眼」「白板」「终端」"),
        );
    } else {
        for (idx, cmd) in filtered.iter().enumerate() {
            let is_sel = idx == selected;
            let is_active = view.is_palette_command_active(cmd.id);
            let cmd_id = cmd.id;
            list = list.child(
                div()
                    .id(("cmd-palette-item", idx))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(if is_sel {
                        theme.accent_soft
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(|s| s.bg(theme.hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            view.execute_palette_command(cmd_id, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(theme.surface_subtle)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted)
                                    .child(cmd.category),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(theme.text_sm)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.foreground)
                                                    .child(cmd.title),
                                            )
                                            .when(is_active, |row| {
                                                row.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(999.0))
                                                        .bg(theme.success_pill_bg)
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.primary_foreground)
                                                        .child("已开启"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.muted)
                                            .child(cmd.subtitle),
                                    ),
                            ),
                    )
                    .when(!cmd.shortcut.is_empty(), |row| {
                        row.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(theme.surface_subtle)
                                .border_1()
                                .border_color(theme.border)
                                .text_size(px(10.0))
                                .text_color(theme.muted)
                                .child(cmd.shortcut),
                        )
                    }),
            );
        }
    }

    div()
        .id("command-palette-backdrop")
        .absolute()
        .inset_0()
        .bg(Hsla {
            h: 0.62,
            s: 0.30,
            l: 0.04,
            a: 0.42,
        })
        .flex()
        .justify_center()
        .items_start()
        .pt(px(64.0))
        .px(px(16.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, window, cx| {
                view.close_command_palette(window, cx);
                cx.stop_propagation();
            }),
        )
        .on_key_down(cx.listener(|view, ev, window, cx| {
            let _ = view.handle_command_palette_key(ev, window, cx);
        }))
        .child(
            div()
                .id("command-palette-card")
                .w(px(540.0))
                .max_w_full()
                .rounded(px(14.0))
                .bg(theme.popup_surface)
                .border_1()
                .border_color(theme.border_strong)
                .shadow_lg()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(10.0))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(theme.text_sm)
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("⌘K"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&view.command_palette.input).small()),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.muted)
                                .child("↑↓ 选择 · Enter 执行 · Esc 关闭"),
                        ),
                )
                .child(list)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.surface_subtle)
                        .text_size(px(10.0))
                        .text_color(theme.muted)
                        .child(SharedString::from(format!(
                            "FullDesk 灵感工坊命令面板 · 共 {} 项可用指令",
                            filtered.len()
                        )))
                        .child("快捷键 Ctrl+Alt+K"),
                ),
        )
        .into_any_element()
}
