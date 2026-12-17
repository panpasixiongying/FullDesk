//! nnDesk 主控制台窗口视图：负责左侧导航、极简设备详情、三段式远程协助、账号同步、6 分页设置与文件传输抽屉编排。
//!
//! 默认尺寸 `980 × 640`（最小 `780 × 520`），精确对齐 `design.md` §2.1 布局，所有色值仅取自 `ThemeTokens`。
//!
//! @author kongweiguang

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use gpui_kit::{
    Context, Entity, FocusHandle, Subscription, Window,
    component::{
        input::{InputEvent, InputState},
        select::SelectState,
    },
    prelude::*,
};
use nndesk_application::ports::{
    storage::{AppSettings, ThemePreference},
    system::PlatformPermissionState,
    transport::DiscoveredLanPeer,
};
use nndesk_domain::{Device, DeviceId, TransferId};

use crate::{
    bridge::{
        AccountSessionSnapshot, IncomingControllerSession, LocalNodeStatus,
        PeripheralDriverSnapshot, PortForwardRuleView, TransferProgressItem, UiAppBridge,
        UiExtraPreferences, UpdateStatusSnapshot,
    },
    theme::apply_theme_preference,
};

pub mod account_view;
pub mod actions;
mod actions_diagnostics;
mod actions_settings;
pub mod ai_agent_panel;
pub mod ai_mcp_bar;
mod connection_surface;
pub use actions_settings::relay_policy_matches_url;
pub mod controlled_view;
pub mod device_detail;
pub mod device_grid;
pub mod device_hero;
pub mod file_drawer;
mod modals;
pub mod port_forward_drawer;
pub mod quick_apps;
mod quick_apps_actions;
mod quick_apps_icons;
mod quick_apps_manage;
mod quick_apps_picker;
mod quick_apps_state;
pub mod quick_assist;
mod quick_assist_lan;
pub mod quick_assist_local;
mod render;
pub mod screen_wall;
mod settings_about;
pub mod settings_drivers;
mod settings_drivers_actions;
mod settings_drivers_view;
pub(crate) mod settings_enterprise_cards;
pub mod settings_hw_codec;
mod settings_tabs;
mod settings_update;
mod settings_uu_engine;
pub mod settings_view;
pub mod sidebar;
pub mod titlebar;
pub mod transport_center;
mod tutorial_annotation_canvas;
pub mod tutorial_studio;
mod tutorial_studio_panels;
mod tutorial_studio_timeline;
pub mod update_panel;

/// 主控制台当前激活的目标页签或设备。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsoleNav {
    Device(DeviceId),
    BeingControlled,
    QuickAssist,
    ScreenWall,
    TransportCenter,
    TutorialStudio,
    Account,
    Settings,
}

/// 账号页正在执行的后台请求分类，精确驱动对应按钮的加载文案与禁用态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum AccountBusyState {
    #[default]
    Idle,
    Submitting,
    Syncing,
    SigningOut,
}

