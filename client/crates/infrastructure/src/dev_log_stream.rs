//! 开发者实时日志转发（局域网 UDP NDJSON + 公网 HTTP 批量双模收集流）与全操作/功能生效审计轨迹环形缓冲：
//! - 关闭时仅 1 次 `AtomicBool::load(Relaxed)` 零开销；
//! - 开启后经独立有界后台线程（`try_send` 永不阻塞 UI/编解码/网络热路径）实时发送双端日志、操作轨迹与遥测快照至收集端；
//! - 局域网 `ip:19888` 走零开销 UDP 单包推送；云端 `http://host:19889` 走带可选 `X-Log-Token` 鉴权的 HTTP/1.1 批量上报，
//!   兼顾公网穿透防火墙可靠性与低带宽开销；
//! - 所有用户关键操作（编码切换、锐化、画质/帧率、链路模式、隐私屏/虚拟屏等）同步写入进程内存环形缓冲，
//!   每次「导出诊断日志」均自动附带 `action_traces`，精准还原“点了什么、是否生效、为何回退、当前链路与协议”。

#[path = "dev_log_health.rs"]
mod health;

use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use chrono::Utc;
pub use health::{
    HANDLE_ALERT_ABS_THRESHOLD, HANDLE_ALERT_DELTA_60S_THRESHOLD, HANDLE_ALERT_STARTUP_WARMUP,
    ProcessHealthSnapshot, sample_process_health, sample_process_health_with_breakdown,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diagnostics_log::{sanitize_diagnostic_json, sanitize_diagnostic_text};

/// 开发者实时日志收集端默认 UDP 端口。
pub const DEFAULT_DEV_LOG_PORT: u16 = 19888;
/// 开发者实时日志收集端默认 HTTP 批量接入端口。
pub const DEFAULT_DEV_LOG_HTTP_PORT: u16 = 19889;
/// 收集端收到 `Ping` 后返回的连通性确认载荷。
pub const DEV_LOG_PING_ACK: &[u8] = b"NNDESK_LOG_ACK";

/// 进程内存操作轨迹环形缓冲容量（随每次诊断导出落盘）。
const ACTION_TRACE_RING_CAPACITY: usize = 400;
/// 后台转发队列有界容量（满载丢弃最新日志包，绝不反压卡死主线程或编码线程）。
const DEV_LOG_CHANNEL_CAPACITY: usize = 1024;
/// 单个 UDP 日志包最大安全载荷（避免局域网分片）。
const MAX_UDP_LOG_PAYLOAD_BYTES: usize = 1350;
/// HTTP 批量上报单批最大条数。
const HTTP_BATCH_MAX_EVENTS: usize = 24;
/// HTTP 批量上报最大攒批等待时长。
const HTTP_BATCH_FLUSH_INTERVAL: Duration = Duration::from_millis(1200);
/// HTTP 批量上报网络 I/O 超时。
const HTTP_POST_TIMEOUT: Duration = Duration::from_secs(2);

/// 单次用户操作或功能切换的执行结果状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionTraceStatus {
    Requested,
    Applied,
    Fallback,
    Rejected,
    Failed,
}

impl ActionTraceStatus {
    /// 返回简短可读标签，供收集端控制台与日志行直观展示。
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Requested => "REQUESTED",
            Self::Applied => "APPLIED",
            Self::Fallback => "FALLBACK",
            Self::Rejected => "REJECTED",
            Self::Failed => "FAILED",
        }
    }
}

/// 一条结构化用户操作/功能生效审计轨迹记录。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActionTraceRecord {
    pub seq: u64,
    pub ts_utc: String,
    pub host: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub category: String,
    pub action: String,
    pub requested: String,
    pub applied: String,
    pub status: ActionTraceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_context: Option<String>,
}

