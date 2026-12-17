//! 无头被控端已授权 Plane 0 控制消息副作用分派器（`session_control` 子模块）。
//!
//! 拆离自 `session_control.rs` 以与桌面被控端 `host_control_dispatch.rs` 架构对称，并保持单文件 `<500` 行。
//!
//! @author kongweiguang

use std::sync::{Arc, atomic::AtomicU64, atomic::Ordering};

use nndesk_application::{ControlMessage, ports::transport::PeerTransport};
use nndesk_domain::AccessMode;
use nndesk_protocol::SystemControlKind;
use nndesk_transport::IrohPeerTransport;

use super::{ControlContext, enqueue_system_control_ack, guard_ops::HostLatestClipboardWriter};
use crate::{
    host_ext_handlers::{
        WebRtcOfferDeps, spawn_list_apps_catalog_v2_op, spawn_mobile_viewport_fit_op,
    },
    session_control_os::{
        spawn_bounded_system_ack_op, spawn_list_display_modes_op, spawn_list_installed_apps_op,
        spawn_privacy_mode_op, spawn_set_display_mode_op, spawn_set_display_scale_op,
    },
    session_media_reconfig::{
        spawn_hardware_codec_toggle_op, spawn_hot_profile_update_op, spawn_mic_passthrough_op,
        spawn_rebind_virtual_mic_op, spawn_subscribe_display_op, spawn_unsubscribe_display_op,
        spawn_voice_intercom_op,
    },
    shared_peer::SharedPeerTransport,
};

static LAST_THUMBNAIL_CAPTURE_MS: AtomicU64 = AtomicU64::new(0);
static LAST_REMOTE_UI_TREE_MS: AtomicU64 = AtomicU64::new(0);

/// 进程级最小间隔令牌：限制只读请求触发全屏 GDI 截图 / UI 树枚举的频率，避免对端刷请求拖垮被控端。
fn accept_rate_limited(slot: &AtomicU64, min_interval_ms: u64) -> bool {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev = slot.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < min_interval_ms {
        return false;
    }
    slot.compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
}

/// 判断对端是否声明 Fork Stream 能力位，决定响应走 `0x80` 流还是旧控制帧。
fn peer_supports_fork_stream(ctx: &ControlContext) -> bool {
    ctx.orchestrator
        .peer_capabilities_ext(ctx.session_id)
        .is_some_and(|ext| ext.feature_bits & nndesk_protocol::FEAT_FORK_STREAM != 0)
}

/// 优先通过 Fork Stream 发送可迁移响应；失败或对端不支持时回退旧控制通道。
async fn send_feature_response(
    peer: &Arc<IrohPeerTransport>,
    slot: &crate::host_ext_handlers::WebRtcSessionSlot,
    use_fork: bool,
    message: ControlMessage,
) {
    if use_fork
        && let Some(fork_message) = nndesk_protocol::ForkMessage::from_control(&message)
        && let Ok(frame) = fork_message.to_frame()
        && peer.send_fork_stream_frame(&frame).await.is_ok()
    {
        return;
    }
    let _ = slot.send_control_prefer_p2p(peer, &message).await;
}

