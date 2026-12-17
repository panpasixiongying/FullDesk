//! nnDesk-Pro 局域网/公网双模实时开发者日志收集端（`nndesk-log-collector`）：
//! - 单二进制零重依赖，同时支持：
//!   1. UDP 监听（默认 `0.0.0.0:19888`），100% 兼容旧版/局域网客户端实时单包推送与 `Ping -> NNDESK_LOG_ACK`；
//!   2. 轻量 HTTP/1.1 批量接入（默认 `0.0.0.0:19889`：`GET /health`、`POST /ping`、`POST /ingest`），
//!      支持 `X-Log-Token` 鉴权与 JSON 数组 / NDJSON 批量写入，适合跨公网与穿透企业防火墙；
//! - 生产级自运维能力：跨零点自动切换 `YYYYMMDD/` 目录、按天自动清理历史日志（`--retain-days`）、
//!   单日写入上限保护（`--max-daily-mb`）、单源 IP 令牌桶限流（`--rate-limit`）与公网扫描垃圾包丢弃（`--drop-invalid-udp`）。

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use chrono::{Duration as ChronoDuration, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT_UDP_PORT: u16 = 19888;
const DEFAULT_HTTP_PORT: u16 = 19889;
const DEV_LOG_PING_ACK: &[u8] = b"NNDESK_LOG_ACK";
const DEFAULT_RETAIN_DAYS: u64 = 7;
const DEFAULT_MAX_DAILY_MB: u64 = 256;
const DEFAULT_RATE_LIMIT_PER_SEC: u32 = 300;
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
const MAX_HTTP_CONCURRENCY: usize = 32;
const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
struct CollectorConfig {
    udp_bind: String,
    http_bind: Option<String>,
    out_dir: PathBuf,
    retain_days: u64,
    max_daily_mb: u64,
    rate_limit_per_sec: u32,
    token: Option<String>,
    require_udp_token: bool,
    drop_invalid_udp: bool,
    quiet: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionTraceStatus {
    Requested,
    Applied,
    Fallback,
    Rejected,
    Failed,
}

impl ActionTraceStatus {
    const fn short_label(self) -> &'static str {
        match self {
            Self::Requested => "REQUESTED",
            Self::Applied => "APPLIED",
            Self::Fallback => "FALLBACK",
            Self::Rejected => "REJECTED",
            Self::Failed => "FAILED",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct ActionTraceRecord {
    seq: u64,
    ts_utc: String,
    host: String,
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    category: String,
    action: String,
    requested: String,
    applied: String,
    status: ActionTraceStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link_context: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CollectorEnvelope {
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

#[derive(Debug, Deserialize)]
struct AuthenticatedUdpEnvelope {
    #[serde(default)]
    token: Option<String>,
    event: CollectorEnvelope,
}

struct IpBucket {
    tokens: f64,
    last_refill: Instant,
}

struct RateLimiter {
    rate_per_sec: f64,
    burst: f64,
    buckets: HashMap<IpAddr, IpBucket>,
    last_prune: Instant,
}

impl RateLimiter {
    fn new(rate_per_sec: u32) -> Self {
        let rate = f64::from(rate_per_sec);
        Self {
            rate_per_sec: rate,
            burst: (rate * 2.0).max(20.0),
            buckets: HashMap::new(),
            last_prune: Instant::now(),
        }
    }

    fn allow(&mut self, ip: IpAddr, cost: u32) -> bool {
        if self.rate_per_sec <= 0.0 {
            return true;
        }
        let now = Instant::now();
        if self.buckets.len() > 256 && self.last_prune.elapsed() >= Duration::from_secs(60) {
            self.buckets
                .retain(|_, b| now.duration_since(b.last_refill) < Duration::from_secs(300));
            self.last_prune = now;
        }
        let bucket = self.buckets.entry(ip).or_insert_with(|| IpBucket {
            tokens: self.burst,
            last_refill: now,
        });
        let elapsed = now.duration_since(bucket.last_refill).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.rate_per_sec).min(self.burst);
        bucket.last_refill = now;
        let needed = f64::from(cost.max(1));
        if bucket.tokens >= needed {
            bucket.tokens -= needed;
            true
        } else {
            false
        }
    }
}

struct DailyLogSink {
    out_dir: PathBuf,
    retain_days: u64,
    max_daily_bytes: u64,
    quiet: bool,
    active_day: String,
    jsonl_file: Option<File>,
    readable_file: Option<File>,
    written_bytes_today: u64,
    cap_warned: bool,
}

impl DailyLogSink {
    fn new(out_dir: PathBuf, retain_days: u64, max_daily_mb: u64, quiet: bool) -> Result<Self, String> {
        let mut sink = Self {
            out_dir,
            retain_days,
            max_daily_bytes: max_daily_mb.saturating_mul(1024 * 1024),
            quiet,
            active_day: String::new(),
            jsonl_file: None,
            readable_file: None,
            written_bytes_today: 0,
            cap_warned: false,
        };
        sink.ensure_today()?;
        Ok(sink)
    }

    fn ensure_today(&mut self) -> Result<(), String> {
        let today = Local::now().format("%Y%m%d").to_string();
        if self.active_day == today && self.jsonl_file.is_some() && self.readable_file.is_some() {
            return Ok(());
        }
        let day_dir = self.out_dir.join(&today);
        fs::create_dir_all(&day_dir)
            .map_err(|err| format!("创建日志输出目录 {} 失败：{err}", day_dir.display()))?;
        let jsonl_path = day_dir.join("merged-timeline.jsonl");
        let readable_path = day_dir.join("readable.log");

        let jsonl_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&jsonl_path)
            .map_err(|err| format!("打开 {} 失败：{err}", jsonl_path.display()))?;
        let readable_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&readable_path)
            .map_err(|err| format!("打开 {} 失败：{err}", readable_path.display()))?;

        let existing_bytes = jsonl_file.metadata().map(|m| m.len()).unwrap_or(0)
            + readable_file.metadata().map(|m| m.len()).unwrap_or(0);

        let rotated = !self.active_day.is_empty() && self.active_day != today;
        self.active_day = today.clone();
        self.jsonl_file = Some(jsonl_file);
        self.readable_file = Some(readable_file);
        self.written_bytes_today = existing_bytes;
        self.cap_warned = false;

        if rotated {
            println!("[collector] 跨天自动轮转日志目录 -> {}", day_dir.display());
        }
        self.cleanup_old_days();
        Ok(())
    }

    fn cleanup_old_days(&self) {
        if self.retain_days == 0 {
            return;
        }
        let today_date = Local::now().date_naive();
        let cutoff = today_date - ChronoDuration::days(self.retain_days as i64);
        let Ok(entries) = fs::read_dir(&self.out_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.len() != 8 || !name.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(date) = NaiveDate::parse_from_str(name, "%Y%m%d")
                && date < cutoff
            {
                if let Err(err) = fs::remove_dir_all(&path) {
                    eprintln!("[collector] 清理过期日志目录 {} 失败：{err}", path.display());
                } else {
                    println!("[collector] 已清理过期日志目录 {}", path.display());
                }
            }
        }
    }

    fn check_quota(&mut self, incoming_bytes: usize) -> bool {
        if self.max_daily_bytes == 0 {
            return true;
        }
        if self
            .written_bytes_today
            .saturating_add(incoming_bytes as u64)
            <= self.max_daily_bytes
        {
            return true;
        }
        if !self.cap_warned {
            self.cap_warned = true;
            eprintln!(
                "[collector] 今日日志写入已达上限 ({} MB)，当日后续写入将自动跳过直至跨天轮转",
                self.max_daily_bytes / (1024 * 1024)
            );
        }
        false
    }

    fn write_envelope(
        &mut self,
        src_ip: IpAddr,
        src_addr: &str,
        transport: &str,
        env: &CollectorEnvelope,
    ) -> bool {
        if self.ensure_today().is_err() {
            return false;
        }
        let now_local = Local::now().format("%H:%M:%S%.3f").to_string();
        let formatted = format_readable_line(&now_local, src_ip.to_string(), env);
        let wrapped = serde_json::json!({
            "received_at_local": now_local,
            "source_addr": src_addr,
            "transport": transport,
            "event": env,
        });
        let json_line = serde_json::to_string(&wrapped).unwrap_or_default();
        let est_bytes = formatted.len() + json_line.len() + 2;
        if !self.check_quota(est_bytes) {
            return false;
        }
        if !self.quiet {
            println!("{formatted}");
        }
        if let Some(ref mut f) = self.readable_file {
            let _ = writeln!(f, "{formatted}");
            let _ = f.flush();
        }
        if !json_line.is_empty()
            && let Some(ref mut f) = self.jsonl_file
        {
            let _ = writeln!(f, "{json_line}");
            let _ = f.flush();
        }
        self.written_bytes_today = self.written_bytes_today.saturating_add(est_bytes as u64);
        true
    }

    fn write_raw(&mut self, src_addr: &str, raw: &str) -> bool {
        if self.ensure_today().is_err() {
            return false;
        }
        let now_local = Local::now().format("%H:%M:%S%.3f").to_string();
        let line = format!("[{now_local}] [{src_addr}] [RAW] {raw}");
        if !self.check_quota(line.len() + 1) {
            return false;
        }
        if !self.quiet {
            println!("{line}");
        }
        if let Some(ref mut f) = self.readable_file {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
        self.written_bytes_today = self
            .written_bytes_today
            .saturating_add((line.len() + 1) as u64);
        true
    }

    fn status_snapshot(&self) -> (String, u64) {
        (self.active_day.clone(), self.written_bytes_today)
    }
}

struct CollectorState {
    config: CollectorConfig,
    sink: Mutex<DailyLogSink>,
    limiter: Mutex<RateLimiter>,
    accepted_events: AtomicU64,
    dropped_rate_limit: AtomicU64,
    dropped_unauthorized: AtomicU64,
    dropped_invalid: AtomicU64,
    dropped_quota: AtomicU64,
    active_http_conns: AtomicUsize,
}

impl CollectorState {
    fn allow_ip(&self, ip: IpAddr, cost: u32) -> bool {
        let mut limiter = self.limiter.lock().unwrap_or_else(|p| p.into_inner());
        limiter.allow(ip, cost)
    }

    fn token_matches(&self, provided: Option<&str>) -> bool {
        let Some(expected) = self.config.token.as_deref() else {
            return true;
        };
        let Some(actual) = provided else {
            return false;
        };
        constant_time_eq(expected.as_bytes(), actual.as_bytes())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_args() -> Result<Option<CollectorConfig>, String> {
    let mut cfg = CollectorConfig {
        udp_bind: format!("0.0.0.0:{DEFAULT_UDP_PORT}"),
        http_bind: Some(format!("0.0.0.0:{DEFAULT_HTTP_PORT}")),
        out_dir: PathBuf::from("collector-logs"),
        retain_days: DEFAULT_RETAIN_DAYS,
        max_daily_mb: DEFAULT_MAX_DAILY_MB,
        rate_limit_per_sec: DEFAULT_RATE_LIMIT_PER_SEC,
        token: std::env::var("NNDESK_LOG_TOKEN")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty()),
        require_udp_token: false,
        drop_invalid_udp: false,
        quiet: false,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "nndesk-log-collector - nnDesk-Pro 局域网/公网双模实时日志收集端\n\n用法:\n  nndesk-log-collector [选项]\n\n选项:\n  --bind <addr>          UDP 监听地址（默认 0.0.0.0:{DEFAULT_UDP_PORT}）\n  --http-bind <addr|off> HTTP/1.1 批量接入地址（默认 0.0.0.0:{DEFAULT_HTTP_PORT}，传 off 关闭）\n  --out <dir>            日志输出目录（默认 ./collector-logs）\n  --retain-days <n>      自动保留最近 N 天日志（默认 {DEFAULT_RETAIN_DAYS}，0=不清理）\n  --max-daily-mb <n>     单日最大写入 MB（默认 {DEFAULT_MAX_DAILY_MB}，0=不限）\n  --rate-limit <n>       单源 IP 每秒最大事件数（默认 {DEFAULT_RATE_LIMIT_PER_SEC}，0=不限）\n  --token <secret>       可选访问令牌（亦可读环境变量 NNDESK_LOG_TOKEN）\n  --require-udp-token    要求 UDP 包也携带 token（默认仅 HTTP 校验，兼容旧客户端）\n  --drop-invalid-udp     公网模式：静默丢弃非 JSON 扫描垃圾 UDP 包\n  --quiet                守护进程静默模式：仅落盘不逐条打印到 stdout\n"
                );
                return Ok(None);
            }
            "--bind" => {
                cfg.udp_bind = args
                    .next()
                    .ok_or_else(|| "--bind 缺少地址参数".to_owned())?;
            }
            "--http-bind" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--http-bind 缺少地址参数".to_owned())?;
                if v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("none") || v.is_empty() {
                    cfg.http_bind = None;
                } else {
                    cfg.http_bind = Some(v);
                }
            }
            "--out" => {
                let v = args.next().ok_or_else(|| "--out 缺少目录参数".to_owned())?;
                cfg.out_dir = PathBuf::from(v);
            }
            "--retain-days" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--retain-days 缺少数值参数".to_owned())?;
                cfg.retain_days = v
                    .parse::<u64>()
                    .map_err(|_| format!("无效的 --retain-days 数值：{v}"))?;
            }
            "--max-daily-mb" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--max-daily-mb 缺少数值参数".to_owned())?;
                cfg.max_daily_mb = v
                    .parse::<u64>()
                    .map_err(|_| format!("无效的 --max-daily-mb 数值：{v}"))?;
            }
            "--rate-limit" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--rate-limit 缺少数值参数".to_owned())?;
                cfg.rate_limit_per_sec = v
                    .parse::<u32>()
                    .map_err(|_| format!("无效的 --rate-limit 数值：{v}"))?;
            }
            "--token" => {
                let v = args.next().ok_or_else(|| "--token 缺少令牌参数".to_owned())?;
                let trimmed = v.trim().to_owned();
                cfg.token = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                };
            }
            "--require-udp-token" => cfg.require_udp_token = true,
            "--drop-invalid-udp" => cfg.drop_invalid_udp = true,
            "--quiet" => cfg.quiet = true,
            other => return Err(format!("未知参数：{other}（请使用 --help 查看用法）")),
        }
    }
    Ok(Some(cfg))
}