/// 调用 `record_action_trace` 时传入的操作上下文。
#[derive(Clone, Debug)]
pub struct ActionTraceInput {
    pub session_id: Option<String>,
    pub category: &'static str,
    pub action: &'static str,
    pub requested: String,
    pub applied: String,
    pub status: ActionTraceStatus,
    pub reason: Option<String>,
    pub link_context: Option<String>,
}

/// 发送给日志收集端（`nndesk-log-collector`）的统一 JSON 信封（UDP/HTTP 共用）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DevLogEnvelope {
    LogLine {
        ts_utc: String,
        host: String,
        role: String,
        pid: u32,
        line: String,
    },
    ActionTrace {
        host: String,
        role: String,
        pid: u32,
        record: ActionTraceRecord,
    },
    TelemetrySnapshot {
        ts_utc: String,
        host: String,
        role: String,
        pid: u32,
        session_id: String,
        summary: String,
        metrics: Value,
    },
    Ping {
        ts_utc: String,
        host: String,
        role: String,
        pid: u32,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct HttpSinkTarget {
    connect_addr: String,
    host_header: String,
    ingest_path: String,
    ping_path: String,
    token: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum DevLogSinkTarget {
    Udp(SocketAddr),
    Http(HttpSinkTarget),
}

struct DevLogRuntimeConfig {
    sink_addr_raw: String,
    target: Option<DevLogSinkTarget>,
    role: String,
}

static DEV_LOG_ENABLED: AtomicBool = AtomicBool::new(false);
static ACTION_TRACE_SEQ: AtomicU64 = AtomicU64::new(1);
static DEV_LOG_CONFIG: OnceLock<Mutex<DevLogRuntimeConfig>> = OnceLock::new();
static ACTION_TRACE_RING: OnceLock<Mutex<VecDeque<ActionTraceRecord>>> = OnceLock::new();
static DEV_LOG_SENDER: OnceLock<SyncSender<DevLogEnvelope>> = OnceLock::new();
static LOCAL_HOST_NAME: OnceLock<String> = OnceLock::new();

fn local_host_name() -> &'static str {
    LOCAL_HOST_NAME.get_or_init(|| {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "unknown-host".to_owned())
    })
}

fn runtime_config() -> &'static Mutex<DevLogRuntimeConfig> {
    DEV_LOG_CONFIG.get_or_init(|| {
        Mutex::new(DevLogRuntimeConfig {
            sink_addr_raw: String::new(),
            target: None,
            role: "desktop".to_owned(),
        })
    })
}

fn action_trace_ring() -> &'static Mutex<VecDeque<ActionTraceRecord>> {
    ACTION_TRACE_RING
        .get_or_init(|| Mutex::new(VecDeque::with_capacity(ACTION_TRACE_RING_CAPACITY)))
}

fn send_udp_envelope(
    socket_v4: &mut Option<UdpSocket>,
    socket_v6: &mut Option<UdpSocket>,
    addr: SocketAddr,
    envelope: DevLogEnvelope,
) {
    let Ok(mut payload) = serde_json::to_vec(&envelope) else {
        return;
    };
    if payload.len() > MAX_UDP_LOG_PAYLOAD_BYTES {
        payload = truncate_envelope_for_udp(envelope);
    }
    let sock = match addr {
        SocketAddr::V4(_) => {
            if socket_v4.is_none() {
                *socket_v4 = UdpSocket::bind("0.0.0.0:0").ok();
            }
            socket_v4.as_ref()
        }
        SocketAddr::V6(_) => {
            if socket_v6.is_none() {
                *socket_v6 = UdpSocket::bind("[::]:0").ok();
            }
            socket_v6.as_ref()
        }
    };
    if let Some(udp) = sock {
        let _ = udp.send_to(&payload, addr);
    }
}