impl AccountBusyState {
    /// 判断当前是否有任意账号网络请求在途。
    pub(crate) const fn is_busy(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// 控制台底部轻提示条语义级别，不阻塞操作也不引起正文重排。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoticeKind {
    Info,
    Success,
    Error,
}

/// 控制台非破坏性轻反馈消息载体，带单调代次防止旧定时器提前清空新提示。
#[derive(Clone, Debug)]
pub struct ConsoleNotice {
    pub generation: u64,
    pub kind: NoticeKind,
    pub text: String,
}

/// 主控制台窗口根视图，面向 `UiAppBridge` 契约维护设备列表、账号状态、草稿与浮层状态。
pub struct MainConsoleView {
    pub(crate) bridge: Arc<dyn UiAppBridge>,
    /// [FORK-SEAM:console-fork-state] Fork 页面专属子状态挂载点。
    pub(crate) fork: crate::fork::ForkConsoleState,
    pub(crate) node_status: LocalNodeStatus,
    pub(crate) permission_state: PlatformPermissionState,
    pub(crate) share_ticket: String,
    pub(crate) temporary_pin: String,
    pub(crate) devices: Vec<Device>,
    pub(crate) active_session_counts: HashMap<DeviceId, usize>,
    pub(crate) lan_peers: Vec<DiscoveredLanPeer>,
    pub(crate) incoming_controllers: Vec<IncomingControllerSession>,
    pub(crate) controlled_view_dismissed: bool,
    pub(crate) transfers: Vec<TransferProgressItem>,
    pub(crate) port_forward_rules: Vec<PortForwardRuleView>,
    pub(crate) account_snapshot: AccountSessionSnapshot,
    pub(crate) update_status: UpdateStatusSnapshot,
    pub(crate) update_panel: update_panel::UpdatePanelUiState,
    pub(crate) host_service_status: crate::bridge::HostServiceStatusSnapshot,
    pub(crate) host_service_busy: Option<bool>,
    pub(crate) hardware_codec_status: crate::bridge::HardwareCodecStatusSnapshot,
    pub(crate) hardware_codec_reprobe_busy: bool,
    pub(crate) peripheral_drivers: PeripheralDriverSnapshot,
    pub(crate) peripheral_driver_busy: Option<settings_drivers::DriverBusyState>,
    pub(crate) display_driver_select: Entity<SelectState<Vec<settings_drivers::DriverSelectItem>>>,
    pub(crate) audio_driver_select: Entity<SelectState<Vec<settings_drivers::DriverSelectItem>>>,
    pub(crate) driver_selects_dirty: bool,
    pub(crate) pending_driver_silent_refresh: bool,
    pub(crate) driver_silent_refresh_in_flight: bool,
    pub(crate) driver_snapshot_generation: u64,
    pub(crate) account_register_mode: bool,
    pub(crate) account_busy: AccountBusyState,
    pub(crate) account_error: Option<String>,
    pub(crate) account_username_input: Entity<InputState>,
    pub(crate) account_password_input: Entity<InputState>,
    pub(crate) settings_draft: AppSettings,
    pub(crate) settings_committed_revision: u64,
    pub(crate) settings_ui_sync_dirty: bool,
    pub(crate) settings_save_error: Option<String>,
    pub(crate) settings_status_note: Option<String>,
    pub(crate) settings_tab: settings_view::SettingsTab,
    pub(crate) ui_prefs: UiExtraPreferences,
    pub(crate) server_url_input: Entity<InputState>,
    pub(crate) server_probe_busy: bool,
    pub(crate) server_probe_note: Option<(bool, String)>,
    pub(crate) probed_relay_url: Option<String>,
    pub(crate) probed_relay_quic_port: Option<u16>,
    pub(crate) relay_switch_busy: bool,
    pub(crate) unattended_password_input: Entity<InputState>,
    pub(crate) team_groups: Vec<crate::bridge::TeamGroupView>,
    pub(crate) team_group_name_input: Entity<InputState>,
    pub(crate) team_groups_busy: bool,
    pub(crate) audit_report: crate::bridge::SessionAuditReport,
    pub(crate) ai_agent_panel_open: bool,
    pub(crate) ai_agent_polling: bool,
    pub(crate) ai_agent_input: Entity<InputState>,
    pub(crate) active_nav: ConsoleNav,
    pub(crate) last_non_settings_nav: ConsoleNav,
    pub(crate) screen_wall_mode: screen_wall::ScreenWallGridMode,
    pub(crate) screen_wall_online_only: bool,
    pub(crate) screen_wall_page: usize,
    pub(crate) screen_wall_thumbs: HashMap<DeviceId, (u64, Arc<gpui_kit::Image>)>,
    pub(crate) my_devices_expanded: bool,
    pub(crate) pin_visible: bool,
    pub(crate) pin_refresh_busy: bool,
    pub(crate) recent_assist_targets: Vec<String>,
    pub(crate) hidden_finished_transfers: HashSet<TransferId>,
    pub(crate) device_menu_open: bool,
    pub(crate) more_actions_open: bool,
    pub(crate) active_modal: Option<modals::ConsoleModal>,
    pub(crate) rename_device_input: Entity<InputState>,
    pub(crate) rename_error: Option<String>,
    pub(crate) quick_app_name_input: Entity<InputState>,
    pub(crate) quick_app_path_input: Entity<InputState>,
    quick_app_search: Entity<InputState>,
    app_modal_focus: FocusHandle,
    app_modal_end: FocusHandle,
    app_return_focus: Option<FocusHandle>,
    picker: quick_apps_state::Picker,
    picker_scroll: gpui_kit::UniformListScrollHandle,
    app_generation: u64,
    app_icons: quick_apps_icons::AppIcons,
    tab_pending: Option<(DeviceId, nndesk_domain::QuickAppLaunchMode)>,
    pub(crate) file_drawer_open: bool,
    pub(crate) file_drawer_device_id: Option<DeviceId>,
    pub(crate) file_upload_busy: bool,
    pub(crate) confirming_cancel_transfer: Option<TransferId>,
    pub(crate) session_launching_for: Option<DeviceId>,
    pub(crate) file_transfer_opening_for: Option<DeviceId>,
    pub(crate) terminal_opening_for: Option<DeviceId>,
    pub(crate) port_forward_drawer_device_id: Option<DeviceId>,
    pub(crate) port_forward_busy: bool,
    pub(crate) pf_rule_name_input: Entity<InputState>,
    pub(crate) pf_local_port_input: Entity<InputState>,
    pub(crate) pf_remote_host_input: Entity<InputState>,
    pub(crate) pf_remote_port_input: Entity<InputState>,
    pub(crate) port_forward_error: Option<String>,
    pub(crate) assist_target_input: Entity<InputState>,
    pub(crate) assist_credential_input: Entity<InputState>,
    pub(crate) assist_preset: quick_assist::AssistPreset,
    pub(crate) assist_error: Option<String>,
    pub(crate) custom_relay_input: Entity<InputState>,
    pub(crate) editing_custom_relay: bool,
    pub(crate) faketcp_server_input: Entity<InputState>,
    pub(crate) faketcp_sni_input: Entity<InputState>,
    pub(crate) faketcp_psk_input: Entity<InputState>,
    pub(crate) dev_log_sink_input: Entity<InputState>,
    pub(crate) dev_log_token_input: Entity<InputState>,
    pub(crate) dev_log_test_busy: bool,
    pub(crate) dev_log_panel_expanded: bool,
    pub(crate) carrier_handoff_busy: bool,
    pub(crate) link_diag: crate::link_diagnostics_panel::LinkDiagViewState,
    pub(crate) link_diag_has_remote: bool,
    pub(crate) notice: Option<ConsoleNotice>,
    pub(crate) notice_generation: u64,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) pending_root_focus: bool,
    _appearance_sub: Subscription,
    _input_subs: Vec<Subscription>,
}

