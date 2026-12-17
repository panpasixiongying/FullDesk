//! 确定性安全审计规则引擎（「脚本做事实、零幻觉」层，借鉴 `log-audit` ATT&CK 检测体系）。
//!
//! 针对远程桌面与自建中继的核心威胁模型，内置 7 条高信噪比确定性规则：
//! - `RULE-AUTH-001`（T1110.001）：登录暴力破解与多账号撞库；
//! - `RULE-AUTH-002`（T1110.003）：注册邀请码暴力枚举；
//! - `RULE-AUTH-003`（T1550）：Bearer 会话令牌异地/多 IP 漂移（疑似令牌窃取）；
//! - `RULE-AUTH-004`（T1078）：多次失败后紧随登录成功（高危：疑似撞库得手）；
//! - `RULE-RELAY-001`（T1498）：`/relay` 高频建连、隐身敲门探测或协助码枚举；
//! - `RULE-OPS-001`（T1021）：短时高频批量设备增删或 2FA 连续失败（密码疑似已泄露）；
//! - `RULE-ACL-001`（T1595）：持续撞击 IP 黑名单/白名单或触发 API 限流扫描。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::ext::security_audit::{AuditChainVerification, AuditSeverity, SecurityAuditEvent};

/// 单条确定性检测告警发现。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecurityFinding {
    pub rule_id: String,
    pub mitre_id: String,
    pub severity: AuditSeverity,
    pub confidence: u8,
    pub title: String,
    pub summary: String,
    pub evidence_count: usize,
    pub first_seen: String,
    pub last_seen: String,
    pub affected_actors: Vec<String>,
    pub affected_targets: Vec<String>,
    pub iocs: Vec<String>,
    pub recommended_action: String,
}

/// 按来源 IP 聚合的风险评分摘要。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IpRiskSummary {
    pub ip: String,
    pub risk_score: u32,
    pub total_events: usize,
    pub deny_events: usize,
    pub event_types: Vec<String>,
    pub suggested_command: Option<String>,
}

/// 确定性安全审计事实基线（100% 源自真实事件计算，供报告渲染与 AI 研判层输入）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeterministicAuditSummary {
    pub generated_at: String,
    pub window_days: u32,
    pub chain_verification: AuditChainVerification,
    pub total_events: usize,
    pub time_range_start: Option<String>,
    pub time_range_end: Option<String>,
    pub event_type_counts: BTreeMap<String, usize>,
    pub severity_counts: BTreeMap<String, usize>,
    pub findings: Vec<SecurityFinding>,
    pub top_suspicious_ips: Vec<IpRiskSummary>,
    pub remediation_commands: Vec<String>,
}

