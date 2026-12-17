//! 脱敏只追加审计日志（`mcp_audit.jsonl`）：精确按键名脱敏机密字段，保留普通路径如 `spinning.png`。

// @author kongweiguang
use std::{fs::OpenOptions, io::Write, path::Path};

use chrono::Utc;
use serde_json::{Map, Value, json};

/// 判断 JSON 键名是否为敏感凭据键（精确词法匹配，绝不误伤 `spinning.png` 等路径值）。
fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password"
            | "text"
            | "key"
            | "command"
            | "idempotency_key"
            | "passphrase"
            | "pin"
            | "security_pin"
            | "temporary_pin"
            | "access_token"
            | "auth_token"
            | "bearer_token"
            | "secret"
            | "private_key"
            | "api_key"
    )
}

/// 递归脱敏任意 JSON 参数值。
pub fn redact_sensitive_audit_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_owned()));
                } else {
                    out.insert(k.clone(), redact_sensitive_audit_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(redact_sensitive_audit_value).collect())
        }
        other => other.clone(),
    }
}

/// 向 `audit_path` 追加单行 JSONL 审计记录。
pub fn append_audit_record(
    audit_path: &Path,
    tool: &str,
    args: &Value,
    outcome: &str,
) -> std::io::Result<()> {
    if let Some(parent) = audit_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(audit_path)?;
    let entry = json!({
        "ts": Utc::now().to_rfc3339(),
        "tool": tool,
        "args": redact_sensitive_audit_value(args),
        "outcome": outcome,
    });
    writeln!(file, "{entry}")
}