fn http_post_json(
    target: &HttpSinkTarget,
    path: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    let sock = target
        .connect_addr
        .to_socket_addrs()
        .map_err(|err| format!("解析 HTTP 收集端地址 {} 失败：{err}", target.connect_addr))?
        .next()
        .ok_or_else(|| format!("未能解析 HTTP 收集端地址 {}", target.connect_addr))?;
    let mut stream = TcpStream::connect_timeout(&sock, timeout)
        .map_err(|err| format!("连接 HTTP 收集端 {sock} 失败：{err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        target.host_header,
        body.len()
    );
    if let Some(token) = target.token.as_deref() {
        req.push_str("X-Log-Token: ");
        req.push_str(token);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|err| format!("写入 HTTP 收集端 {sock} 失败：{err}"))?;

    let mut resp = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    while resp.len() < 8192 {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(8192 - resp.len());
                resp.extend_from_slice(&chunk[..take]);
            }
            Err(_) => break,
        }
    }
    let header_end = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| format!("来自 {sock} 的 HTTP 响应格式异常"))?;
    let head = String::from_utf8_lossy(&resp[..header_end]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("无法解析来自 {sock} 的 HTTP 状态码"))?;
    let resp_body = resp[(header_end + 4)..].to_vec();
    Ok((status, resp_body))
}

fn flush_http_batch(target: &HttpSinkTarget, batch: &mut Vec<DevLogEnvelope>) {
    if batch.is_empty() {
        return;
    }
    if let Ok(body) = serde_json::to_vec(batch) {
        let _ = http_post_json(target, &target.ingest_path, &body, HTTP_POST_TIMEOUT);
    }
    batch.clear();
}

fn dispatch_envelope(
    socket_v4: &mut Option<UdpSocket>,
    socket_v6: &mut Option<UdpSocket>,
    http_batch: &mut Vec<DevLogEnvelope>,
    http_batch_started: &mut Option<Instant>,
    target: &DevLogSinkTarget,
    envelope: DevLogEnvelope,
) {
    match target {
        DevLogSinkTarget::Udp(addr) => {
            if !http_batch.is_empty() {
                http_batch.clear();
                *http_batch_started = None;
            }
            send_udp_envelope(socket_v4, socket_v6, *addr, envelope);
        }
        DevLogSinkTarget::Http(http) => {
            let flush_immediately = matches!(
                envelope,
                DevLogEnvelope::ActionTrace { .. } | DevLogEnvelope::Ping { .. }
            );
            if http_batch.is_empty() {
                *http_batch_started = Some(Instant::now());
            }
            http_batch.push(envelope);
            if flush_immediately || http_batch.len() >= HTTP_BATCH_MAX_EVENTS {
                flush_http_batch(http, http_batch);
                *http_batch_started = None;
            }
        }
    }
}

