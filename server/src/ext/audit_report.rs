//! 安全审计可视化 HTML 报告与 Markdown 报告生成器（零外部 CDN 依赖、严格防 XSS 转义）。

use std::fmt::Write as _;

use crate::ext::{audit_ai::AiSecurityVerdict, audit_rules::DeterministicAuditSummary};

/// 渲染面向运维归档与即时阅读的 Markdown 安全审计报告。
pub fn render_audit_markdown(
    summary: &DeterministicAuditSummary,
    verdict: &AiSecurityVerdict,
) -> String {
    let mut md = String::with_capacity(4096);
    let _ = writeln!(md, "# nnDesk-Pro 服务器安全审计报告\n");
    let _ = writeln!(md, "- **生成时间**：{}", summary.generated_at);
    let _ = writeln!(md, "- **审计窗口**：最近 {} 天", summary.window_days);
    let _ = writeln!(md, "- **总体风险评级**：**{}**", verdict.overall_risk);
    let _ = writeln!(md, "- **研判引擎**：`{}`", verdict.mode);
    let _ = writeln!(
        md,
        "- **BLAKE3 审计链校验**：{}（已验证 {} 个文件 / {} 条事件）",
        if summary.chain_verification.valid {
            "通过（完整未被篡改）"
        } else {
            "失败（疑似篡改！）"
        },
        summary.chain_verification.files_checked,
        summary.chain_verification.events_verified
    );
    let _ = writeln!(md, "- **隐私合规**：{}\n", verdict.privacy_note);

    let _ = writeln!(md, "## 一、AI 五步安全研判结论\n");
    let _ = writeln!(md, "1. **误报剔除**：{}", verdict.step1_false_positive_analysis);
    let _ = writeln!(md, "2. **攻击是否得手**：{}", verdict.step2_compromise_assessment);
    let _ = writeln!(md, "3. **攻击链还原**：{}", verdict.step3_attack_chain_reconstruction);
    let _ = writeln!(md, "4. **影响范围**：{}", verdict.step4_blast_radius);
    let _ = writeln!(md, "5. **优先处置建议**：");
    for step in &verdict.step5_priority_remediation {
        let _ = writeln!(md, "   - `{step}`");
    }

    let _ = writeln!(md, "\n## 二、确定性规则告警清单（{} 条）\n", summary.findings.len());
    if summary.findings.is_empty() {
        let _ = writeln!(md, "_当前窗口内未命中任何安全告警规则。_\n");
    } else {
        let _ = writeln!(
            md,
            "| 规则 ID | ATT&CK | 级别 | 置信度 | 标题 | 证据数 | IOC |"
        );
        let _ = writeln!(md, "| :--- | :--- | :--- | :--- | :--- | :--- | :--- |");
        for f in &summary.findings {
            let _ = writeln!(
                md,
                "| `{}` | `{}` | `{}` | {}% | {} | {} | `{}` |",
                f.rule_id,
                f.mitre_id,
                f.severity.as_str().to_uppercase(),
                f.confidence,
                f.title.replace('|', "\\|"),
                f.evidence_count,
                f.iocs.join(", ")
            );
        }
        let _ = writeln!(md);
    }

    if !summary.top_suspicious_ips.is_empty() {
        let _ = writeln!(md, "## 三、高风险来源 IP（Top {}）\n", summary.top_suspicious_ips.len());
        let _ = writeln!(md, "| 来源 IP | 风险分 | 总事件 | 拦截/失败 | 事件类型 |");
        let _ = writeln!(md, "| :--- | :--- | :--- | :--- | :--- |");
        for ip in &summary.top_suspicious_ips {
            let _ = writeln!(
                md,
                "| `{}` | {}/100 | {} | {} | `{}` |",
                ip.ip,
                ip.risk_score,
                ip.total_events,
                ip.deny_events,
                ip.event_types.join(", ")
            );
        }
    }
    md
}

