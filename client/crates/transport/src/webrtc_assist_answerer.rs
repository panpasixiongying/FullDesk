//! 零安装 Web 触控主控端 ↔ 被控端 `str0m` WebRTC 协助信令应答器（`feature = "webrtc-host"`）。
//!
//! 架构与安全不变量：
//! 1. 仅对本机主动签发的一次性临时协助房间码（`room_code`）启动受 TTL 与 `CancellationToken` 约束的轮询；
//! 2. 经 `GET/POST /api/v1/webrtc/signal/{room_code}` 交换 SDP Offer/Answer 与 Trickle ICE，自动透传 `X-NNDesk-Knock` 隐身头；
//! 3. 复用 `webrtc_host_ice` 的 `str0m::Rtc` Sans-IO 状态机与多网卡 UDP 候选，接收 `nndesk-ctrl` DataChannel JSON 指令并做强类型与尺寸校验；
//! 4. 零 `unsafe`，退出时发送 `bye` 信令并清理全部 UDP 读协程，杜绝资源泄漏。
//!
//! @author kongweiguang

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use str0m::{
    Candidate, Event, Input, Output, Rtc,
    change::SdpOffer,
    channel::ChannelId,
    net::{Protocol, Receive},
};
use tokio::{net::UdpSocket, sync::mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::webrtc_host_ice::{BoundIceSocket, bind_host_ice_sockets, new_str0m_rtc};

/// 单条 Web 触控 DataChannel 指令允许的最大载荷字节数（防恶意大包）。
pub const MAX_WEB_CTRL_BYTES: usize = 4096;
/// `unicode_text` 单次允许的最大字符数。
pub const MAX_WEB_UNICODE_CHARS: usize = 512;
/// 信令轮询网络失败后的退避间隔。
const SIGNAL_RETRY_BACKOFF: Duration = Duration::from_millis(800);
/// 单次 HTTP 信令请求超时（略大于服务端 2s 长轮询窗口）。
const SIGNAL_HTTP_TIMEOUT: Duration = Duration::from_secs(6);

/// Web 端键盘事件携带的修饰键状态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct WebKeyModifiers {
    #[serde(default)]
    pub meta: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
}

/// 经 `nndesk-ctrl` DataChannel 解码并校验通过的强类型 Web 触控控制指令。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WebAssistCtrlCommand {
    MouseMove {
        x_norm: u16,
        y_norm: u16,
    },
    MouseClick {
        button: String,
        x_norm: u16,
        y_norm: u16,
    },
    ComboKey {
        key: String,
        modifiers: WebKeyModifiers,
    },
    Key {
        code: String,
        key: String,
        state: String,
        modifiers: WebKeyModifiers,
    },
    UnicodeText {
        text: String,
    },
    WhiteboardPoint {
        x_norm: u16,
        y_norm: u16,
    },
    MicState {
        enabled: bool,
    },
    PortForwardUpsert {
        id: String,
        name: String,
        local_port: u16,
        remote_host: String,
        remote_port: u16,
        enabled: bool,
    },
    PortForwardToggle {
        id: String,
        enabled: bool,
    },
    PortForwardRemove {
        id: String,
    },
}