/// 对结构化安全事件流执行全部确定性检测规则，输出零幻觉事实摘要与可执行处置建议。
pub fn evaluate_security_rules(
    events: &[SecurityAuditEvent],
    chain_verification: AuditChainVerification,
    window_days: u32,
) -> DeterministicAuditSummary {
    let mut event_type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut severity_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut ip_stats: HashMap<String, (usize, usize, BTreeSet<String>)> = HashMap::new();

    for ev in events {
        *event_type_counts.entry(ev.event_type.clone()).or_insert(0) += 1;
        *severity_counts
            .entry(ev.severity.as_str().to_owned())
            .or_insert(0) += 1;
        let entry = ip_stats
            .entry(ev.client_ip.clone())
            .or_insert_with(|| (0, 0, BTreeSet::new()));
        entry.0 += 1;
        if ev.outcome == "deny" || ev.outcome == "error" {
            entry.1 += 1;
        }
        entry.2.insert(ev.event_type.clone());
    }

    let mut findings = Vec::new();
    let mut remediations = BTreeSet::new();

    detect_auth_bruteforce_and_compromise(events, &mut findings, &mut remediations);
    detect_invite_enumeration(events, &mut findings, &mut remediations);
    detect_session_ip_drift(events, &mut findings, &mut remediations);
    detect_relay_and_stealth_abuse(events, &mut findings, &mut remediations);
    detect_ops_and_totp_anomalies(events, &mut findings, &mut remediations);
    detect_acl_scanning(events, &mut findings, &mut remediations);

    // 若哈希链本身遭到破坏，追加最高级别防篡改告警。
    if !chain_verification.valid {
        findings.push(SecurityFinding {
            rule_id: "RULE-INTEGRITY-001".to_owned(),
            mitre_id: "T1070".to_owned(),
            severity: AuditSeverity::Critical,
            confidence: 100,
            title: "安全审计日志 BLAKE3 哈希链校验失败（疑似日志被篡改）".to_owned(),
            summary: chain_verification
                .first_error
                .clone()
                .unwrap_or_else(|| "检测到审计链断裂或校验和不匹配".to_owned()),
            evidence_count: 1,
            first_seen: Utc::now().to_rfc3339(),
            last_seen: Utc::now().to_rfc3339(),
            affected_actors: vec!["system".to_owned()],
            affected_targets: vec!["audit/*.jsonl".to_owned()],
            iocs: Vec::new(),
            recommended_action: "立即排查服务器 SSH/Root 入侵痕迹，备份当前日志并轮换全部管理员凭据与中继密钥".to_owned(),
        });
    }

    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| b.confidence.cmp(&a.confidence))
            .then_with(|| b.evidence_count.cmp(&a.evidence_count))
    });

    let mut top_suspicious_ips: Vec<IpRiskSummary> = ip_stats
        .into_iter()
        .filter(|(ip, (_, deny, _))| *deny > 0 && !ip.is_empty() && ip != "unknown")
        .map(|(ip, (total, deny, types))| {
            let mut score = (deny as u32) * 15;
            if types.contains("login_totp_failed") {
                score += 40;
            }
            if types.contains("session_ip_drift") {
                score += 35;
            }
            if types.contains("stealth_knock_rejected") || types.contains("relay_conn_limit_exceeded") {
                score += 25;
            }
            let suggested_command = if score >= 45 && ip != "127.0.0.1" && ip != "::1" {
                Some(format!("nndesk-server ip block {ip}/32 --note \"AI安全审计风险评分{score}\""))
            } else {
                None
            };
            IpRiskSummary {
                ip,
                risk_score: score.min(100),
                total_events: total,
                deny_events: deny,
                event_types: types.into_iter().collect(),
                suggested_command,
            }
        })
        .collect();
    top_suspicious_ips.sort_by(|a, b| {
        b.risk_score
            .cmp(&a.risk_score)
            .then_with(|| b.deny_events.cmp(&a.deny_events))
    });
    top_suspicious_ips.truncate(15);

    DeterministicAuditSummary {
        generated_at: Utc::now().to_rfc3339(),
        window_days,
        chain_verification,
        total_events: events.len(),
        time_range_start: events.first().map(|e| e.ts.clone()),
        time_range_end: events.last().map(|e| e.ts.clone()),
        event_type_counts,
        severity_counts,
        findings,
        top_suspicious_ips,
        remediation_commands: remediations.into_iter().collect(),
    }
}