impl MainConsoleView {
    /// Fork 控制台子状态访问入口；骨架期即保证挂载点已接入主控制台。
    pub fn fork_state(&self) -> &crate::fork::ForkConsoleState {
        &self.fork
    }

    /// 创建主控制台视图并应用初始三态外观偏好，自动聚焦根焦点句柄并监听系统外观变更与输入框事件。
    pub fn new(bridge: Arc<dyn UiAppBridge>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        window.focus(&focus_handle, cx);
        let node_status = bridge.local_node_status();
        let permission_state = bridge.platform_permission_state();
        let share_ticket = bridge.local_share_ticket();
        let temporary_pin = bridge.local_temporary_pin();
        let devices = bridge.devices();
        let lan_peers = bridge.discovered_lan_peers();
        let incoming_controllers = bridge.incoming_controllers();
        let transfers = bridge.transfers();
        let port_forward_rules = bridge.port_forward_rules();
        let settings = bridge.settings();
        let account_snapshot = bridge.account_snapshot();
        let update_status = bridge.update_status();
        let host_service_status = bridge.host_service_status();
        let hardware_codec_status = bridge.hardware_codec_status();
        let initial_fault_notice = settings_hw_codec::startup_driver_fault_notice_text(
            &hardware_codec_status,
        )
        .map(|text| ConsoleNotice {
            generation: 1,
            kind: NoticeKind::Info,
            text,
        });
        let initial_notice_gen = u64::from(initial_fault_notice.is_some());
        let peripheral_drivers = bridge.peripheral_driver_snapshot();
        let ui_prefs = bridge.ui_preferences();
        crate::theme::ui_surface::set_active_brand_icon_style(ui_prefs.brand_icon_style);
        let committed_revision = settings.revision;

        apply_theme_preference(
            settings.theme,
            settings.reduce_motion,
            window.appearance(),
            cx,
        );

        let fallback_nav = devices
            .first()
            .map(|device| ConsoleNav::Device(device.id))
            .unwrap_or(ConsoleNav::QuickAssist);
        let initial_nav = if !incoming_controllers.is_empty() {
            ConsoleNav::BeingControlled
        } else {
            fallback_nav
        };

        let (assist_target_input, assist_credential_input, assist_subs) =
            quick_assist::init_assist_inputs(window, cx);

        let account_username_input = cx.new(|cx| InputState::new(window, cx).placeholder("用户名"));
        let account_password_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("密码").masked(true));
        let account_pwd_sub = cx.subscribe_in(
            &account_password_input,
            window,
            |view, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    account_view::submit_account_auth(view, window, cx);
                }
            },
        );

        let initial_server_url = if !ui_prefs.server_url.is_empty() {
            ui_prefs.server_url.clone()
        } else {
            account_snapshot.server_url.clone()
        };
        let server_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://nndesk.example.com 或 192.168.1.10:8787")
                .default_value(initial_server_url)
        });
        let unattended_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 6 位以上固定无人值守密码")
                .masked(true)
        });

        let editing_custom_relay = matches!(
            settings.relay_policy,
            nndesk_application::ports::transport::RelayPolicy::Custom(_)
        );
        let custom_relay_default = match &settings.relay_policy {
            nndesk_application::ports::transport::RelayPolicy::Custom(urls) => urls.join(", "),
            _ => String::new(),
        };
        let custom_relay_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://relay.example.com（多个地址以逗号分隔）")
                .default_value(custom_relay_default)
        });
        let faketcp_server_default = settings.uu_engine.fake_tcp.server_addr.clone();
        let faketcp_sni_default = if settings.uu_engine.fake_tcp.sni.trim().is_empty() {
            "www.microsoft.com".to_owned()
        } else {
            settings.uu_engine.fake_tcp.sni.clone()
        };
        let faketcp_psk_default = settings.uu_engine.fake_tcp.psk.clone();
        let faketcp_server_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如 203.0.113.10:443（留空为本地预演）")
                .default_value(faketcp_server_default)
        });
        let faketcp_sni_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("www.microsoft.com")
                .default_value(faketcp_sni_default)
        });
        let faketcp_psk_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("与服务端 --faketcp-psk 一致")
                .masked(true)
                .default_value(faketcp_psk_default)
        });
        let dev_log_sink_default = settings.fork.dev_log_sink_addr.clone();
        let dev_log_sink_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如 192.0.2.10:19888 或 http://log.example.com:19889")
                .default_value(dev_log_sink_default)
        });
        let dev_log_token_default = settings.fork.dev_log_token.clone();
        let dev_log_token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("可选鉴权 Token（与服务端 NNDESK_LOG_TOKEN 一致，留空免密）")
                .masked(true)
                .default_value(dev_log_token_default)
        });
        let team_group_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入团队分组名称（如：研发运维组）")
        });
        // [FORK-SEAM:console-fork-state] 统一初始化全部 Fork 子状态（图文教程/打码标注/AI 模型配置）
        let fork = crate::fork::ForkConsoleState::new(window, cx);
        let ai_agent_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("说一句你想让 AI 做的事（支持本机与远端设备，回车即执行/演练）…")
        });
        let audit_report = bridge.inspect_session_audit_log();

        let rename_device_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新的设备显示名称"));
        let quick_app_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：VS Code / Edge"));
        let quick_app_path_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(r"C:\Program Files\... 或 msedge.exe")
        });
        let quick_app_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索应用…"));
        let quick_app_sub = cx.subscribe_in(
            &quick_app_search,
            window,
            |view, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && matches!(
                        view.active_modal,
                        Some(modals::ConsoleModal::QuickAppPicker { .. })
                    )
                {
                    view.picker.filter(&input.read(cx).value());
                    view.picker_scroll
                        .scroll_to_item(0, gpui_kit::ScrollStrategy::Top);
                    cx.notify();
                }
            },
        );
        let actions_diagnostics::ConsolePortForwardInputs {
            rule_name: pf_rule_name_input,
            local_port: pf_local_port_input,
            remote_host: pf_remote_host_input,
            remote_port: pf_remote_port_input,
            subs: pf_subs,
        } = actions_diagnostics::init_port_forward_inputs(window, cx);
        let rename_sub = cx.subscribe_in(
            &rename_device_input,
            window,
            |view, _, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    match view.active_modal {
                        Some(modals::ConsoleModal::RenameDevice { device_id }) => {
                            view.submit_rename_device(device_id, cx);
                        }
                        Some(modals::ConsoleModal::RenameLocalDevice) => {
                            view.submit_rename_local_device(cx);
                        }
                        _ => {}
                    }
                }
            },
        );
        let ai_agent_sub = cx.subscribe_in(
            &ai_agent_input,
            window,
            |view, _, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && view.ai_agent_panel_open {
                    ai_agent_panel::submit_current_ai_instruction(view, cx);
                }
            },
        );
        let mut input_subs = vec![account_pwd_sub, rename_sub, quick_app_sub, ai_agent_sub];
        input_subs.extend(assist_subs);
        input_subs.extend(pf_subs);

        let (display_driver_select, audio_driver_select, driver_select_subs) =
            settings_drivers_actions::init_driver_select_controls(
                &peripheral_drivers,
                &ui_prefs,
                window,
                cx,
            );
        input_subs.extend(driver_select_subs);

        let appearance_sub = cx.observe_window_appearance(window, |view, window, cx| {
            if view.settings_draft.theme == ThemePreference::System {
                apply_theme_preference(
                    ThemePreference::System,
                    view.settings_draft.reduce_motion,
                    window.appearance(),
                    cx,
                );
                cx.notify();
            }
        });

        let active_session_counts = devices
            .iter()
            .map(|d| (d.id, bridge.active_session_count(&d.id)))
            .collect();
        let dev_log_panel_expanded = settings.fork.dev_log_enabled;
        let recent_assist_targets = bridge.recent_assist_targets();
        let update_panel =
            update_panel::UpdatePanelUiState::from_initial_snapshot(&update_status, false);

        Self {
            bridge,
            fork,
            node_status,
            permission_state,
            share_ticket,
            temporary_pin,
            devices,
            active_session_counts,
            lan_peers,
            incoming_controllers,
            controlled_view_dismissed: false,
            transfers,
            port_forward_rules,
            account_snapshot,
            update_status,
            update_panel,
            host_service_status,
            host_service_busy: None,
            hardware_codec_status,
            hardware_codec_reprobe_busy: false,
            peripheral_drivers,
            peripheral_driver_busy: None,
            display_driver_select,
            audio_driver_select,
            driver_selects_dirty: false,
            pending_driver_silent_refresh: false,
            driver_silent_refresh_in_flight: false,
            driver_snapshot_generation: 0,
            account_register_mode: false,
            account_busy: AccountBusyState::Idle,
            account_error: None,
            account_username_input,
            account_password_input,
            settings_draft: settings,
            settings_committed_revision: committed_revision,
            settings_ui_sync_dirty: false,
            settings_save_error: None,
            settings_status_note: None,
            settings_tab: settings_view::SettingsTab::General,
            ui_prefs,
            server_url_input,
            server_probe_busy: false,
            server_probe_note: None,
            probed_relay_url: None,
            probed_relay_quic_port: None,
            relay_switch_busy: false,
            unattended_password_input,
            team_groups: Vec::new(),
            team_group_name_input,
            team_groups_busy: false,
            audit_report,
            ai_agent_panel_open: false,
            ai_agent_polling: false,
            ai_agent_input,
            active_nav: initial_nav,
            last_non_settings_nav: fallback_nav,
            screen_wall_mode: screen_wall::ScreenWallGridMode::Grid2x2,
            screen_wall_online_only: false,
            screen_wall_page: 0,
            screen_wall_thumbs: HashMap::new(),
            my_devices_expanded: true,
            pin_visible: false,
            pin_refresh_busy: false,
            recent_assist_targets,
            hidden_finished_transfers: HashSet::new(),
            device_menu_open: false,
            more_actions_open: false,
            active_modal: None,
            rename_device_input,
            rename_error: None,
            quick_app_name_input,
            quick_app_path_input,
            quick_app_search,
            app_modal_focus: cx.focus_handle().tab_stop(false),
            app_modal_end: cx.focus_handle().tab_stop(false),
            app_return_focus: None,
            picker: Default::default(),
            picker_scroll: Default::default(),
            app_generation: 0,
            app_icons: Default::default(),
            tab_pending: None,
            file_drawer_open: false,
            file_drawer_device_id: None,
            file_upload_busy: false,
            confirming_cancel_transfer: None,
            session_launching_for: None,
            file_transfer_opening_for: None,
            terminal_opening_for: None,
            port_forward_drawer_device_id: None,
            port_forward_busy: false,
            pf_rule_name_input,
            pf_local_port_input,
            pf_remote_host_input,
            pf_remote_port_input,
            port_forward_error: None,
            assist_target_input,
            assist_credential_input,
            assist_preset: quick_assist::AssistPreset::Default,
            assist_error: None,
            custom_relay_input,
            editing_custom_relay,
            faketcp_server_input,
            faketcp_sni_input,
            faketcp_psk_input,
            dev_log_sink_input,
            dev_log_token_input,
            dev_log_test_busy: false,
            dev_log_panel_expanded,
            carrier_handoff_busy: false,
            link_diag: crate::link_diagnostics_panel::LinkDiagViewState::default(),
            link_diag_has_remote: false,
            notice: initial_fault_notice,
            notice_generation: initial_notice_gen,
            focus_handle,
            pending_root_focus: false,
            _appearance_sub: appearance_sub,
            _input_subs: input_subs,
        }
    }
}
