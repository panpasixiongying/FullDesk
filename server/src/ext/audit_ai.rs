//! AI 安全审计 5 步研判层（借鉴 `log-audit`「脚本做事实、AI 做研判 + 隐私不出境红线」）。
//!
//! 严格安全红线：
//! - 仅构造脱敏后的 `SanitizedAiAuditPayload`（事件类型计数、确定性告警摘要与 IOC 列表）提交模型；
//! - **原始日志行、明文密码、Bearer Token、PIN、TOTP 密钥与 OIDC 客户端密钥绝不进入请求体**；
//! - 未配置远端/本地模型时自动执行内置离线 5 步研判引擎，零外部依赖即可输出完整报告；
//! - 配置 OpenAI 兼容端点或本地 Ollama（如 `http://127.0.0.1:11434/v1`）时调用真实大模型执行深度研判，异常时自动回退离线研判不阻断审计。

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::ext::{
    audit_rules::DeterministicAuditSummary,
    security_audit::AuditSeverity,
};

/// 可选 AI 模型研判连接参数（支持本地 Ollama / DeepSeek / 通义 / OpenAI 兼容接口）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AiAuditModelConfig {
    pub endpoint: Option<String>,
    pub model: Option<String>,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
}

/// 严守隐私红线的脱敏提交载荷：绝不含原始日志行或任何认证凭据，仅含统计计数、规则发现与 IOC。
#[derive(Clone, Debug, Serialize)]
pub struct SanitizedAiAuditPayload {
    pub schema_version: &'static str,
    pub privacy_redline_enforced: bool,
    pub window_days: u32,
    pub chain_valid: bool,
    pub total_events: usize,
    pub event_type_counts: Vec<(String, usize)>,
    pub findings: Vec<SanitizedFindingItem>,
    pub top_iocs: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SanitizedFindingItem {
    pub rule_id: String,
    pub mitre_id: String,
    pub severity: &'static str,
    pub confidence: u8,
    pub title: String,
    pub summary: String,
    pub evidence_count: usize,
    pub affected_actors: Vec<String>,
    pub iocs: Vec<String>,
}

/// AI 5 步安全研判结构化结论。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiSecurityVerdict {
    pub mode: String,
    pub overall_risk: String,
    pub step1_false_positive_analysis: String,
    pub step2_compromise_assessment: String,
    pub step3_attack_chain_reconstruction: String,
    pub step4_blast_radius: String,
    pub step5_priority_remediation: Vec<String>,
    pub privacy_note: String,
}

/// 从确定性事实摘要构造严格脱敏的 AI 输入载荷（纯函数，可直接做红线单元测试）。
pub fn build_sanitized_ai_payload(summary: &DeterministicAuditSummary) -> SanitizedAiAuditPayload {
    let findings = summary
        .findings
        .iter()
        .take(25)
        .map(|f| SanitizedFindingItem {
            rule_id: f.rule_id.clone(),
            mitre_id: f.mitre_id.clone(),
            severity: f.severity.as_str(),
            confidence: f.confidence,
            title: f.title.clone(),
            summary: f.summary.clone(),
            evidence_count: f.evidence_count,
            affected_actors: f.affected_actors.clone(),
            iocs: f.iocs.clone(),
        })
        .collect();
    let top_iocs = summary
        .top_suspicious_ips
        .iter()
        .take(15)
        .map(|ip| format!("{} (risk={}, deny={})", ip.ip, ip.risk_score, ip.deny_events))
        .collect();
    SanitizedAiAuditPayload {
        schema_version: "nndesk-pro-audit-payload/v1",
        privacy_redline_enforced: true,
        window_days: summary.window_days,
        chain_valid: summary.chain_verification.valid,
        total_events: summary.total_events,
        event_type_counts: summary
            .event_type_counts
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect(),
        findings,
        top_iocs,
    }
}

/// 执行 5 步安全研判：若配置了有效 OpenAI 兼容/Ollama 端点则调用真实模型，否则或失败时回退内置离线专家引擎。
pub async fn run_ai_security_triage(
    summary: &DeterministicAuditSummary,
    ai_cfg: Option<&AiAuditModelConfig>,
) -> AiSecurityVerdict {
    let payload = build_sanitized_ai_payload(summary);
    if let Some(cfg) = ai_cfg
        && let Some(endpoint) = cfg
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
    {
        let model = cfg
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("qwen2.5:7b");
        if let Ok(verdict) =
            call_openai_compatible_triage(endpoint, model, cfg.api_key.as_deref(), &payload).await
        {
            return verdict;
        }
    }
    build_offline_five_step_verdict(summary)
}