/// 渲染零外部依赖、单文件离线可读的可视化 HTML 安全审计报告（所有动态字段严格转义防 XSS）。
pub fn render_audit_html(
    summary: &DeterministicAuditSummary,
    verdict: &AiSecurityVerdict,
) -> String {
    let chain_badge = if summary.chain_verification.valid {
        r#"<span class="badge ok">BLAKE3 链完整</span>"#
    } else {
        r#"<span class="badge crit">BLAKE3 链校验失败</span>"#
    };

    let mut finding_rows = String::new();
    if summary.findings.is_empty() {
        finding_rows.push_str(
            r#"<tr><td colspan="6" style="text-align:center;color:#64748b;">当前审计窗口内无异常安全告警</td></tr>"#,
        );
    } else {
        for f in &summary.findings {
            let sev = f.severity.as_str();
            let _ = write!(
                finding_rows,
                "<tr><td><code>{}</code><br><small>{}</small></td>\
                 <td><span class=\"badge {}\">{}</span></td>\
                 <td>{}%</td>\
                 <td><strong>{}</strong><br><small>{}</small></td>\
                 <td>{}</td>\
                 <td><code>{}</code></td></tr>",
                escape_html(&f.rule_id),
                escape_html(&f.mitre_id),
                sev,
                sev.to_uppercase(),
                f.confidence,
                escape_html(&f.title),
                escape_html(&f.summary),
                f.evidence_count,
                escape_html(&f.iocs.join(", "))
            );
        }
    }

    let mut remediation_items = String::new();
    for cmd in &verdict.step5_priority_remediation {
        let _ = write!(
            remediation_items,
            "<li><code>{}</code></li>",
            escape_html(cmd)
        );
    }

    let mut ip_rows = String::new();
    for ip in &summary.top_suspicious_ips {
        let _ = write!(
            ip_rows,
            "<tr><td><code>{}</code></td><td><strong>{}/100</strong></td><td>{}</td><td>{}</td><td><small>{}</small></td></tr>",
            escape_html(&ip.ip),
            ip.risk_score,
            ip.total_events,
            ip.deny_events,
            escape_html(&ip.event_types.join(", "))
        );
    }
    if ip_rows.is_empty() {
        ip_rows.push_str(
            r#"<tr><td colspan="5" style="text-align:center;color:#64748b;">无异常拦截来源 IP</td></tr>"#,
        );
    }

    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>nnDesk-Pro 服务器安全审计报告</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; background:#0f172a; color:#e2e8f0; margin:0; padding:24px; line-height:1.6; }}
  .wrap {{ max-width:1120px; margin:0 auto; }}
  .header {{ display:flex; justify-content:space-between; align-items:center; flex-wrap:wrap; gap:12px; border-bottom:1px solid #334155; padding-bottom:16px; margin-bottom:20px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(210px,1fr)); gap:14px; margin-bottom:20px; }}
  .card {{ background:#1e293b; border:1px solid #334155; border-radius:12px; padding:16px; }}
  .card h3 {{ margin:0 0 8px 0; font-size:13px; color:#94a3b8; font-weight:600; }}
  .metric {{ font-size:24px; font-weight:700; color:#f8fafc; }}
  .badge {{ display:inline-block; padding:2px 10px; border-radius:999px; font-size:12px; font-weight:600; }}
  .badge.ok {{ background:#065f46; color:#a7f3d0; }}
  .badge.critical, .badge.crit {{ background:#7f1d1d; color:#fecaca; }}
  .badge.high {{ background:#9a3412; color:#fed7aa; }}
  .badge.medium {{ background:#854d0e; color:#fef08a; }}
  .badge.low, .badge.info {{ background:#1e3a8a; color:#bfdbfe; }}
  table {{ width:100%; border-collapse:collapse; margin-top:10px; font-size:13px; }}
  th, td {{ text-align:left; padding:10px 12px; border-bottom:1px solid #334155; vertical-align:top; }}
  th {{ color:#94a3b8; background:#0f172a; }}
  code {{ background:#0f172a; padding:2px 6px; border-radius:4px; color:#38bdf8; font-size:12px; }}
  .steps li {{ margin-bottom:8px; }}
  .privacy {{ background:#0c4a6e; border:1px solid #0284c7; border-radius:8px; padding:10px 14px; font-size:13px; margin-bottom:20px; }}
</style>
</head>
<body>
<div class="wrap">
  <div class="header">
    <div>
      <h1 style="margin:0;font-size:22px;">nnDesk-Pro 服务器安全审计报告</h1>
      <div style="color:#94a3b8;font-size:13px;">生成时间：{} · 审计窗口：最近 {} 天 · 引擎：<code>{}</code></div>
    </div>
    <div>{chain_badge}</div>
  </div>
  <div class="privacy">🔒 <strong>隐私红线声明：</strong>{}</div>
  <div class="grid">
    <div class="card"><h3>总体风险评级</h3><div class="metric">{}</div></div>
    <div class="card"><h3>审计事件总数</h3><div class="metric">{}</div></div>
    <div class="card"><h3>确定性告警数</h3><div class="metric">{}</div></div>
    <div class="card"><h3>已核验链条记录</h3><div class="metric">{}</div></div>
  </div>
  <div class="card" style="margin-bottom:20px;">
    <h2 style="margin-top:0;font-size:17px;">AI 五步安全研判</h2>
    <ol class="steps">
      <li><strong>误报剔除：</strong>{}</li>
      <li><strong>攻击是否得手：</strong>{}</li>
      <li><strong>跨层攻击链还原：</strong>{}</li>
      <li><strong>影响范围评估：</strong>{}</li>
      <li><strong>优先处置建议：</strong><ul>{remediation_items}</ul></li>
    </ol>
  </div>
  <div class="card" style="margin-bottom:20px;">
    <h2 style="margin-top:0;font-size:17px;">确定性安全规则告警</h2>
    <table>
      <thead><tr><th>规则 / ATT&amp;CK</th><th>级别</th><th>置信度</th><th>告警详情</th><th>次数</th><th>IOC</th></tr></thead>
      <tbody>{finding_rows}</tbody>
    </table>
  </div>
  <div class="card">
    <h2 style="margin-top:0;font-size:17px;">高风险来源 IP 排行</h2>
    <table>
      <thead><tr><th>来源 IP</th><th>风险分</th><th>总事件</th><th>拦截/失败</th><th>触发事件类型</th></tr></thead>
      <tbody>{ip_rows}</tbody>
    </table>
  </div>
</div>
</body>
</html>"#,
        escape_html(&summary.generated_at),
        summary.window_days,
        escape_html(&verdict.mode),
        escape_html(&verdict.privacy_note),
        escape_html(&verdict.overall_risk),
        summary.total_events,
        summary.findings.len(),
        summary.chain_verification.events_verified,
        escape_html(&verdict.step1_false_positive_analysis),
        escape_html(&verdict.step2_compromise_assessment),
        escape_html(&verdict.step3_attack_chain_reconstruction),
        escape_html(&verdict.step4_blast_radius),
    )
}

/// 严格转义 HTML 特殊字符，防止攻击者伪造用户名或路径在查看审计报告时触发 XSS。
pub fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}