/// 执行经 `HostSessionOrchestrator` 鉴权通过后的宿主机媒体、剪贴板、系统控制与拓扑副作用。
/// 应用质量和窗口命令不得复用桌面媒体管线，仅共享剪贴板处理。
pub(super) fn dispatch_authorized_control_side_effects(
    ctx: &Arc<ControlContext>,
    clip_writer: Option<&HostLatestClipboardWriter>,
    msg: ControlMessage,
) {
    if let ControlMessage::GetAppIcons { paths } = msg {
        crate::session_pumps::app::icons(
            ctx.peer.clone(),
            ctx.system_control.clone(),
            paths,
            ctx.cancel.clone(),
            ctx.webrtc_slot.clone(),
        );
        return;
    }
    if ctx.peer.connection_purpose()
        == nndesk_application::ports::transport::ConnectionPurpose::StandaloneApp
        && !matches!(
            msg,
            ControlMessage::ClipboardUpdate(_) | ControlMessage::ClipboardVirtualFilesOffer { .. }
        )
    {
        if let ControlMessage::UpdateProfile(profile) = &msg
            && profile.validate().is_ok()
        {
            ctx.clipboard_sync_enabled
                .store(profile.clipboard_sync, Ordering::SeqCst);
            ctx.clip_gate.set_enabled(profile.clipboard_sync);
            if !profile.clipboard_sync {
                ctx.virtual_clip_shelf.clear_and_withdraw();
                ctx.file_guard.clear_clipboard_offered_files();
                ctx.vclip_mount.withdraw();
            }
        }
        if let Some(app) = &ctx.app {
            app.submit(msg);
        }
        return;
    }
    if ctx.peer.route_p2p_control(&msg) {
        return;
    }
    match msg {
        ControlMessage::RequestIdr { display_id, .. } => {
            let hit_sub = ctx.subordinate_runners.request_idr_for(display_id);
            let active_id = ctx.orchestrator.active_display_id(ctx.session_id);
            if (!hit_sub || active_id == Some(display_id))
                && let Some(runner) = ctx
                    .media_runner
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
            {
                runner.request_idr();
            }
        }
        ControlMessage::UpdateProfile(profile) if !ctx.video_free && profile.validate().is_ok() => {
            if !profile.clipboard_sync {
                // 关闭剪贴板同步的会话不得继续持有剪贴板归属，否则同对端其它会话永远无法同步。
                ctx.orchestrator.release_clipboard_owner_if(ctx.session_id);
            }
            spawn_hot_profile_update_op(Arc::clone(ctx), profile);
        }
        ControlMessage::SwitchDisplay { display_id } if !ctx.video_free => {
            let c_switch = Arc::clone(ctx);
            tokio::spawn(async move {
                c_switch
                    .subordinate_runners
                    .unsubscribe_display(display_id)
                    .await;
                if let Some(runner) = c_switch
                    .media_runner
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_ref()
                {
                    let _ = runner.switch_display(display_id);
                    runner.request_idr();
                }
            });
        }
        ControlMessage::SubscribeDisplay {
            display_id,
            profile,
        } if !ctx.video_free => {
            spawn_subscribe_display_op(Arc::clone(ctx), display_id, profile);
        }
        ControlMessage::UnsubscribeDisplay { display_id } => {
            spawn_unsubscribe_display_op(Arc::clone(ctx), display_id);
        }
        ControlMessage::SetRestoreHostAudio {
            restore_on_disconnect,
        } if ctx.granted_mode == AccessMode::FullControl => {
            ctx.control_state
                .restore_host_audio_on_disconnect
                .store(restore_on_disconnect, Ordering::SeqCst);
        }
        ControlMessage::SelectAudioOutputDevice { device_id }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            *ctx.selected_output_device
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = device_id;
            ctx.audio_notify.notify_waiters();
        }
        ControlMessage::SelectAudioInputDevice { device_id }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            *ctx.selected_input_device
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = device_id.clone();
            if ctx.mic_passthrough_enabled.load(Ordering::SeqCst)
                && !ctx.voice_intercom_enabled.load(Ordering::SeqCst)
            {
                spawn_rebind_virtual_mic_op(Arc::clone(ctx), device_id);
            }
        }
        ControlMessage::SetHardwareCodec { enabled } if !ctx.video_free => {
            spawn_hardware_codec_toggle_op(Arc::clone(ctx), enabled);
        }
        ControlMessage::SetMicPassthrough { enabled }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            spawn_mic_passthrough_op(Arc::clone(ctx), enabled);
        }
        ControlMessage::SetVoiceIntercom { enabled }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            spawn_voice_intercom_op(Arc::clone(ctx), enabled);
        }
        ControlMessage::ClipboardUpdate(payload)
            if ctx.granted_mode == AccessMode::FullControl
                && ctx.clipboard_sync_enabled.load(Ordering::SeqCst)
                && ctx.orchestrator.owns_clipboard_sync(ctx.session_id) =>
        {
            let (kind, bytes_len) = match &payload {
                nndesk_protocol::ClipboardPayload::Text(t) => ("text", t.len()),
                nndesk_protocol::ClipboardPayload::ImagePng(b) => ("image_png", b.len()),
            };
            ctx.vclip_mount.withdraw();
            // 远端覆写了本机剪贴板：作废旧出站摘要，使本地重新复制回原内容能再次发送。
            ctx.clipboard_outbound.invalidate();
            if let Some(writer) = clip_writer {
                tracing::info!(session_id = %ctx.session_id, kind, bytes_len, "被控端收到主控端剪贴板载荷，提交写入队列");
                writer.submit(payload);
            } else {
                tracing::warn!(session_id = %ctx.session_id, kind, bytes_len, "被控端收到剪贴板载荷但写入器未就绪");
            }
        }
        ControlMessage::ClipboardVirtualFilesOffer {
            offer_id,
            withdrawn,
            entries,
            ..
        } if ctx.granted_mode == AccessMode::FullControl
            && ctx.clipboard_sync_enabled.load(Ordering::SeqCst)
            && ctx.orchestrator.owns_clipboard_sync(ctx.session_id)
            && (ctx.app.is_none()
                || ctx
                    .orchestrator
                    .peer_capabilities_ext(ctx.session_id)
                    .is_some_and(|caps| {
                        caps.supports(nndesk_protocol::FEAT_BIDIR_VIRTUAL_FILE_TREE)
                    })) =>
        {
            if withdrawn || entries.is_empty() {
                ctx.vclip_mount.withdraw();
            } else {
                let transport: Arc<dyn PeerTransport> =
                    Arc::new(SharedPeerTransport::new(Arc::clone(&ctx.peer)));
                ctx.vclip_mount.mount_tree_offer(
                    &tokio::runtime::Handle::current(),
                    transport,
                    offer_id,
                    entries,
                );
            }
        }
        ControlMessage::PowerAction(action) if ctx.granted_mode == AccessMode::FullControl => {
            let control = Arc::clone(&ctx.system_control);
            spawn_bounded_system_ack_op(
                Arc::clone(ctx),
                SystemControlKind::PowerAction(action),
                "执行远端电源或安全控制动作",
                |_| {},
                move || control.execute_power_action(action),
            );
        }
        ControlMessage::LockRemoteInput { locked }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            let control = Arc::clone(&ctx.system_control);
            spawn_bounded_system_ack_op(
                Arc::clone(ctx),
                SystemControlKind::LockRemoteInput,
                "切换远端物理键鼠锁定状态",
                move |state| state.input_locked_active.store(locked, Ordering::SeqCst),
                move || control.set_input_locked(locked),
            );
        }
        ControlMessage::PrivacyScreen { enabled }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            let control = Arc::clone(&ctx.system_control);
            spawn_bounded_system_ack_op(
                Arc::clone(ctx),
                SystemControlKind::PrivacyScreen,
                "切换远端隐私黑屏",
                move |state| state.privacy_screen_active.store(enabled, Ordering::SeqCst),
                move || control.set_privacy_screen(enabled),
            );
        }
        ControlMessage::SetPrivacyMode { mode } if ctx.granted_mode == AccessMode::FullControl => {
            spawn_privacy_mode_op(Arc::clone(ctx), mode);
        }
        ControlMessage::MuteHostAudio { muted } if ctx.granted_mode == AccessMode::FullControl => {
            let control = Arc::clone(&ctx.system_control);
            spawn_bounded_system_ack_op(
                Arc::clone(ctx),
                SystemControlKind::MuteHostAudio,
                "切换被控端物理扬声器静音",
                move |state| {
                    state.host_muted_touched.store(true, Ordering::SeqCst);
                    state.host_audio_muted.store(muted, Ordering::SeqCst);
                },
                move || control.set_host_audio_muted(muted),
            );
        }
        ControlMessage::ListDisplayModes { display_id } => {
            spawn_list_display_modes_op(Arc::clone(ctx), display_id);
        }
        ControlMessage::SetDisplayMode {
            display_id,
            width,
            height,
            refresh_hz,
        } if ctx.granted_mode == AccessMode::FullControl => {
            spawn_set_display_mode_op(Arc::clone(ctx), display_id, width, height, refresh_hz);
        }
        ControlMessage::SetDisplayScale {
            display_id,
            scale_percent,
        }
        | ControlMessage::SetDisplayDpiScale {
            display_id,
            scale_percent,
        } if ctx.granted_mode == AccessMode::FullControl => {
            spawn_set_display_scale_op(Arc::clone(ctx), display_id, scale_percent);
        }
        ControlMessage::ListInstalledApps => {
            spawn_list_installed_apps_op(Arc::clone(ctx));
        }
        ControlMessage::ListAppsCatalogV2 => {
            spawn_list_apps_catalog_v2_op(
                Arc::clone(&ctx.peer),
                ctx.webrtc_slot.clone(),
                Arc::clone(&ctx.system_control),
                ctx.cancel.clone(),
            );
        }
        ControlMessage::ListStandaloneApps { request_id } => {
            crate::host_ext_handlers::spawn_list_standalone_apps_op(
                Arc::clone(&ctx.peer),
                ctx.webrtc_slot.clone(),
                Arc::clone(&ctx.system_control),
                ctx.cancel.clone(),
                request_id,
                ctx.granted_mode == AccessMode::FullControl,
            );
        }
        ControlMessage::PeerCapabilitiesExt { .. }
            if ctx.video_free && !ctx.ext_replied.swap(true, Ordering::AcqRel) =>
        {
            let peer = Arc::clone(&ctx.peer);
            let slot = ctx.webrtc_slot.clone();
            let reply = crate::host_net_diag::build_host_peer_capabilities_ext(
                ctx.active_hw_encode.load(Ordering::Relaxed),
                ctx.capture_backend,
            );
            tokio::spawn(async move {
                let _ = slot.send_control_prefer_p2p(&peer, &reply).await;
            });
        }
        ControlMessage::MobileViewportFitRequest { .. }
            if ctx.granted_mode == AccessMode::FullControl =>
        {
            if let Some(params) = nndesk_protocol::MobileViewportFitParams::from_message(&msg) {
                spawn_mobile_viewport_fit_op(
                    Arc::clone(&ctx.peer),
                    ctx.webrtc_slot.clone(),
                    Arc::clone(&ctx.system_control),
                    Arc::clone(&ctx.control_state.viewport_fit_touched),
                    params,
                    ctx.cancel.clone(),
                );
            }
        }
        ControlMessage::WebRtcSignal { kind, payload, .. } => {
            ctx.webrtc_slot.handle_signal(
                kind,
                payload,
                WebRtcOfferDeps {
                    peer: Arc::clone(&ctx.peer),
                    host_deps: ctx.deps.clone(),
                    file_guard: Arc::clone(&ctx.file_guard),
                    virtual_clip_shelf: Arc::clone(&ctx.virtual_clip_shelf),
                    primary_runner: Arc::clone(&ctx.media_runner),
                    subordinate_runners: ctx.subordinate_runners.clone(),
                    granted_mode: ctx.granted_mode,
                    cancel: ctx.cancel.clone(),
                },
            );
        }
        ControlMessage::LaunchRemoteApp {
            name,
            executable_path,
            args,
        } if ctx.granted_mode == AccessMode::FullControl => {
            let control = Arc::clone(&ctx.system_control);
            spawn_bounded_system_ack_op(
                Arc::clone(ctx),
                SystemControlKind::LaunchApp,
                "远程启动桌面应用",
                |_| {},
                move || control.launch_remote_app(&name, &executable_path, &args),
            );
        }
        ControlMessage::RequestInputElevation => {
            if ctx.granted_mode == AccessMode::FullControl {
                ctx.input_uipi_blocked.store(false, Ordering::Release);
                enqueue_system_control_ack(
                    &ctx.peer,
                    &ctx.webrtc_slot,
                    SystemControlKind::EnableHostService,
                    true,
                    Some("被控端已运行于系统服务高权限模式".to_owned()),
                );
            } else {
                enqueue_system_control_ack(
                    &ctx.peer,
                    &ctx.webrtc_slot,
                    SystemControlKind::EnableHostService,
                    false,
                    Some("观看模式会话禁止请求启用被控端高权限系统服务".to_owned()),
                );
            }
        }
        ControlMessage::WhiteboardEvent(event) if ctx.granted_mode == AccessMode::FullControl => {
            tracing::info!(session_id = %ctx.session_id, ?event, "被控端收到并应用屏幕白板批注事件");
            nndesk_infrastructure::HostWhiteboardOverlay::global().apply_event(event);
        }
        ControlMessage::ThumbnailRequest { width, .. }
            if accept_rate_limited(&LAST_THUMBNAIL_CAPTURE_MS, 200) =>
        {
            let peer = Arc::clone(&ctx.peer);
            let slot = ctx.webrtc_slot.clone();
            let use_fork = peer_supports_fork_stream(ctx);
            let max_w = u32::from(width.clamp(160, 640));
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    nndesk_infrastructure::capture_local_screen_snapshot(max_w)
                })
                .await;
                if let Ok(Ok((w, h, _dhash, Some(png_bytes)))) = res
                    && png_bytes.len() <= nndesk_protocol::MAX_THUMBNAIL_BYTES
                {
                    let captured_at_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    let frame = ControlMessage::ThumbnailFrame {
                        display_id: 0,
                        width: w.min(u32::from(u16::MAX)) as u16,
                        height: h.min(u32::from(u16::MAX)) as u16,
                        png_bytes,
                        captured_at_ms,
                    };
                    send_feature_response(&peer, &slot, use_fork, frame).await;
                }
            });
        }
        ControlMessage::RemotePrintRequest {
            job_id,
            file_name,
            payload,
            ..
        } => {
            let peer = Arc::clone(&ctx.peer);
            let slot = ctx.webrtc_slot.clone();
            let granted = ctx.granted_mode;
            let use_fork = peer_supports_fork_stream(ctx);
            tokio::spawn(async move {
                let (accepted, detail) = if granted != AccessMode::FullControl {
                    (false, Some("观看模式禁止提交远程打印任务".to_owned()))
                } else {
                    let res = tokio::task::spawn_blocking(move || {
                        let spool = std::env::temp_dir().join("nndesk-remote-print");
                        let staged = nndesk_infrastructure::stage_remote_print_job(
                            &spool, job_id, &file_name, &payload,
                        )?;
                        nndesk_infrastructure::dispatch_os_print(&staged)
                    })
                    .await;
                    match res {
                        Ok(Ok(msg)) => (true, Some(msg)),
                        Ok(Err(err)) => (false, Some(err)),
                        Err(err) => (false, Some(format!("远程打印任务异常：{err}"))),
                    }
                };
                let ack = ControlMessage::RemotePrintAck {
                    job_id,
                    accepted,
                    detail,
                };
                send_feature_response(&peer, &slot, use_fork, ack).await;
            });
        }
        ControlMessage::UiTreeRequest {
            request_id,
            max_nodes,
        } if accept_rate_limited(&LAST_REMOTE_UI_TREE_MS, 500) => {
            let peer = Arc::clone(&ctx.peer);
            let slot = ctx.webrtc_slot.clone();
            let use_fork = peer_supports_fork_stream(ctx);
            let capped = max_nodes.clamp(1, 256);
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let (window_title, screen_width, screen_height, nodes) =
                        nndesk_infrastructure::inspect_foreground_ui_tree(capped);
                    let nodes_json =
                        serde_json::to_string(&nodes).unwrap_or_else(|_| "[]".to_owned());
                    (window_title, screen_width, screen_height, nodes_json)
                })
                .await;
                if let Ok((window_title, screen_width, screen_height, mut nodes_json)) = res {
                    if nodes_json.len() > nndesk_protocol::MAX_UI_TREE_JSON_BYTES {
                        nodes_json = "[]".to_owned();
                    }
                    let resp = ControlMessage::UiTreeResponse {
                        request_id,
                        window_title: window_title.chars().take(128).collect(),
                        screen_width,
                        screen_height,
                        nodes_json,
                    };
                    send_feature_response(&peer, &slot, use_fork, resp).await;
                }
            });
        }
        _ => {}
    }
}