/// 内置零外部依赖 5 步专家研判（保证离线/内网 Linux 服务器也能输出结构化 5 步安全结论）。
pub fn build_offline_five_step_verdict(summary: &DeterministicAuditSummary) -> AiSecurityVerdict {
    let has_critical = summary
        .findings
        .iter()
        .any(|f| f.severity == AuditSeverity::Critical);
    let has_high = summary
        .findings
        .iter()
        .any(|f| f.severity == AuditSeverity::High);
    let overall_risk = if !summary.chain_verification.valid || has_critical {
        "CRITICAL（严重）".to_owned()
    } else if has_high {
        "HIGH（高危）".to_owned()
    } else if !summary.findings.is_empty() {
        "MEDIUM（中危）".to_owned()
    } else {
        "LOW（健康）".to_owned()
    };

    let step1 = if summary.findings.is_empty() {
        format!(
            "在最近 {} 天共 {} 条事件中未触发异常安全规则，当前流量基线正常。",
            summary.window_days, summary.total_events
        )
    } else {
        let low_conf = summary.findings.iter().filter(|f| f.confidence < 85).count();
        format!(
            "共检出 {} 条确定性告警（高置信度 {} 条，需人工结合业务场景复核的潜在误报候选 {} 条，如移动网络切换触发的 Token IP 漂移或批量上线脚本）。",
            summary.findings.len(),
            summary.findings.len().saturating_sub(low_conf),
            low_conf
        )
    };

    let compromised_rules: Vec<&str> = summary
        .findings
        .iter()
        .filter(|f| {
            matches!(
                f.rule_id.as_str(),
                "RULE-AUTH-004" | "RULE-INTEGRITY-001"
            ) || f.title.contains("TOTP 2FA 验证失败")
        })
        .map(|f| f.title.as_str())
        .collect();
    let step2 = if compromised_rules.is_empty() {
        "未观测到明确的账号沦陷或日志篡改证据；所有已识别扫描/爆破均停留在认证或访问控制外围。".to_owned()
    } else {
        format!(
            "检测到高危沦陷/凭据泄露前兆（{} 项）：{}。需按最高优先级立刻止损！",
            compromised_rules.len(),
            compromised_rules.join("；")
        )
    };

    let mut phases = Vec::new();
    if summary
        .findings
        .iter()
        .any(|f| matches!(f.rule_id.as_str(), "RULE-ACL-001" | "RULE-RELAY-001"))
    {
        phases.push("外围侦察/中继探测（ACL/Stealth/Relay）");
    }
    if summary
        .findings
        .iter()
        .any(|f| matches!(f.rule_id.as_str(), "RULE-AUTH-001" | "RULE-AUTH-002"))
    {
        phases.push("认证面凭据攻击（暴力破解/邀请码枚举）");
    }
    if summary
        .findings
        .iter()
        .any(|f| matches!(f.rule_id.as_str(), "RULE-AUTH-003" | "RULE-AUTH-004"))
    {
        phases.push("会话接管/登录突破（Token 漂移/撞库成功）");
    }
    if summary
        .findings
        .iter()
        .any(|f| f.rule_id == "RULE-OPS-001")
    {
        phases.push("受控主机目录异动/2FA 突破尝试");
    }
    let step3 = if phases.is_empty() {
        "未形成跨层攻击链（auth → relay → host 均无异常串联）。".to_owned()
    } else {
        format!("观测到的跨层行为链：{}。", phases.join(" → "))
    };

    let actors: Vec<String> = summary
        .findings
        .iter()
        .flat_map(|f| f.affected_actors.iter().cloned())
        .filter(|a| a != "anonymous")
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let targets: Vec<String> = summary
        .findings
        .iter()
        .flat_map(|f| f.affected_targets.iter().cloned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .take(10)
        .collect();
    let step4 = if actors.is_empty() && targets.is_empty() {
        "受影响账号与受控设备：无。".to_owned()
    } else {
        format!(
            "涉及账号：[{}]；涉及入口/设备：[{}]。",
            if actors.is_empty() {
                "仅匿名探测".to_owned()
            } else {
                actors.join(", ")
            },
            targets.join(", ")
        )
    };

    let mut step5 = summary.remediation_commands.clone();
    if step5.is_empty() {
        step5.push("继续保持 `--registration-mode closed` 或 `invite`，为管理员开启 TOTP 2FA，并定期执行 `nndesk-server audit verify` 校验哈希链。".to_owned());
    }

    AiSecurityVerdict {
        mode: "offline-deterministic-5step".to_owned(),
        overall_risk,
        step1_false_positive_analysis: step1,
        step2_compromise_assessment: step2,
        step3_attack_chain_reconstruction: step3,
        step4_blast_radius: step4,
        step5_priority_remediation: step5,
        privacy_note: "全程本地离线完成，零日志外发（隐私红线 100% 满足）。".to_owned(),
    }
}

#[derive(Deserialize)]
struct OpenAiChatResponse {
    choices: Vec<OpenAiChoice>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiMessage,
}

#[derive(Deserialize)]
struct OpenAiMessage {
    content: String,
}

#[derive(Deserialize)]
struct LlmVerdictJson {
    overall_risk: Option<String>,
    step1_false_positive_analysis: Option<String>,
    step2_compromise_assessment: Option<String>,
    step3_attack_chain_reconstruction: Option<String>,
    step4_blast_radius: Option<String>,
    #[serde(default)]
    step5_priority_remediation: Vec<String>,
}

async fn call_openai_compatible_triage(
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
    payload: &SanitizedAiAuditPayload,
) -> Result<AiSecurityVerdict, String> {
    let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
    let payload_json =
        serde_json::to_string_pretty(payload).map_err(|e| format!("序列化脱敏摘要失败：{e}"))?;
    let system_prompt = "你是 nnDesk-Pro 远程桌面中继服务器的安全审计专家。\
你将收到一份已经过严格脱敏、不含任何原始日志或密码令牌的结构化事实摘要。\
请严格输出纯 JSON（不要 Markdown 代码块），字段固定为：\
overall_risk, step1_false_positive_analysis, step2_compromise_assessment, \
step3_attack_chain_reconstruction, step4_blast_radius, step5_priority_remediation (字符串数组)。\
所有结论必须基于事实摘要，禁止编造不存在的 IP 或事件。";
    let body = serde_json::json!({
        "model": model,
        "temperature": 0.1,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": payload_json}
        ]
    });

    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| format!("构造 AI 客户端失败：{e}"))?;
    let mut req = client.post(&url).json(&body);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("请求 AI 研判接口失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("AI 接口返回 HTTP {}", resp.status().as_u16()));
    }
    let chat: OpenAiChatResponse = resp
        .json()
        .await
        .map_err(|e| format!("解析 AI 响应失败：{e}"))?;
    let raw_content = chat
        .choices
        .first()
        .map(|c| c.message.content.trim().to_owned())
        .unwrap_or_default();
    let json_slice = extract_json_object(&raw_content).ok_or("AI 未返回有效 JSON")?;
    let parsed: LlmVerdictJson =
        serde_json::from_str(json_slice).map_err(|e| format!("解析 AI 研判 JSON 失败：{e}"))?;
    Ok(AiSecurityVerdict {
        mode: format!("llm:{model}"),
        overall_risk: parsed.overall_risk.unwrap_or_else(|| "UNKNOWN".to_owned()),
        step1_false_positive_analysis: parsed
            .step1_false_positive_analysis
            .unwrap_or_else(|| "未提供".to_owned()),
        step2_compromise_assessment: parsed
            .step2_compromise_assessment
            .unwrap_or_else(|| "未提供".to_owned()),
        step3_attack_chain_reconstruction: parsed
            .step3_attack_chain_reconstruction
            .unwrap_or_else(|| "未提供".to_owned()),
        step4_blast_radius: parsed
            .step4_blast_radius
            .unwrap_or_else(|| "未提供".to_owned()),
        step5_priority_remediation: parsed.step5_priority_remediation,
        privacy_note: "已执行隐私红线过滤：仅发送脱敏后的统计摘要与 IOC，未外发任何原始日志、密码、Token 或 PIN。".to_owned(),
    })
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (end > start).then_some(&raw[start..=end])
}