fn main() -> ExitCode {
    let config = match parse_args() {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let udp_socket = match UdpSocket::bind(&config.udp_bind) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("绑定 UDP 日志收集端口 {} 失败：{err}", config.udp_bind);
            return ExitCode::FAILURE;
        }
    };
    let udp_port = udp_socket
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(DEFAULT_UDP_PORT);

    let http_listener = match config.http_bind.as_deref() {
        Some(addr) => match TcpListener::bind(addr) {
            Ok(listener) => Some(listener),
            Err(err) => {
                eprintln!("绑定 HTTP 日志收集端口 {addr} 失败：{err}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let sink = match DailyLogSink::new(
        config.out_dir.clone(),
        config.retain_days,
        config.max_daily_mb,
        config.quiet,
    ) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let (active_day, _) = sink.status_snapshot();
    println!("============================================================");
    println!("  nnDesk-Pro 开发者实时日志收集端已启动（双模 UDP + HTTP）");
    println!("  UDP  监听地址: {}", config.udp_bind);
    println!(
        "  HTTP 监听地址: {}",
        config.http_bind.as_deref().unwrap_or("已关闭")
    );
    println!(
        "  输出目录/当日: {} / {}",
        config.out_dir.display(),
        active_day
    );
    println!(
        "  轮转清理策略 : retain={} 天, max_daily={} MB, rate_limit={}/s, token={}",
        config.retain_days,
        config.max_daily_mb,
        config.rate_limit_per_sec,
        if config.token.is_some() {
            "已启用"
        } else {
            "未启用"
        }
    );
    print_local_lan_hints(udp_port);
    println!("============================================================");

    let state = Arc::new(CollectorState {
        limiter: Mutex::new(RateLimiter::new(config.rate_limit_per_sec)),
        sink: Mutex::new(sink),
        config,
        accepted_events: AtomicU64::new(0),
        dropped_rate_limit: AtomicU64::new(0),
        dropped_unauthorized: AtomicU64::new(0),
        dropped_invalid: AtomicU64::new(0),
        dropped_quota: AtomicU64::new(0),
        active_http_conns: AtomicUsize::new(0),
    });

    if let Some(listener) = http_listener {
        let http_state = Arc::clone(&state);
        thread::spawn(move || run_http_server(listener, http_state));
    }

    run_udp_loop(udp_socket, state);
    ExitCode::SUCCESS
}

#[cfg(windows)]
fn print_local_lan_hints(udp_port: u16) {
    let env_diag = nndesk_infrastructure::collect_system_environment_diagnostics();
    let lan_ips: Vec<String> = env_diag
        .network_interfaces
        .into_iter()
        .filter(|iface| !iface.is_loopback && !iface.is_virtual_hint && iface.family == "IPv4")
        .map(|iface| format!("{}:{udp_port} ({})", iface.ip, iface.name))
        .collect();
    if !lan_ips.is_empty() {
        println!("  局域网客户端可将「开发者实时日志地址」填写为以下任一地址：");
        for ip in lan_ips {
            println!("    -> {ip}");
        }
    }
}

#[cfg(not(windows))]
fn print_local_lan_hints(_udp_port: u16) {}

fn run_udp_loop(socket: UdpSocket, state: Arc<CollectorState>) {
    let mut buf = [0u8; 8192];
    loop {
        let Ok((n, src)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let src_ip = src.ip();
        if !state.allow_ip(src_ip, 1) {
            state.dropped_rate_limit.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let payload = &buf[..n];
        let parsed = parse_udp_payload(payload);
        match parsed {
            Some((token, env)) => {
                if state.config.require_udp_token && !state.token_matches(token.as_deref()) {
                    state.dropped_unauthorized.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                if matches!(env, CollectorEnvelope::Ping { .. }) {
                    let _ = socket.send_to(DEV_LOG_PING_ACK, src);
                }
                let wrote = {
                    let mut sink = state.sink.lock().unwrap_or_else(|p| p.into_inner());
                    sink.write_envelope(src_ip, &src.to_string(), "udp", &env)
                };
                if wrote {
                    state.accepted_events.fetch_add(1, Ordering::Relaxed);
                } else {
                    state.dropped_quota.fetch_add(1, Ordering::Relaxed);
                }
            }
            None => {
                if state.config.drop_invalid_udp || state.config.require_udp_token {
                    state.dropped_invalid.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let raw = String::from_utf8_lossy(payload).trim().to_owned();
                if !raw.is_empty() {
                    let wrote = {
                        let mut sink = state.sink.lock().unwrap_or_else(|p| p.into_inner());
                        sink.write_raw(&src.to_string(), &raw)
                    };
                    if wrote {
                        state.accepted_events.fetch_add(1, Ordering::Relaxed);
                    } else {
                        state.dropped_quota.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

fn parse_udp_payload(payload: &[u8]) -> Option<(Option<String>, CollectorEnvelope)> {
    if let Ok(env) = serde_json::from_slice::<CollectorEnvelope>(payload) {
        return Some((None, env));
    }
    if let Ok(wrapper) = serde_json::from_slice::<AuthenticatedUdpEnvelope>(payload) {
        return Some((wrapper.token, wrapper.event));
    }
    None
}

struct ActiveConnGuard(Arc<CollectorState>);
impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.active_http_conns.fetch_sub(1, Ordering::AcqRel);
    }
}

fn run_http_server(listener: TcpListener, state: Arc<CollectorState>) {
    for stream in listener.incoming().flatten() {
        let prev = state.active_http_conns.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_HTTP_CONCURRENCY {
            state.active_http_conns.fetch_sub(1, Ordering::AcqRel);
            let mut s = stream;
            let _ = write_http_response(
                &mut s,
                "503 Service Unavailable",
                "application/json",
                br#"{"ok":false,"error":"too_many_connections"}"#,
            );
            continue;
        }
        let st = Arc::clone(&state);
        thread::spawn(move || {
            let _guard = ActiveConnGuard(Arc::clone(&st));
            handle_http_connection(stream, &st);
        });
    }
}

fn handle_http_connection(mut stream: TcpStream, state: &CollectorState) {
    let _ = stream.set_read_timeout(Some(HTTP_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_IO_TIMEOUT));
    let Ok(peer_addr) = stream.peer_addr() else {
        return;
    };
    let peer_ip = peer_addr.ip();
    let peer_str = peer_addr.to_string();

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let Some(method) = parts.next() else {
        return;
    };
    let Some(raw_target) = parts.next() else {
        return;
    };
    let (path, query_token) = split_path_and_token(raw_target);

    let mut total_header_bytes = request_line.len();
    let mut content_length: usize = 0;
    let mut header_token: Option<String> = None;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap_or(0);
        if n == 0 {
            return;
        }
        total_header_bytes = total_header_bytes.saturating_add(n);
        if total_header_bytes > MAX_HTTP_HEADER_BYTES {
            let _ = write_http_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                "application/json",
                br#"{"ok":false,"error":"headers_too_large"}"#,
            );
            return;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(usize::MAX);
            } else if key.eq_ignore_ascii_case("x-log-token") && !val.is_empty() {
                header_token = Some(val.to_owned());
            }
        }
    }

    if content_length > MAX_HTTP_BODY_BYTES {
        let _ = write_http_response(
            &mut stream,
            "413 Payload Too Large",
            "application/json",
            br#"{"ok":false,"error":"body_too_large"}"#,
        );
        return;
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        let _ = write_http_response(
            &mut stream,
            "400 Bad Request",
            "application/json",
            br#"{"ok":false,"error":"incomplete_body"}"#,
        );
        return;
    }

    if method == "GET" && path == "/health" {
        let (active_day, written_bytes_today) = {
            let sink = state.sink.lock().unwrap_or_else(|p| p.into_inner());
            sink.status_snapshot()
        };
        let resp = serde_json::json!({
            "ok": true,
            "active_day": active_day,
            "written_bytes_today": written_bytes_today,
            "accepted_events": state.accepted_events.load(Ordering::Relaxed),
            "dropped_rate_limit": state.dropped_rate_limit.load(Ordering::Relaxed),
            "dropped_unauthorized": state.dropped_unauthorized.load(Ordering::Relaxed),
            "dropped_invalid": state.dropped_invalid.load(Ordering::Relaxed),
            "dropped_quota": state.dropped_quota.load(Ordering::Relaxed),
            "token_required": state.config.token.is_some(),
        });
        let bytes = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
        let _ = write_http_response(&mut stream, "200 OK", "application/json", &bytes);
        return;
    }

    let provided_token = header_token.as_deref().or(query_token.as_deref());
    if !state.token_matches(provided_token) {
        state.dropped_unauthorized.fetch_add(1, Ordering::Relaxed);
        let _ = write_http_response(
            &mut stream,
            "401 Unauthorized",
            "application/json",
            br#"{"ok":false,"error":"unauthorized"}"#,
        );
        return;
    }

    if method == "POST" && path == "/ping" {
        if !state.allow_ip(peer_ip, 1) {
            state.dropped_rate_limit.fetch_add(1, Ordering::Relaxed);
            let _ = write_http_response(
                &mut stream,
                "429 Too Many Requests",
                "application/json",
                br#"{"ok":false,"error":"rate_limited"}"#,
            );
            return;
        }
        if !body.is_empty()
            && let Ok(env) = serde_json::from_slice::<CollectorEnvelope>(&body)
        {
            let mut sink = state.sink.lock().unwrap_or_else(|p| p.into_inner());
            if sink.write_envelope(peer_ip, &peer_str, "http", &env) {
                state.accepted_events.fetch_add(1, Ordering::Relaxed);
            }
        }
        let _ = write_http_response(&mut stream, "200 OK", "text/plain", DEV_LOG_PING_ACK);
        return;
    }

    if method == "POST" && (path == "/ingest" || path == "/api/v1/dev-logs/ingest") {
        let envelopes = parse_http_envelopes(&body);
        if envelopes.is_empty() {
            state.dropped_invalid.fetch_add(1, Ordering::Relaxed);
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                br#"{"ok":false,"error":"invalid_payload"}"#,
            );
            return;
        }
        let batch_len = envelopes.len().min(u32::MAX as usize) as u32;
        if !state.allow_ip(peer_ip, batch_len) {
            state
                .dropped_rate_limit
                .fetch_add(u64::from(batch_len), Ordering::Relaxed);
            let _ = write_http_response(
                &mut stream,
                "429 Too Many Requests",
                "application/json",
                br#"{"ok":false,"error":"rate_limited"}"#,
            );
            return;
        }

        let mut accepted = 0u64;
        let mut dropped = 0u64;
        {
            let mut sink = state.sink.lock().unwrap_or_else(|p| p.into_inner());
            for env in &envelopes {
                if sink.write_envelope(peer_ip, &peer_str, "http", env) {
                    accepted += 1;
                } else {
                    dropped += 1;
                }
            }
        }
        state
            .accepted_events
            .fetch_add(accepted, Ordering::Relaxed);
        if dropped > 0 {
            state.dropped_quota.fetch_add(dropped, Ordering::Relaxed);
        }
        let resp = serde_json::json!({
            "ok": true,
            "accepted": accepted,
            "dropped": dropped,
        });
        let bytes = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
        let _ = write_http_response(&mut stream, "200 OK", "application/json", &bytes);
        return;
    }

    let _ = write_http_response(
        &mut stream,
        "404 Not Found",
        "application/json",
        br#"{"ok":false,"error":"not_found"}"#,
    );
}

fn split_path_and_token(raw_target: &str) -> (&str, Option<String>) {
    let Some((path, query)) = raw_target.split_once('?') else {
        return (raw_target, None);
    };
    let mut token = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "token"
            && !v.is_empty()
        {
            token = Some(v.to_owned());
            break;
        }
    }
    (path, token)
}

fn parse_http_envelopes(body: &[u8]) -> Vec<CollectorEnvelope> {
    let trimmed = body
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|idx| &body[idx..])
        .unwrap_or(&[]);
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.first() == Some(&b'[')
        && let Ok(batch) = serde_json::from_slice::<Vec<CollectorEnvelope>>(trimmed)
    {
        return batch;
    }
    if let Ok(single) = serde_json::from_slice::<CollectorEnvelope>(trimmed) {
        return vec![single];
    }
    let mut out = Vec::new();
    for line in trimmed.split(|&b| b == b'\n') {
        let s = line
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .map(|idx| &line[idx..])
            .unwrap_or(&[]);
        if s.is_empty() {
            continue;
        }
        if let Ok(env) = serde_json::from_slice::<CollectorEnvelope>(s) {
            out.push(env);
        }
    }
    out
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn format_readable_line(now_local: &str, src_ip: String, env: &CollectorEnvelope) -> String {
    match env {
        CollectorEnvelope::Ping {
            host, role, pid, ..
        } => format!("[{now_local}] [{host}/{role}@{src_ip} pid={pid}] [PING] 收集端连通性探测成功"),
        CollectorEnvelope::LogLine {
            host, role, line, ..
        } => format!("[{now_local}] [{host}/{role}@{src_ip}] [LOG] {line}"),
        CollectorEnvelope::ActionTrace {
            host, role, record, ..
        } => {
            let reason = record
                .reason
                .as_deref()
                .filter(|r| !r.is_empty())
                .map(|r| format!(" reason=\"{r}\""))
                .unwrap_or_default();
            let link = record
                .link_context
                .as_deref()
                .filter(|l| !l.is_empty())
                .map(|l| format!(" link=[{l}]"))
                .unwrap_or_default();
            format!(
                "[{now_local}] [{host}/{role}@{src_ip}] [ACTION#{} {}] {}.{} req={} -> applied={}{}{}",
                record.seq,
                record.status.short_label(),
                record.category,
                record.action,
                record.requested,
                record.applied,
                reason,
                link
            )
        }
        CollectorEnvelope::TelemetrySnapshot {
            host,
            role,
            session_id,
            summary,
            ..
        } => {
            let short_sid: String = session_id.chars().take(8).collect();
            format!("[{now_local}] [{host}/{role}@{src_ip}] [TELEMETRY sid={short_sid}] {summary}")
        }
    }
}