/// RULE-AUTH-001（暴力破解/撞库）与 RULE-AUTH-004（失败后成功——疑似攻破）。
fn detect_auth_bruteforce_and_compromise(
    events: &[SecurityAuditEvent],
    findings: &mut Vec<SecurityFinding>,
    remediations: &mut BTreeSet<String>,
) {
    let mut by_ip: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    for ev in events {
        if matches!(
            ev.event_type.as_str(),
            "login_failed" | "login_disabled_account" | "login_success" | "oidc_login_success"
        ) {
            by_ip.entry(ev.client_ip.as_str()).or_default().push(ev);
        }
    }
    for (ip, list) in by_ip {
        let failures: Vec<&&SecurityAuditEvent> = list
            .iter()
            .filter(|e| matches!(e.event_type.as_str(), "login_failed" | "login_disabled_account"))
            .collect();
        let targeted_users: BTreeSet<String> = failures
            .iter()
            .map(|e| e.actor.clone())
            .filter(|a| !a.is_empty() && a != "anonymous")
            .collect();

        if failures.len() >= 5 || targeted_users.len() >= 3 {
            let first = failures.first().map(|e| e.ts.clone()).unwrap_or_default();
            let last = failures.last().map(|e| e.ts.clone()).unwrap_or_default();
            let cmd = format!("nndesk-server ip block {ip}/32 --note \"RULE-AUTH-001暴力破解封禁\"");
            remediations.insert(cmd.clone());
            findings.push(SecurityFinding {
                rule_id: "RULE-AUTH-001".to_owned(),
                mitre_id: "T1110.001".to_owned(),
                severity: AuditSeverity::High,
                confidence: 92,
                title: format!("来源 IP {ip} 触发登录暴力破解 / 多账号撞库"),
                summary: format!(
                    "在审计窗口内累计登录失败 {} 次，尝试账号 {} 个（{}）",
                    failures.len(),
                    targeted_users.len(),
                    targeted_users.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
                evidence_count: failures.len(),
                first_seen: first,
                last_seen: last,
                affected_actors: targeted_users.iter().cloned().collect(),
                affected_targets: vec!["/api/v1/auth/login".to_owned()],
                iocs: vec![ip.to_owned()],
                recommended_action: format!("封禁该来源 IP（{cmd}），并为相关账号开启 TOTP 双因素认证"),
            });
        }

        // RULE-AUTH-004: 检查同一 IP 是否在 >= 3 次失败后出现成功登录（撞库得手信号）。
        let mut fail_count = 0usize;
        for ev in &list {
            if matches!(ev.event_type.as_str(), "login_failed" | "login_disabled_account") {
                fail_count += 1;
            } else if matches!(ev.event_type.as_str(), "login_success" | "oidc_login_success")
                && fail_count >= 3
            {
                let kick_cmd = format!("nndesk-server user revoke-sessions {}", ev.actor);
                remediations.insert(kick_cmd.clone());
                findings.push(SecurityFinding {
                    rule_id: "RULE-AUTH-004".to_owned(),
                    mitre_id: "T1078".to_owned(),
                    severity: AuditSeverity::Critical,
                    confidence: 95,
                    title: format!("高危：IP {ip} 在 {fail_count} 次失败后成功登录账号 `{}`", ev.actor),
                    summary: "连续多次认证失败后紧随成功登录，极可能是暴力破解或撞库得手".to_owned(),
                    evidence_count: fail_count + 1,
                    first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                    last_seen: ev.ts.clone(),
                    affected_actors: vec![ev.actor.clone()],
                    affected_targets: vec![ev.target.clone()],
                    iocs: vec![ip.to_owned()],
                    recommended_action: format!(
                        "立即踢出该账号全部在线会话（{kick_cmd}）并重置密码 + 开启 TOTP 2FA"
                    ),
                });
                break;
            }
        }
    }
}

/// RULE-AUTH-002：注册邀请码暴力枚举。
fn detect_invite_enumeration(
    events: &[SecurityAuditEvent],
    findings: &mut Vec<SecurityFinding>,
    remediations: &mut BTreeSet<String>,
) {
    let mut by_ip: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    for ev in events {
        if ev.event_type == "invite_probe_failed" {
            by_ip.entry(ev.client_ip.as_str()).or_default().push(ev);
        }
    }
    for (ip, list) in by_ip {
        if list.len() >= 3 {
            let cmd = format!("nndesk-server ip block {ip}/32 --note \"RULE-AUTH-002邀请码探测\"");
            remediations.insert(cmd.clone());
            findings.push(SecurityFinding {
                rule_id: "RULE-AUTH-002".to_owned(),
                mitre_id: "T1110.003".to_owned(),
                severity: AuditSeverity::Medium,
                confidence: 88,
                title: format!("来源 IP {ip} 频繁探测注册邀请码（{} 次）", list.len()),
                summary: "短时间内多次使用无效邀请码尝试注册，疑似自动化扫描脚本".to_owned(),
                evidence_count: list.len(),
                first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                last_seen: list.last().map(|e| e.ts.clone()).unwrap_or_default(),
                affected_actors: vec!["anonymous".to_owned()],
                affected_targets: vec!["/api/v1/auth/register".to_owned()],
                iocs: vec![ip.to_owned()],
                recommended_action: format!("封禁扫描源 IP（{cmd}）或将注册模式切换为 closed 仅由管理员 CLI 开号"),
            });
        }
    }
}

/// RULE-AUTH-003：活跃会话 Token 异地 / 多 IP 漂移检测（疑似 Bearer Token 泄露）。
fn detect_session_ip_drift(
    events: &[SecurityAuditEvent],
    findings: &mut Vec<SecurityFinding>,
    remediations: &mut BTreeSet<String>,
) {
    let mut by_actor: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    for ev in events {
        if ev.event_type == "session_ip_drift" {
            by_actor.entry(ev.actor.as_str()).or_default().push(ev);
        }
    }
    for (actor, list) in by_actor {
        let mut distinct_ips: BTreeSet<String> = BTreeSet::new();
        for ev in &list {
            if !ev.client_ip.is_empty() && ev.client_ip != "127.0.0.1" && ev.client_ip != "::1" {
                distinct_ips.insert(ev.client_ip.clone());
            }
        }
        if list.len() >= 2 || !distinct_ips.is_empty() {
            let kick_cmd = format!("nndesk-server user revoke-sessions {actor}");
            remediations.insert(kick_cmd.clone());
            findings.push(SecurityFinding {
                rule_id: "RULE-AUTH-003".to_owned(),
                mitre_id: "T1550".to_owned(),
                severity: AuditSeverity::High,
                confidence: 82,
                title: format!("账号 `{actor}` 同一会话令牌出现跨 IP 漂移（{} 次）", list.len()),
                summary: "同一 Bearer Token 在多个不同来源 IP 之间切换使用，若非移动蜂窝/Wi-Fi 切换则疑似令牌被盗".to_owned(),
                evidence_count: list.len(),
                first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                last_seen: list.last().map(|e| e.ts.clone()).unwrap_or_default(),
                affected_actors: vec![actor.to_owned()],
                affected_targets: list.iter().map(|e| e.target.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
                iocs: distinct_ips.into_iter().collect(),
                recommended_action: format!("核实账号 `{actor}` 是否为本人切换网络；如非本人，立即执行 `{kick_cmd}` 吊销令牌"),
            });
        }
    }
}

/// RULE-RELAY-001：中继并发超限、高频建连、隐身敲门被拒或临时协助码枚举。
fn detect_relay_and_stealth_abuse(
    events: &[SecurityAuditEvent],
    findings: &mut Vec<SecurityFinding>,
    remediations: &mut BTreeSet<String>,
) {
    let mut by_ip: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    for ev in events {
        if matches!(
            ev.event_type.as_str(),
            "relay_conn_limit_exceeded"
                | "relay_upgrade_open"
                | "stealth_knock_rejected"
                | "assist_link_redeem_failed"
        ) {
            by_ip.entry(ev.client_ip.as_str()).or_default().push(ev);
        }
    }
    for (ip, list) in by_ip {
        let limit_hits = list
            .iter()
            .filter(|e| e.event_type == "relay_conn_limit_exceeded")
            .count();
        let stealth_hits = list
            .iter()
            .filter(|e| e.event_type == "stealth_knock_rejected")
            .count();
        let assist_fail_hits = list
            .iter()
            .filter(|e| e.event_type == "assist_link_redeem_failed")
            .count();
        let relay_burst = count_max_in_window(&list, "relay_upgrade_open", Duration::minutes(5));

        if limit_hits > 0 || stealth_hits >= 5 || assist_fail_hits >= 5 || relay_burst >= 20 {
            let cmd = format!("nndesk-server ip block {ip}/32 --note \"RULE-RELAY-001中继滥用/扫描\"");
            remediations.insert(cmd.clone());
            findings.push(SecurityFinding {
                rule_id: "RULE-RELAY-001".to_owned(),
                mitre_id: "T1498".to_owned(),
                severity: if limit_hits > 0 || relay_burst >= 20 {
                    AuditSeverity::High
                } else {
                    AuditSeverity::Medium
                },
                confidence: 90,
                title: format!("来源 IP {ip} 存在中继滥用或接口探测行为"),
                summary: format!(
                    "并发超限 {limit_hits} 次 · 5分钟峰值建连 {relay_burst} 次 · 隐身敲门拒绝 {stealth_hits} 次 · 协助码探测失败 {assist_fail_hits} 次"
                ),
                evidence_count: list.len(),
                first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                last_seen: list.last().map(|e| e.ts.clone()).unwrap_or_default(),
                affected_actors: vec!["anonymous".to_owned()],
                affected_targets: vec!["/relay".to_owned()],
                iocs: vec![ip.to_owned()],
                recommended_action: format!("封禁异常来源 IP（{cmd}），并确认已配置 `--stealth-knock-token` 与合理的单 IP 并发上限"),
            });
        }
    }
}

/// RULE-OPS-001：短时高频设备增删（横向/批量异动）与 2FA 连续失败（说明主密码已通过校验、疑似泄露！）。
fn detect_ops_and_totp_anomalies(
    events: &[SecurityAuditEvent],
    findings: &mut Vec<SecurityFinding>,
    remediations: &mut BTreeSet<String>,
) {
    let mut totp_fails_by_actor: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    let mut dev_ops_by_actor: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    for ev in events {
        if ev.event_type == "login_totp_failed" {
            totp_fails_by_actor
                .entry(ev.actor.as_str())
                .or_default()
                .push(ev);
        } else if matches!(ev.event_type.as_str(), "device_register" | "device_delete") {
            dev_ops_by_actor
                .entry(ev.actor.as_str())
                .or_default()
                .push(ev);
        }
    }
    for (actor, list) in totp_fails_by_actor {
        if list.len() >= 3 {
            let ips: BTreeSet<String> = list.iter().map(|e| e.client_ip.clone()).collect();
            let cmd = format!("nndesk-server user revoke-sessions {actor}");
            remediations.insert(cmd.clone());
            findings.push(SecurityFinding {
                rule_id: "RULE-OPS-001".to_owned(),
                mitre_id: "T1110".to_owned(),
                severity: AuditSeverity::Critical,
                confidence: 96,
                title: format!("高危：账号 `{actor}` 连续 {} 次 TOTP 2FA 验证失败（主密码可能已泄露）", list.len()),
                summary: "TOTP 校验阶段仅在主密码已经核验通过后触发；2FA 连续失败意味着攻击者极可能已掌握该账号明文密码".to_owned(),
                evidence_count: list.len(),
                first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                last_seen: list.last().map(|e| e.ts.clone()).unwrap_or_default(),
                affected_actors: vec![actor.to_owned()],
                affected_targets: vec!["/api/v1/auth/login".to_owned()],
                iocs: ips.into_iter().collect(),
                recommended_action: format!("立即为 `{actor}` 重置主密码并踢出全部会话（{cmd}）"),
            });
        }
    }
    for (actor, list) in dev_ops_by_actor {
        let burst = count_max_in_window_any(&list, Duration::minutes(10));
        if burst >= 8 {
            let targets: BTreeSet<String> = list.iter().map(|e| e.target.clone()).collect();
            let ips: BTreeSet<String> = list.iter().map(|e| e.client_ip.clone()).collect();
            findings.push(SecurityFinding {
                rule_id: "RULE-OPS-001".to_owned(),
                mitre_id: "T1021".to_owned(),
                severity: AuditSeverity::Medium,
                confidence: 78,
                title: format!("账号 `{actor}` 10 分钟内发生高频设备注册/解绑操作（{burst} 次）"),
                summary: "短时间批量变更受控主机目录，建议复核是否为合法批量上线脚本".to_owned(),
                evidence_count: burst,
                first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                last_seen: list.last().map(|e| e.ts.clone()).unwrap_or_default(),
                affected_actors: vec![actor.to_owned()],
                affected_targets: targets.into_iter().take(10).collect(),
                iocs: ips.into_iter().collect(),
                recommended_action: "核对近期设备变更清单，清理未知 EndpointId".to_owned(),
            });
        }
    }
}

/// RULE-ACL-001：持续撞击 IP 黑/白名单或触发 API 速率限制的外部扫描源。
fn detect_acl_scanning(
    events: &[SecurityAuditEvent],
    findings: &mut Vec<SecurityFinding>,
    remediations: &mut BTreeSet<String>,
) {
    let mut by_ip: HashMap<&str, Vec<&SecurityAuditEvent>> = HashMap::new();
    for ev in events {
        if matches!(
            ev.event_type.as_str(),
            "ip_blocked" | "ip_not_allowlisted" | "api_rate_limited"
        ) {
            by_ip.entry(ev.client_ip.as_str()).or_default().push(ev);
        }
    }
    for (ip, list) in by_ip {
        if list.len() >= 5 {
            let cmd = format!("nndesk-server ip block {ip}/32 --note \"RULE-ACL-001持续扫描封禁\"");
            remediations.insert(cmd.clone());
            findings.push(SecurityFinding {
                rule_id: "RULE-ACL-001".to_owned(),
                mitre_id: "T1595".to_owned(),
                severity: AuditSeverity::Medium,
                confidence: 86,
                title: format!("来源 IP {ip} 持续触发访问控制/限流拦截（{} 次）", list.len()),
                summary: "存在持续公网扫描或高频 API 洪泛尝试，已由零信任网关成功阻断".to_owned(),
                evidence_count: list.len(),
                first_seen: list.first().map(|e| e.ts.clone()).unwrap_or_default(),
                last_seen: list.last().map(|e| e.ts.clone()).unwrap_or_default(),
                affected_actors: vec!["anonymous".to_owned()],
                affected_targets: list.iter().map(|e| e.target.clone()).collect::<BTreeSet<_>>().into_iter().take(6).collect(),
                iocs: vec![ip.to_owned()],
                recommended_action: format!("在服务器防火墙或内置 IP 黑名单永久拉黑该源（{cmd}）"),
            });
        }
    }
}

fn count_max_in_window(list: &[&SecurityAuditEvent], event_type: &str, window: Duration) -> usize {
    let filtered: Vec<&SecurityAuditEvent> = list
        .iter()
        .copied()
        .filter(|e| e.event_type == event_type)
        .collect();
    count_max_in_window_any(&filtered, window)
}

fn count_max_in_window_any(list: &[&SecurityAuditEvent], window: Duration) -> usize {
    let mut times: Vec<DateTime<Utc>> = list
        .iter()
        .filter_map(|e| DateTime::parse_from_rfc3339(&e.ts).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .collect();
    times.sort();
    let mut best = 0usize;
    let mut left = 0usize;
    for right in 0..times.len() {
        while times[right].signed_duration_since(times[left]) > window {
            left += 1;
        }
        best = best.max(right - left + 1);
    }
    best
}