fn maybe_emit_periodic_process_health(
    socket_v4: &mut Option<UdpSocket>,
    socket_v6: &mut Option<UdpSocket>,
    http_batch: &mut Vec<DevLogEnvelope>,
    http_batch_started: &mut Option<Instant>,
    last_heartbeat_at: &mut Instant,
    last_breakdown_at: &mut Option<Instant>,
) {
    if !DEV_LOG_ENABLED.load(Ordering::Relaxed)
        || last_heartbeat_at.elapsed() < health::PROCESS_HEALTH_HEARTBEAT_INTERVAL
    {
        return;
    }
    *last_heartbeat_at = Instant::now();
    let (target, role) = {
        let cfg = runtime_config()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        (cfg.target.clone(), cfg.role.clone())
    };
    let Some(target) = target else {
        return;
    };
    let mut snap = sample_process_health();
    let handle_alert = snap.is_handle_alert_at(health::process_health_uptime());
    let need_breakdown = handle_alert
        && last_breakdown_at
            .is_none_or(|prev| prev.elapsed() >= health::HANDLE_BREAKDOWN_COOLDOWN);
    if need_breakdown {
        snap = sample_process_health_with_breakdown(5);
        *last_breakdown_at = Some(Instant::now());
    }
    let top_types_text = snap.format_top_types();
    let summary = if top_types_text.is_empty() {
        snap.compact_telemetry_tag()
    } else {
        format!("{} top=[{top_types_text}]", snap.compact_telemetry_tag())
    };
    let ts_utc = Utc::now().to_rfc3339();
    let host = local_host_name().to_owned();
    let pid = std::process::id();
    let env = DevLogEnvelope::TelemetrySnapshot {
        ts_utc: ts_utc.clone(),
        host: host.clone(),
        role: role.clone(),
        pid,
        session_id: "process-health".to_owned(),
        summary: summary.clone(),
        metrics: serde_json::json!({
            "handles": snap.handle_count,
            "handle_delta_60s": snap.handle_delta_60s,
            "gdi_objects": snap.gdi_objects,
            "user_objects": snap.user_objects,
            "working_set_mb": (snap.working_set_mb * 10.0).round() / 10.0,
            "handle_alert": handle_alert,
            "top_handle_types": snap.top_handle_types,
        }),
    };
    dispatch_envelope(
        socket_v4,
        socket_v6,
        http_batch,
        http_batch_started,
        &target,
        env,
    );

    if need_breakdown {
        let warn_env = DevLogEnvelope::LogLine {
            ts_utc,
            host,
            role,
            pid,
            line: format!(
                "WARN nndesk_infrastructure::dev_log_health: 检测到进程句柄偏高或持续上涨：{summary}"
            ),
        };
        dispatch_envelope(
            socket_v4,
            socket_v6,
            http_batch,
            http_batch_started,
            &target,
            warn_env,
        );
    }

    if let DevLogSinkTarget::Http(http) = &target
        && !http_batch.is_empty()
    {
        flush_http_batch(http, http_batch);
        *http_batch_started = None;
    }
}