#[derive(Deserialize)]
struct RawPortForwardRule {
    id: String,
    name: String,
    #[serde(rename = "localPort")]
    local_port: u16,
    #[serde(rename = "remoteHost")]
    remote_host: String,
    #[serde(rename = "remotePort")]
    remote_port: u16,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawWebCtrlMessage {
    MouseMove {
        x_norm: u16,
        y_norm: u16,
    },
    MouseClick {
        button: String,
        x_norm: u16,
        y_norm: u16,
    },
    ComboKey {
        key: String,
        #[serde(default)]
        modifiers: WebKeyModifiers,
    },
    Key {
        code: String,
        key: String,
        state: String,
        #[serde(default)]
        modifiers: WebKeyModifiers,
    },
    UnicodeText {
        text: String,
    },
    WhiteboardPoint {
        x_norm: u16,
        y_norm: u16,
    },
    MicState {
        enabled: bool,
    },
    PortForwardUpsert {
        rule: RawPortForwardRule,
    },
    PortForwardToggle {
        id: String,
        enabled: bool,
    },
    PortForwardRemove {
        id: String,
    },
}

/// 纯函数解析并校验来自浏览器 `nndesk-ctrl` DataChannel 的 JSON 控制指令。
pub fn parse_web_assist_ctrl_command(raw: &[u8]) -> Result<WebAssistCtrlCommand, String> {
    if raw.is_empty() || raw.len() > MAX_WEB_CTRL_BYTES {
        return Err(format!(
            "Web 控制载荷长度越界（{} 字节，上限 {MAX_WEB_CTRL_BYTES}）",
            raw.len()
        ));
    }
    let parsed: RawWebCtrlMessage =
        serde_json::from_slice(raw).map_err(|err| format!("解析 Web 控制 JSON 失败：{err}"))?;
    match parsed {
        RawWebCtrlMessage::MouseMove { x_norm, y_norm } => {
            Ok(WebAssistCtrlCommand::MouseMove { x_norm, y_norm })
        }
        RawWebCtrlMessage::MouseClick {
            button,
            x_norm,
            y_norm,
        } => {
            let clean = button.trim().to_ascii_lowercase();
            if !matches!(clean.as_str(), "left" | "right" | "middle") {
                return Err(format!("非法鼠标按键 `{button}`"));
            }
            Ok(WebAssistCtrlCommand::MouseClick {
                button: clean,
                x_norm,
                y_norm,
            })
        }
        RawWebCtrlMessage::ComboKey { key, modifiers } => {
            let trimmed = key.trim();
            if trimmed.is_empty() || trimmed.len() > 64 {
                return Err("组合键标识长度非法".to_owned());
            }
            Ok(WebAssistCtrlCommand::ComboKey {
                key: trimmed.to_owned(),
                modifiers,
            })
        }
        RawWebCtrlMessage::Key {
            code,
            key,
            state,
            modifiers,
        } => {
            let clean_state = state.trim().to_ascii_lowercase();
            if !matches!(clean_state.as_str(), "down" | "up" | "tap") {
                return Err(format!("非法按键状态 `{state}`"));
            }
            if code.len() > 64 || key.len() > 64 {
                return Err("按键编码字段过长".to_owned());
            }
            Ok(WebAssistCtrlCommand::Key {
                code,
                key,
                state: clean_state,
                modifiers,
            })
        }
        RawWebCtrlMessage::UnicodeText { text } => {
            if text.is_empty() || text.chars().count() > MAX_WEB_UNICODE_CHARS {
                return Err("Unicode 输入文本长度越界".to_owned());
            }
            Ok(WebAssistCtrlCommand::UnicodeText { text })
        }
        RawWebCtrlMessage::WhiteboardPoint { x_norm, y_norm } => {
            if x_norm > 10_000 || y_norm > 10_000 {
                return Err("白板归一化坐标超过 10000 上限".to_owned());
            }
            Ok(WebAssistCtrlCommand::WhiteboardPoint { x_norm, y_norm })
        }
        RawWebCtrlMessage::MicState { enabled } => Ok(WebAssistCtrlCommand::MicState { enabled }),
        RawWebCtrlMessage::PortForwardUpsert { rule } => {
            if rule.local_port == 0 || rule.remote_port == 0 {
                return Err("端口映射端口号不能为 0".to_owned());
            }
            let host = rule.remote_host.trim();
            if host.is_empty() || host.len() > 128 {
                return Err("端口映射远端主机名非法".to_owned());
            }
            Ok(WebAssistCtrlCommand::PortForwardUpsert {
                id: rule.id.chars().take(64).collect(),
                name: rule.name.chars().take(64).collect(),
                local_port: rule.local_port,
                remote_host: host.to_owned(),
                remote_port: rule.remote_port,
                enabled: rule.enabled,
            })
        }
        RawWebCtrlMessage::PortForwardToggle { id, enabled } => {
            if id.trim().is_empty() || id.len() > 64 {
                return Err("端口映射规则 ID 非法".to_owned());
            }
            Ok(WebAssistCtrlCommand::PortForwardToggle { id, enabled })
        }
        RawWebCtrlMessage::PortForwardRemove { id } => {
            if id.trim().is_empty() || id.len() > 64 {
                return Err("端口映射规则 ID 非法".to_owned());
            }
            Ok(WebAssistCtrlCommand::PortForwardRemove { id })
        }
    }
}

/// Web 协助房间 `str0m` 应答器启动配置。
#[derive(Clone)]
pub struct WebAssistAnswererConfig {
    pub server_url: String,
    pub room_code: String,
    pub stealth_knock_token: Option<String>,
    /// 服务端签发的 host 角色信令令牌；为空时兼容未绑定令牌的普通房间。
    pub signal_token: String,
    pub enable_stun: bool,
    pub ttl: Duration,
    /// 可选本地桌面 PNG 屏幕帧源（由组合根注入，传输层保持对采集实现的零依赖）。
    pub screen_frame_source: Option<Arc<dyn Fn() -> Option<Vec<u8>> + Send + Sync>>,
}

#[derive(Deserialize)]
struct PollSignalsResponse {
    #[serde(default)]
    signals: Vec<SignalEnvelopeDto>,
}

#[derive(Deserialize)]
struct SignalEnvelopeDto {
    seq: u64,
    kind: String,
    payload: String,
}

#[derive(Serialize)]
struct PublishSignalBody<'a> {
    role: &'a str,
    kind: &'a str,
    payload: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
}

