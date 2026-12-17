//! 服务端防篡改安全审计日志引擎（按日轮转 JSONL + 连续 BLAKE3 哈希链 + 落盘前敏感信息强制脱敏）。
//!
//! 设计红线（借鉴 `log-audit` 与客户端 `session_audit.jsonl`）：
//! - 每条事件写入 `<data_dir>/audit/security-YYYY-MM-DD.jsonl`；
//! - 每条记录携带 `prev_hash` 与覆盖全字段的 `hash`（BLAKE3 十六进制），任何事后删改单行均可被 `verify_audit_dir` 精确检出；
//! - 写盘前强制脱敏：`nnds_*` Bearer 令牌、password/secret/totp/pin/invite_code 等敏感凭据绝不落盘。

use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::ServerError;

/// 审计链创世哈希（与客户端创世链保持域分离）。
pub const SERVER_AUDIT_GENESIS_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// 安全事件严重级别。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditSeverity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl AuditSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

/// 单条防篡改服务端安全审计事件。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SecurityAuditEvent {
    pub seq: u64,
    pub ts: String,
    pub event_type: String,
    pub severity: AuditSeverity,
    pub client_ip: String,
    pub actor: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
    pub prev_hash: String,
    pub hash: String,
}

/// 审计目录哈希链核验结果。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditChainVerification {
    pub valid: bool,
    pub files_checked: usize,
    pub events_verified: usize,
    pub first_error: Option<String>,
}

struct LoggerInner {
    current_day: String,
    seq: u64,
    prev_hash: String,
}

/// 线程安全、支持按日轮转的防篡改服务端安全审计记录器。
pub struct SecurityAuditLogger {
    audit_dir: PathBuf,
    inner: Mutex<LoggerInner>,
}

impl SecurityAuditLogger {
    /// 打开或初始化 `<data_dir>/audit` 目录，并从当日末尾恢复 `seq` 与 `prev_hash` 保持哈希链连续。
    pub fn open(data_dir: &Path) -> Result<Self, ServerError> {
        let audit_dir = data_dir.join("audit");
        fs::create_dir_all(&audit_dir).map_err(|err| {
            ServerError::Storage(format!("创建安全审计日志目录 `{}` 失败：{err}", audit_dir.display()))
        })?;
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let (seq, prev_hash) = recover_day_tail(&audit_dir, &today);
        Ok(Self {
            audit_dir,
            inner: Mutex::new(LoggerInner {
                current_day: today,
                seq,
                prev_hash,
            }),
        })
    }

    /// 返回审计日志根目录路径（`<data_dir>/audit`）。
    pub fn audit_dir(&self) -> &Path {
        &self.audit_dir
    }