fn ensure_sender_thread() -> &'static SyncSender<DevLogEnvelope> {
    DEV_LOG_SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<DevLogEnvelope>(DEV_LOG_CHANNEL_CAPACITY);
        let _ = thread::Builder::new()
            .name("nndesk-dev-log-tx".to_owned())
            .spawn(move || {
                let mut socket_v4: Option<UdpSocket> = None;
                let mut socket_v6: Option<UdpSocket> = None;
                let mut http_batch: Vec<DevLogEnvelope> = Vec::with_capacity(HTTP_BATCH_MAX_EVENTS);
                let mut http_batch_started: Option<Instant> = None;
                let mut last_heartbeat_at = Instant::now()
                    .checked_sub(health::PROCESS_HEALTH_HEARTBEAT_INTERVAL)
                    .unwrap_or_else(Instant::now);
                let mut last_breakdown_at: Option<Instant> = None;
                loop {
                    let hb_wait = health::PROCESS_HEALTH_HEARTBEAT_INTERVAL
                        .saturating_sub(last_heartbeat_at.elapsed())
                        .max(Duration::from_millis(200));
                    let batch_wait = http_batch_started
                        .map(|started| HTTP_BATCH_FLUSH_INTERVAL.saturating_sub(started.elapsed()))
                        .unwrap_or(hb_wait);
                    let wait = hb_wait.min(batch_wait).max(Duration::from_millis(50));

                    match rx.recv_timeout(wait) {
                        Ok(envelope) => {
                            if DEV_LOG_ENABLED.load(Ordering::Relaxed)
                                && let Some(target) = runtime_config()
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .target
                                    .clone()
                            {
                                dispatch_envelope(
                                    &mut socket_v4,
                                    &mut socket_v6,
                                    &mut http_batch,
                                    &mut http_batch_started,
                                    &target,
                                    envelope,
                                );
                            }
                            maybe_flush_due_http_batch(&mut http_batch, &mut http_batch_started);
                            maybe_emit_periodic_process_health(
                                &mut socket_v4,
                                &mut socket_v6,
                                &mut http_batch,
                                &mut http_batch_started,
                                &mut last_heartbeat_at,
                                &mut last_breakdown_at,
                            );
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            maybe_flush_due_http_batch(&mut http_batch, &mut http_batch_started);
                            maybe_emit_periodic_process_health(
                                &mut socket_v4,
                                &mut socket_v6,
                                &mut http_batch,
                                &mut http_batch_started,
                                &mut last_heartbeat_at,
                                &mut last_breakdown_at,
                            );
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
        tx
    })
}

fn maybe_flush_due_http_batch(
    http_batch: &mut Vec<DevLogEnvelope>,
    http_batch_started: &mut Option<Instant>,
) {
    let Some(started) = *http_batch_started else {
        return;
    };
    if http_batch.is_empty() {
        *http_batch_started = None;
        return;
    }
    if started.elapsed() < HTTP_BATCH_FLUSH_INTERVAL {
        return;
    }
    let target = runtime_config()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .target
        .clone();
    if DEV_LOG_ENABLED.load(Ordering::Relaxed)
        && let Some(DevLogSinkTarget::Http(http)) = target
    {
        flush_http_batch(&http, http_batch);
    } else {
        http_batch.clear();
    }
    *http_batch_started = None;
}

fn truncate_envelope_for_udp(envelope: DevLogEnvelope) -> Vec<u8> {
    let shrunk = match envelope {
        DevLogEnvelope::LogLine {
            ts_utc,
            host,
            role,
            pid,
            line,
        } => {
            let clipped: String = line.chars().take(700).collect();
            DevLogEnvelope::LogLine {
                ts_utc,
                host,
                role,
                pid,
                line: format!("{clipped}…"),
            }
        }
        DevLogEnvelope::TelemetrySnapshot {
            ts_utc,
            host,
            role,
            pid,
            session_id,
            summary,
            ..
        } => DevLogEnvelope::TelemetrySnapshot {
            ts_utc,
            host,
            role,
            pid,
            session_id,
            summary: summary.chars().take(600).collect(),
            metrics: Value::Null,
        },
        other => other,
    };
    serde_json::to_vec(&shrunk).unwrap_or_default()
}

/// 规整化收集端地址：
/// - 支持 HTTP 收集端 URL（如 `http://log.example.com:19889` 或 `http://log.example.com:19889/ingest`）；
/// - 支持 UDP 收集端地址（仅填 IP 自动补默认端口 `:19888`，或 `ip:port` / `[ipv6]:port`）。
pub fn normalize_dev_log_sink_addr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let scheme_len = if lower.starts_with("https://") { 8 } else { 7 };
        let scheme = &lower[..scheme_len];
        let rest = trimmed[scheme_len..].trim_end_matches('/');
        if rest.is_empty() {
            return None;
        }
        return Some(format!("{scheme}{rest}"));
    }
    if trimmed.parse::<SocketAddr>().is_ok() {
        return Some(trimmed.to_owned());
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        return Some(format!("{trimmed}:{DEFAULT_DEV_LOG_PORT}"));
    }
    if trimmed.contains(':') {
        // 裸 IPv6 地址（如 `fe80::1`）或多个冒号时包裹方括号，否则视为 `host:port`。
        if trimmed.matches(':').count() > 1 {
            return Some(format!("[{trimmed}]:{DEFAULT_DEV_LOG_PORT}"));
        }
        return Some(trimmed.to_owned());
    }
    Some(format!("{trimmed}:{DEFAULT_DEV_LOG_PORT}"))
}