#[derive(Deserialize)]
struct BrowserIceCandidateJson {
    candidate: Option<String>,
}

struct IncomingUdp {
    destination: SocketAddr,
    source: SocketAddr,
    data: Vec<u8>,
}

/// 启动后台 Web 协助房间 `str0m` 应答任务：监听浏览器 `offer` / `ice` / `bye` 并实时消费 `nndesk-ctrl`。
pub fn spawn_web_assist_answerer(
    config: WebAssistAnswererConfig,
    on_command: Arc<dyn Fn(WebAssistCtrlCommand) + Send + Sync>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(err) = run_web_assist_answerer(config, on_command, cancel).await {
            warn!("Web 协助 WebRTC 应答器退出：{err}");
        }
    })
}

async fn run_web_assist_answerer(
    config: WebAssistAnswererConfig,
    on_command: Arc<dyn Fn(WebAssistCtrlCommand) + Send + Sync>,
    cancel: CancellationToken,
) -> Result<(), String> {
    let base_url = config.server_url.trim().trim_end_matches('/').to_owned();
    if base_url.is_empty() || config.room_code.trim().is_empty() {
        return Err("服务端地址或协助房间码为空".to_owned());
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .timeout(SIGNAL_HTTP_TIMEOUT)
        .no_proxy()
        .build()
        .map_err(|err| format!("构建信令 HTTP 客户端失败：{err}"))?;

    let deadline = Instant::now() + config.ttl;
    let mut after_seq = 0u64;
    let mut active_session: Option<(CancellationToken, mpsc::Sender<String>)> = None;

    info!(
        room = %config.room_code,
        ttl_secs = config.ttl.as_secs(),
        "已启动 Web 协助 WebRTC str0m 应答监听"
    );

    while Instant::now() < deadline && !cancel.is_cancelled() {
        let poll_url = format!(
            "{base_url}/api/v1/webrtc/signal/{}?role=host&after={after_seq}&token={}",
            config.room_code,
            url_encode_component(config.signal_token.trim())
        );
        let mut req = client.get(&poll_url);
        if let Some(tok) = config
            .stealth_knock_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.header("X-NNDesk-Knock", tok);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => break,
            res = req.send() => res,
        };

        let body: PollSignalsResponse = match resp {
            Ok(r) if r.status().is_success() => match r.json().await {
                Ok(parsed) => parsed,
                Err(err) => {
                    debug!("解析 WebRTC 信令轮询响应失败：{err}");
                    tokio::time::sleep(SIGNAL_RETRY_BACKOFF).await;
                    continue;
                }
            },
            Ok(r) => {
                debug!(status = %r.status(), "WebRTC 信令轮询返回非 200");
                tokio::time::sleep(SIGNAL_RETRY_BACKOFF).await;
                continue;
            }
            Err(_) => {
                tokio::time::sleep(SIGNAL_RETRY_BACKOFF).await;
                continue;
            }
        };

        for sig in body.signals {
            after_seq = after_seq.max(sig.seq);
            match sig.kind.as_str() {
                "offer" => {
                    if let Some((prev_cancel, _)) = active_session.take() {
                        prev_cancel.cancel();
                    }
                    match accept_assist_offer(
                        &sig.payload,
                        config.enable_stun,
                        Arc::clone(&on_command),
                        config.screen_frame_source.clone(),
                        cancel.child_token(),
                    )
                    .await
                    {
                        Ok((answer_sdp, sess_cancel, ice_tx)) => {
                            let _ = post_signal(
                                &client,
                                &base_url,
                                &config.room_code,
                                config.stealth_knock_token.as_deref(),
                                config.signal_token.trim(),
                                "answer",
                                &answer_sdp,
                            )
                            .await;
                            active_session = Some((sess_cancel, ice_tx));
                        }
                        Err(err) => warn!("处理 Web 协助 SDP Offer 失败：{err}"),
                    }
                }
                "ice" => {
                    if let Some((_, ice_tx)) = &active_session {
                        let _ = ice_tx.try_send(sig.payload);
                    }
                }
                "bye" => {
                    if let Some((prev_cancel, _)) = active_session.take() {
                        prev_cancel.cancel();
                    }
                }
                _ => {}
            }
        }
    }

    if let Some((prev_cancel, _)) = active_session.take() {
        prev_cancel.cancel();
    }
    let _ = post_signal(
        &client,
        &base_url,
        &config.room_code,
        config.stealth_knock_token.as_deref(),
        config.signal_token.trim(),
        "bye",
        "host-closed",
    )
    .await;
    Ok(())
}