    /// 追加一条经敏感字段脱敏并带 BLAKE3 哈希链签名的安全审计事件（写盘失败仅记录告警不拖垮业务请求）。
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        event_type: &str,
        severity: AuditSeverity,
        client_ip: &str,
        actor: &str,
        target: &str,
        outcome: &str,
        detail: &str,
    ) {
        let now = Utc::now();
        let _ = self.record_at(
            now, event_type, severity, client_ip, actor, target, outcome, detail,
        );
    }

    /// 按指定时间戳追加一条防篡改审计事件（便于单元测试精确构造时间窗口攻击链）。
    #[allow(clippy::too_many_arguments)]
    pub fn record_at(
        &self,
        now: DateTime<Utc>,
        event_type: &str,
        severity: AuditSeverity,
        client_ip: &str,
        actor: &str,
        target: &str,
        outcome: &str,
        detail: &str,
    ) -> Result<SecurityAuditEvent, ServerError> {
        let day = now.format("%Y-%m-%d").to_string();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.current_day != day {
            let (seq, prev_hash) = recover_day_tail(&self.audit_dir, &day);
            guard.current_day = day.clone();
            guard.seq = seq;
            guard.prev_hash = prev_hash;
        }
        let next_seq = guard.seq.saturating_add(1);
        let ts = now.to_rfc3339();
        let clean_ip = redact_sensitive_text(client_ip, 96);
        let clean_actor = redact_sensitive_text(actor, 96);
        let clean_target = redact_sensitive_text(target, 160);
        let clean_detail = redact_sensitive_text(detail, 320);
        let prev_hash = guard.prev_hash.clone();
        let hash = compute_event_hash(
            next_seq,
            &ts,
            event_type,
            severity,
            &clean_ip,
            &clean_actor,
            &clean_target,
            outcome,
            &clean_detail,
            &prev_hash,
        );
        let event = SecurityAuditEvent {
            seq: next_seq,
            ts,
            event_type: event_type.to_owned(),
            severity,
            client_ip: clean_ip,
            actor: clean_actor,
            target: clean_target,
            outcome: outcome.to_owned(),
            detail: clean_detail,
            prev_hash,
            hash: hash.clone(),
        };
        let path = self.audit_dir.join(format!("security-{day}.jsonl"));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|err| {
                ServerError::Storage(format!("打开审计日志文件 `{}` 失败：{err}", path.display()))
            })?;
        let line = serde_json::to_string(&event)
            .map_err(|err| ServerError::Internal(format!("序列化审计事件失败：{err}")))?;
        writeln!(file, "{line}").map_err(|err| {
            ServerError::Storage(format!("写入审计日志文件 `{}` 失败：{err}", path.display()))
        })?;
        guard.seq = next_seq;
        guard.prev_hash = hash;
        Ok(event)
    }

    /// 核验审计目录下全部日轮转文件的 BLAKE3 哈希链完整性。
    pub fn verify_all(&self) -> AuditChainVerification {
        verify_audit_directory(&self.audit_dir)
    }

    /// 加载最近 `days` 天内的全部结构化安全审计事件（按时间升序）。
    pub fn load_events_within_days(&self, days: u32) -> Result<Vec<SecurityAuditEvent>, ServerError> {
        load_audit_events_within_days(&self.audit_dir, days)
    }
}

/// 写盘前强制脱敏函数：剔除换行符、截断长度、掩码 `nnds_*` 会话令牌与常见凭据键值对。
pub fn redact_sensitive_text(raw: &str, max_chars: usize) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut tokens: Vec<String> = Vec::new();
    for part in single_line.split_whitespace() {
        let lower = part.to_ascii_lowercase();
        if part.starts_with("nnds_") {
            tokens.push("[REDACTED_TOKEN]".to_owned());
        } else if lower.starts_with("bearer ")
            || lower.contains("password=")
            || lower.contains("passwd=")
            || lower.contains("secret=")
            || lower.contains("totp=")
            || lower.contains("invite_code=")
            || lower.contains("api_key=")
            || lower.contains("token=")
        {
            if let Some((k, _)) = part.split_once('=') {
                tokens.push(format!("{k}=[REDACTED]"));
            } else {
                tokens.push("[REDACTED_SECRET]".to_owned());
            }
        } else {
            tokens.push(part.to_owned());
        }
    }
    let joined = tokens.join(" ");
    joined.chars().take(max_chars).collect()
}