fn parse_http_sink_target(normalized: &str, token: Option<String>) -> Result<HttpSinkTarget, String> {
    if normalized.starts_with("https://") {
        return Err(
            "当前实时日志收集器使用轻量 HTTP 协议，请将地址改为 http://<服务器IP>:19889（或 UDP <服务器IP>:19888）"
                .to_owned(),
        );
    }
    let rest = normalized
        .strip_prefix("http://")
        .ok_or_else(|| format!("无效的 HTTP 收集端地址：{normalized}"))?;
    let (authority, raw_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let authority = authority.trim();
    if authority.is_empty() {
        return Err(format!("HTTP 收集端地址缺少主机：{normalized}"));
    }

    let (connect_addr, host_header) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket
            .find(']')
            .ok_or_else(|| format!("HTTP 收集端 IPv6 地址格式错误：{normalized}"))?;
        let ipv6 = &after_bracket[..end];
        let after = &after_bracket[(end + 1)..];
        if let Some(port_str) = after.strip_prefix(':') {
            let port: u16 = port_str
                .parse()
                .map_err(|_| format!("无效的 HTTP 端口：{port_str}"))?;
            (format!("[{ipv6}]:{port}"), format!("[{ipv6}]:{port}"))
        } else {
            (
                format!("[{ipv6}]:{DEFAULT_DEV_LOG_HTTP_PORT}"),
                format!("[{ipv6}]:{DEFAULT_DEV_LOG_HTTP_PORT}"),
            )
        }
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("无效的 HTTP 端口：{port_str}"))?;
        (
            format!("{host}:{port}"),
            if port == 80 {
                host.to_owned()
            } else {
                format!("{host}:{port}")
            },
        )
    } else {
        (
            format!("{authority}:{DEFAULT_DEV_LOG_HTTP_PORT}"),
            format!("{authority}:{DEFAULT_DEV_LOG_HTTP_PORT}"),
        )
    };

    let clean_path = raw_path.trim_end_matches('/');
    let (ingest_path, ping_path) = if clean_path.is_empty() {
        ("/ingest".to_owned(), "/ping".to_owned())
    } else if let Some(prefix) = clean_path.strip_suffix("/ingest") {
        (clean_path.to_owned(), format!("{prefix}/ping"))
    } else {
        (format!("{clean_path}/ingest"), format!("{clean_path}/ping"))
    };

    Ok(HttpSinkTarget {
        connect_addr,
        host_header,
        ingest_path,
        ping_path,
        token: token
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()),
    })
}

fn resolve_sink_target(raw: &str, token: Option<&str>) -> Option<DevLogSinkTarget> {
    let normalized = normalize_dev_log_sink_addr(raw)?;
    if normalized.starts_with("http://") || normalized.starts_with("https://") {
        return parse_http_sink_target(&normalized, token.map(str::to_owned))
            .ok()
            .map(DevLogSinkTarget::Http);
    }
    if let Ok(sock) = normalized.parse::<SocketAddr>() {
        return Some(DevLogSinkTarget::Udp(sock));
    }
    normalized
        .to_socket_addrs()
        .ok()?
        .next()
        .map(DevLogSinkTarget::Udp)
}

/// 热更新当前进程的开发者实时日志转发配置（无需重启立即生效，兼容无令牌旧调用）。
pub fn configure_dev_log_stream(enabled: bool, sink_addr: &str, role: &str) {
    configure_dev_log_stream_with_token(enabled, sink_addr, None, role);
}

/// 热更新当前进程的开发者实时日志转发配置（支持局域网 UDP 与云端 HTTP 批量 + 可选 `X-Log-Token`）。
pub fn configure_dev_log_stream_with_token(
    enabled: bool,
    sink_addr: &str,
    token: Option<&str>,
    role: &str,
) {
    let normalized = normalize_dev_log_sink_addr(sink_addr).unwrap_or_default();
    let resolved = if enabled {
        resolve_sink_target(&normalized, token)
    } else {
        None
    };
    {
        let mut cfg = runtime_config()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        cfg.sink_addr_raw = normalized;
        cfg.target = resolved.clone();
        if !role.trim().is_empty() {
            cfg.role = role.trim().to_owned();
        }
    }
    let active = enabled && resolved.is_some();
    if active {
        let _ = ensure_sender_thread();
    }
    DEV_LOG_ENABLED.store(active, Ordering::Release);
}