async fn post_signal(
    client: &reqwest::Client,
    base_url: &str,
    room_code: &str,
    knock_token: Option<&str>,
    signal_token: &str,
    kind: &str,
    payload: &str,
) -> Result<(), String> {
    let url = format!("{base_url}/api/v1/webrtc/signal/{room_code}");
    let mut req = client.post(&url).json(&PublishSignalBody {
        role: "host",
        kind,
        payload,
        token: (!signal_token.is_empty()).then_some(signal_token),
    });
    if let Some(tok) = knock_token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("X-NNDesk-Knock", tok);
    }
    let resp = req
        .send()
        .await
        .map_err(|err| format!("投递 WebRTC 信令失败：{err}"))?;
    if !resp.status().is_success() {
        return Err(format!("信令服务端拒绝响应 HTTP {}", resp.status()));
    }
    Ok(())
}

async fn accept_assist_offer(
    offer_sdp: &str,
    enable_stun: bool,
    on_command: Arc<dyn Fn(WebAssistCtrlCommand) + Send + Sync>,
    screen_frame_source: Option<Arc<dyn Fn() -> Option<Vec<u8>> + Send + Sync>>,
    session_cancel: CancellationToken,
) -> Result<(String, CancellationToken, mpsc::Sender<String>), String> {
    let offer = SdpOffer::from_sdp_string(offer_sdp)
        .map_err(|err| format!("解析 SDP Offer 失败：{err}"))?;
    let started_at = Instant::now();
    let mut rtc = new_str0m_rtc(started_at);
    let (sockets, _srflx) = bind_host_ice_sockets(&mut rtc, enable_stun)
        .await
        .map_err(|err| err.to_string())?;
    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|err| format!("str0m 生成 Answer 失败：{err}"))?;
    let answer_sdp = answer.to_sdp_string();

    let (ice_tx, ice_rx) = mpsc::channel::<String>(64);
    let loop_cancel = session_cancel.clone();
    tokio::spawn(async move {
        run_assist_rtc_loop(
            rtc,
            sockets,
            ice_rx,
            on_command,
            screen_frame_source,
            loop_cancel,
        )
        .await;
    });
    Ok((answer_sdp, session_cancel, ice_tx))
}

fn parse_remote_candidate(payload: &str) -> Option<Candidate> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(parsed) = serde_json::from_str::<BrowserIceCandidateJson>(trimmed)
        && let Some(cand_str) = parsed.candidate
        && !cand_str.trim().is_empty()
    {
        return Candidate::from_sdp_string(cand_str.trim()).ok();
    }
    Candidate::from_sdp_string(trimmed).ok()
}