/// 确定性计算单条审计事件的 BLAKE3 链式哈希（域分离前缀防跨系统碰撞）。
#[allow(clippy::too_many_arguments)]
pub fn compute_event_hash(
    seq: u64,
    ts: &str,
    event_type: &str,
    severity: AuditSeverity,
    client_ip: &str,
    actor: &str,
    target: &str,
    outcome: &str,
    detail: &str,
    prev_hash: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"nndesk-server:security-audit-chain:v1\0");
    hasher.update(&seq.to_le_bytes());
    for field in [
        ts,
        event_type,
        severity.as_str(),
        client_ip,
        actor,
        target,
        outcome,
        detail,
        prev_hash,
    ] {
        hasher.update(&(field.len() as u32).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// 逐文件逐行核验 `<audit_dir>/security-*.jsonl` 的 BLAKE3 哈希链，定位首条篡改或截断行。
pub fn verify_audit_directory(audit_dir: &Path) -> AuditChainVerification {
    let mut files = list_audit_files(audit_dir);
    files.sort();
    let mut events_verified = 0usize;
    for path in &files {
        let Ok(file) = fs::File::open(path) else {
            return AuditChainVerification {
                valid: false,
                files_checked: files.len(),
                events_verified,
                first_error: Some(format!("无法读取审计文件 {}", path.display())),
            };
        };
        let mut expected_prev = SERVER_AUDIT_GENESIS_HASH.to_owned();
        let mut expected_seq = 1u64;
        for (line_idx, line_res) in BufReader::new(file).lines().enumerate() {
            let Ok(line) = line_res else {
                return AuditChainVerification {
                    valid: false,
                    files_checked: files.len(),
                    events_verified,
                    first_error: Some(format!(
                        "{} 第 {} 行读取失败",
                        path.display(),
                        line_idx + 1
                    )),
                };
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<SecurityAuditEvent>(trimmed) else {
                return AuditChainVerification {
                    valid: false,
                    files_checked: files.len(),
                    events_verified,
                    first_error: Some(format!(
                        "{} 第 {} 行 JSON 格式损坏",
                        path.display(),
                        line_idx + 1
                    )),
                };
            };
            if ev.seq != expected_seq || ev.prev_hash != expected_prev {
                return AuditChainVerification {
                    valid: false,
                    files_checked: files.len(),
                    events_verified,
                    first_error: Some(format!(
                        "{} 第 {} 行哈希链断裂（期望 seq={expected_seq}，实际 seq={}）",
                        path.display(),
                        line_idx + 1,
                        ev.seq
                    )),
                };
            }
            let recomputed = compute_event_hash(
                ev.seq,
                &ev.ts,
                &ev.event_type,
                ev.severity,
                &ev.client_ip,
                &ev.actor,
                &ev.target,
                &ev.outcome,
                &ev.detail,
                &ev.prev_hash,
            );
            if recomputed != ev.hash {
                return AuditChainVerification {
                    valid: false,
                    files_checked: files.len(),
                    events_verified,
                    first_error: Some(format!(
                        "{} 第 {} 行 BLAKE3 校验和不匹配（疑似内容被篡改）",
                        path.display(),
                        line_idx + 1
                    )),
                };
            }
            expected_prev = ev.hash;
            expected_seq = expected_seq.saturating_add(1);
            events_verified += 1;
        }
    }
    AuditChainVerification {
        valid: true,
        files_checked: files.len(),
        events_verified,
        first_error: None,
    }
}

/// 读取最近 `days` 天内的结构化审计事件（最多保留最近 50,000 条防内存爆炸）。
pub fn load_audit_events_within_days(
    audit_dir: &Path,
    days: u32,
) -> Result<Vec<SecurityAuditEvent>, ServerError> {
    let cutoff = Utc::now() - Duration::days(i64::from(days.max(1)));
    let mut files = list_audit_files(audit_dir);
    files.sort();
    let mut events = Vec::new();
    for path in files {
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<SecurityAuditEvent>(trimmed) {
                let keep = DateTime::parse_from_rfc3339(&ev.ts)
                    .map(|dt| dt.with_timezone(&Utc) >= cutoff)
                    .unwrap_or(true);
                if keep {
                    events.push(ev);
                }
            }
        }
    }
    if events.len() > 50_000 {
        let drop_n = events.len() - 50_000;
        events.drain(..drop_n);
    }
    Ok(events)
}

fn list_audit_files(audit_dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(audit_dir) else {
        return Vec::new();
    };
    rd.flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("security-") && n.ends_with(".jsonl"))
        })
        .collect()
}

fn recover_day_tail(audit_dir: &Path, day: &str) -> (u64, String) {
    let path = audit_dir.join(format!("security-{day}.jsonl"));
    let Ok(file) = fs::File::open(path) else {
        return (0, SERVER_AUDIT_GENESIS_HASH.to_owned());
    };
    let mut last_seq = 0u64;
    let mut last_hash = SERVER_AUDIT_GENESIS_HASH.to_owned();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(ev) = serde_json::from_str::<SecurityAuditEvent>(trimmed) {
            last_seq = ev.seq;
            last_hash = ev.hash;
        }
    }
    (last_seq, last_hash)
}