/// 读取当前进程实时日志转发状态与规整化后的收集端地址。
pub fn dev_log_stream_config_snapshot() -> (bool, String) {
    let cfg = runtime_config()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    (
        DEV_LOG_ENABLED.load(Ordering::Acquire),
        cfg.sink_addr_raw.clone(),
    )
}

/// 将单条已脱敏运行日志行非阻塞转发至开发者日志收集端（未开启时仅 1 次原子读）。
pub(crate) fn forward_sanitized_log_line(sanitized_line: &str) {
    if !DEV_LOG_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let role = runtime_config()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .role
        .clone();
    let env = DevLogEnvelope::LogLine {
        ts_utc: Utc::now().to_rfc3339(),
        host: local_host_name().to_owned(),
        role,
        pid: std::process::id(),
        line: sanitized_line.to_owned(),
    };
    let _ = ensure_sender_thread().try_send(env);
}

/// 记录一条结构化用户操作/功能生效审计轨迹：
/// 1. 始终落入进程内存环形缓冲（供「导出诊断日志」完整附带 `action_traces`）；
/// 2. 同步打一条结构化 `tracing::info!` 落入本地 `desktop.log` / `host.log`；
/// 3. 若开启开发者实时日志转发，立即以非阻塞方式实时推送至局域网/云端收集端。
pub fn record_action_trace(input: ActionTraceInput) {
    let role = runtime_config()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .role
        .clone();
    let seq = ACTION_TRACE_SEQ.fetch_add(1, Ordering::Relaxed);
    let record = ActionTraceRecord {
        seq,
        ts_utc: Utc::now().to_rfc3339(),
        host: local_host_name().to_owned(),
        role: role.clone(),
        session_id: input.session_id,
        category: input.category.to_owned(),
        action: input.action.to_owned(),
        requested: sanitize_diagnostic_text(&input.requested),
        applied: sanitize_diagnostic_text(&input.applied),
        status: input.status,
        reason: input.reason.map(|r| sanitize_diagnostic_text(&r)),
        link_context: input.link_context.map(|c| sanitize_diagnostic_text(&c)),
    };

    tracing::info!(
        seq = record.seq,
        category = %record.category,
        action = %record.action,
        status = record.status.short_label(),
        requested = %record.requested,
        applied = %record.applied,
        reason = record.reason.as_deref().unwrap_or(""),
        link = record.link_context.as_deref().unwrap_or(""),
        "操作审计轨迹"
    );

    {
        let mut ring = action_trace_ring()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if ring.len() >= ACTION_TRACE_RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(record.clone());
    }

    if DEV_LOG_ENABLED.load(Ordering::Relaxed) {
        let env = DevLogEnvelope::ActionTrace {
            host: local_host_name().to_owned(),
            role,
            pid: std::process::id(),
            record,
        };
        let _ = ensure_sender_thread().try_send(env);
    }
}

/// 读取进程内存环形缓冲中最近的用户操作/功能生效审计轨迹。
pub fn recent_action_traces(max_records: usize) -> Vec<ActionTraceRecord> {
    if max_records == 0 {
        return Vec::new();
    }
    let ring = action_trace_ring()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let skip = ring.len().saturating_sub(max_records);
    ring.iter().skip(skip).cloned().collect()
}

/// 非阻塞推送一条周期性链路/编解码遥测快照至开发者日志收集端（未开启时零开销返回）。
pub fn emit_dev_telemetry_snapshot(session_id: &str, summary: &str, mut metrics: Value) {
    if !DEV_LOG_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    sanitize_diagnostic_json(&mut metrics);
    let role = runtime_config()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .role
        .clone();
    let env = DevLogEnvelope::TelemetrySnapshot {
        ts_utc: Utc::now().to_rfc3339(),
        host: local_host_name().to_owned(),
        role,
        pid: std::process::id(),
        session_id: session_id.to_owned(),
        summary: sanitize_diagnostic_text(summary),
        metrics,
    };
    let _ = ensure_sender_thread().try_send(env);
}