async fn run_assist_rtc_loop(
    mut rtc: Rtc,
    sockets: Vec<BoundIceSocket>,
    mut ice_rx: mpsc::Receiver<String>,
    on_command: Arc<dyn Fn(WebAssistCtrlCommand) + Send + Sync>,
    screen_frame_source: Option<Arc<dyn Fn() -> Option<Vec<u8>> + Send + Sync>>,
    cancel: CancellationToken,
) {
    let (udp_tx, mut udp_rx) = mpsc::channel::<IncomingUdp>(256);
    let mut sock_map: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::with_capacity(sockets.len());
    let mut fallback_v4: Option<Arc<UdpSocket>> = None;
    let mut readers = Vec::with_capacity(sockets.len());

    for item in &sockets {
        sock_map.insert(item.local_addr, Arc::clone(&item.socket));
        if item.local_addr.is_ipv4() && fallback_v4.is_none() {
            fallback_v4 = Some(Arc::clone(&item.socket));
        }
        let sock = Arc::clone(&item.socket);
        let dest = item.local_addr;
        let tx = udp_tx.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                let (n, source) = match sock.recv_from(&mut buf).await {
                    Ok(pkt) => pkt,
                    Err(err) if crate::udp_socket::is_transient_udp_recv_error(&err) => continue,
                    Err(_) => break,
                };
                if n > 0
                    && tx
                        .send(IncomingUdp {
                            destination: dest,
                            source,
                            data: buf[..n].to_vec(),
                        })
                        .await
                        .is_err()
                {
                    break;
                }
            }
        }));
    }
    drop(udp_tx);

    let mut ctrl_channel_id: Option<ChannelId> = None;
    let mut screen_channel_id: Option<ChannelId> = None;
    let mut screen_tick = tokio::time::interval(Duration::from_millis(250));
    screen_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    while rtc.is_alive() && !cancel.is_cancelled() {
        let next_timeout = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(at)) => break at,
                Ok(Output::Transmit(tx)) => {
                    if let Some(sock) = sock_map.get(&tx.source).or(fallback_v4.as_ref()) {
                        let _ = sock.send_to(&tx.contents, tx.destination).await;
                    }
                }
                Ok(Output::Event(event)) => match event {
                    Event::ChannelOpen(cid, label) => {
                        debug!(%label, "Web 协助 DataChannel 已就绪");
                        if label == "nndesk-screen" {
                            screen_channel_id = Some(cid);
                        } else if label == "nndesk-ctrl" || ctrl_channel_id.is_none() {
                            ctrl_channel_id = Some(cid);
                        }
                    }
                    Event::ChannelData(data) => {
                        if ctrl_channel_id.is_none() || ctrl_channel_id == Some(data.id) {
                            match parse_web_assist_ctrl_command(&data.data) {
                                Ok(cmd) => on_command(cmd),
                                Err(err) => debug!("忽略非法 Web 控制指令：{err}"),
                            }
                        }
                    }
                    Event::ChannelClose(cid) if ctrl_channel_id == Some(cid) => {
                        ctrl_channel_id = None;
                    }
                    Event::ChannelClose(cid) if screen_channel_id == Some(cid) => {
                        screen_channel_id = None;
                    }
                    _ => {}
                },
                Err(_) => return,
            }
        };

        let wait = next_timeout.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(wait) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
            }
            Some(cand_payload) = ice_rx.recv() => {
                if let Some(cand) = parse_remote_candidate(&cand_payload) {
                    rtc.add_remote_candidate(cand);
                }
            }
            Some(pkt) = udp_rx.recv() => {
                if let Ok(contents) = pkt.data.as_slice().try_into() {
                    let _ = rtc.handle_input(Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source: pkt.source,
                            destination: pkt.destination,
                            contents,
                        },
                    ));
                }
            }
            _ = screen_tick.tick(), if screen_channel_id.is_some() && screen_frame_source.is_some() => {
                if let (Some(source), Some(cid)) = (screen_frame_source.as_ref(), screen_channel_id) {
                    let source = Arc::clone(source);
                    let frame = tokio::task::spawn_blocking(move || source()).await.ok().flatten();
                    if let Some(png) = frame {
                        send_screen_frame(&mut rtc, cid, &png);
                    }
                }
            }
        }
    }

    for reader in readers {
        reader.abort();
    }
}

/// 通过 `nndesk-screen` 有序可靠 DataChannel 发送分块 PNG 帧：
/// 每块 `[total_len(u32 BE)][chunk]`，浏览器按总长度重组完整图片。
fn send_screen_frame(rtc: &mut Rtc, cid: ChannelId, png: &[u8]) {
    const CHUNK_BYTES: usize = 16 * 1024;
    const MAX_SCREEN_FRAME_BYTES: usize = 1024 * 1024;
    const SCTP_BUFFER_BUDGET: usize = 512 * 1024;
    if png.is_empty() || png.len() > MAX_SCREEN_FRAME_BYTES {
        return;
    }
    let Some(mut channel) = rtc.channel(cid) else {
        return;
    };
    if channel.buffered_amount() > SCTP_BUFFER_BUDGET {
        return;
    }
    let total = png.len() as u32;
    for chunk in png.chunks(CHUNK_BYTES) {
        let mut message = Vec::with_capacity(4 + chunk.len());
        message.extend_from_slice(&total.to_be_bytes());
        message.extend_from_slice(chunk);
        if !matches!(channel.write(true, &message), Ok(true)) {
            break;
        }
    }
}

fn url_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}