/// 向目标日志收集端发送探测（兼容无令牌旧调用）。
pub fn test_dev_log_sink(sink_addr: &str, role: &str) -> Result<String, String> {
    test_dev_log_sink_with_token(sink_addr, None, role)
}

/// 向目标日志收集端发送 UDP `Ping` 或 HTTP `POST /ping` 并等待 `NNDESK_LOG_ACK`，核验真实可达性与鉴权状态。
pub fn test_dev_log_sink_with_token(
    sink_addr: &str,
    token: Option<&str>,
    role: &str,
) -> Result<String, String> {
    let normalized = normalize_dev_log_sink_addr(sink_addr)
        .ok_or_else(|| "请先填写日志收集端地址（如 192.0.2.10:19888 或 http://log.example.com:19889）".to_owned())?;
    let ping = DevLogEnvelope::Ping {
        ts_utc: Utc::now().to_rfc3339(),
        host: local_host_name().to_owned(),
        role: role.to_owned(),
        pid: std::process::id(),
    };
    let bytes = serde_json::to_vec(&ping).map_err(|e| format!("序列化探针失败：{e}"))?;

    if normalized.starts_with("http://") || normalized.starts_with("https://") {
        let http = parse_http_sink_target(&normalized, token.map(str::to_owned))?;
        let started = Instant::now();
        let (status, resp_body) =
            http_post_json(&http, &http.ping_path, &bytes, HTTP_POST_TIMEOUT)?;
        return match status {
            200 if resp_body.starts_with(DEV_LOG_PING_ACK) => Ok(format!(
                "云端 HTTP 收集端 {} 连通正常（RTT {} ms），支持跨公网批量可靠上报",
                http.connect_addr,
                started.elapsed().as_millis()
            )),
            401 => Err(
                "HTTP 收集端鉴权失败（401 Unauthorized），请检查 Token 是否与服务端 NNDESK_LOG_TOKEN 一致"
                    .to_owned(),
            ),
            429 => Err("HTTP 收集端触发限流（429 Too Many Requests），请稍后重试".to_owned()),
            other => Err(format!(
                "HTTP 收集端 {} 返回异常状态码 {other}，请确认端口运行的是新版 nndesk-log-collector",
                http.connect_addr
            )),
        };
    }

    let target = match resolve_sink_target(&normalized, token) {
        Some(DevLogSinkTarget::Udp(addr)) => addr,
        _ => return Err(format!("无法解析收集端地址：{normalized}")),
    };
    let bind_addr = match target {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let sock = UdpSocket::bind(bind_addr).map_err(|e| format!("创建 UDP 探测套接字失败：{e}"))?;
    let _ = sock.set_read_timeout(Some(Duration::from_millis(1200)));
    let started = Instant::now();
    sock.send_to(&bytes, target)
        .map_err(|e| format!("向 {target} 发送探测包失败：{e}"))?;
    let mut buf = [0u8; 64];
    match sock.recv_from(&mut buf) {
        Ok((n, from)) if buf[..n].starts_with(DEV_LOG_PING_ACK) => Ok(format!(
            "UDP 收集端 {from} 连通正常（RTT {} ms），实时日志可正常接收",
            started.elapsed().as_millis()
        )),
        Ok((n, from)) => Err(format!(
            "收到来自 {from} 的非预期回包（{n} 字节），请确认目标端口运行的是 nndesk-log-collector"
        )),
        Err(err) => Err(format!(
            "1.2s 内未收到 {target} 确认回包（{err}），请确认收集端 nndesk-log-collector 已启动且防火墙放行 UDP 端口"
        )),
    }
}
