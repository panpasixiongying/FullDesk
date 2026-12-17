//! 零信任账号安全扩展持久化层：管理员标识、TOTP 2FA、实时会话/协助链接联动吊销、
//! OIDC（MaxKey 等）身份映射、动态 CIDR IP 规则与在线会话元数据追踪。

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    domain::UserRecord,
    error::ServerError,
    storage::{SqliteStore, map_sqlite_err, parse_rfc3339},
};

/// 账号扩展安全元数据（`fork_user_security`）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UserSecurityProfile {
    pub user_id: String,
    pub is_admin: bool,
    pub totp_secret_b32: Option<String>,
    pub totp_enabled: bool,
    pub oidc_issuer: Option<String>,
    pub oidc_subject: Option<String>,
    pub session_revocation_epoch: i64,
}

/// 面向管理员列表与 Web 控制台的用户聚合视图。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminUserSummary {
    pub id: String,
    pub username: String,
    pub disabled: bool,
    pub is_admin: bool,
    pub totp_enabled: bool,
    pub oidc_issuer: Option<String>,
    pub oidc_subject: Option<String>,
    pub active_sessions: u64,
    pub device_count: u64,
    pub created_at: String,
}

/// 面向管理员的活跃在线会话视图（含源 IP、最近活跃 IP 漂移观测与认证方式）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminSessionSummary {
    pub session_id: String,
    pub user_id: String,
    pub username: String,
    pub client_ip: String,
    pub last_ip: String,
    pub auth_method: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub expires_at: String,
}

/// 持久化动态 CIDR IP 访问规则（`allow` / `block`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IpRuleRecord {
    pub id: String,
    pub cidr: String,
    pub action: String,
    pub note: String,
    pub created_at: String,
    pub expires_at: Option<String>,
}

/// 短期 OIDC 授权码流状态（CSRF `state` + `nonce` + PKCE `code_verifier`）。
#[derive(Clone, Debug)]
pub struct OidcStateRecord {
    pub state: String,
    pub nonce: String,
    pub code_verifier: String,
    pub redirect_to: Option<String>,
    pub expires_at: DateTime<Utc>,
}

/// 实时吊销结果统计：被失效的会话数与被撤销的临时协助链接数。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct RevocationSummary {
    pub revoked_sessions: u64,
    pub revoked_assist_links: u64,
}

impl SqliteStore {
    /// 读取指定用户的零信任安全配置（无记录时返回安全默认：非管理员、未开 2FA）。
    pub async fn get_user_security_profile(
        &self,
        user_id: String,
    ) -> Result<UserSecurityProfile, ServerError> {
        let fallback_uid = user_id.clone();
        self.with_conn(move |conn| {
            let row = conn
                .query_row(
                    "SELECT user_id, is_admin, totp_secret_b32, totp_enabled, oidc_issuer, oidc_subject, session_revocation_epoch
                     FROM fork_user_security WHERE user_id = ?1",
                    params![user_id],
                    |r| {
                        Ok(UserSecurityProfile {
                            user_id: r.get(0)?,
                            is_admin: r.get::<_, i64>(1)? != 0,
                            totp_secret_b32: r.get(2)?,
                            totp_enabled: r.get::<_, i64>(3)? != 0,
                            oidc_issuer: r.get(4)?,
                            oidc_subject: r.get(5)?,
                            session_revocation_epoch: r.get(6)?,
                        })
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            Ok(row.unwrap_or(UserSecurityProfile {
                user_id: fallback_uid,
                ..UserSecurityProfile::default()
            }))
        })
        .await
    }

    /// 设置指定用户的管理员角色标记（幂等 UPSERT）。
    pub async fn set_user_admin(
        &self,
        user_id: String,
        is_admin: bool,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        let flag = i64::from(is_admin);
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO fork_user_security (user_id, is_admin, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(user_id) DO UPDATE SET is_admin = excluded.is_admin, updated_at = excluded.updated_at",
                params![user_id, flag, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    /// 暂存用户待确认的 TOTP Base32 密钥（尚未激活 `totp_enabled`，确认首码后才开启）。
    pub async fn store_pending_totp_secret(
        &self,
        user_id: String,
        secret_b32: String,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO fork_user_security (user_id, totp_secret_b32, totp_enabled, updated_at)
                 VALUES (?1, ?2, 0, ?3)
                 ON CONFLICT(user_id) DO UPDATE SET
                    totp_secret_b32 = excluded.totp_secret_b32,
                    totp_enabled = 0,
                    updated_at = excluded.updated_at",
                params![user_id, secret_b32, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    /// 激活用户的 TOTP 2FA（需已存在密钥）。
    pub async fn enable_user_totp(
        &self,
        user_id: String,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE fork_user_security
                     SET totp_enabled = 1, updated_at = ?2
                     WHERE user_id = ?1 AND totp_secret_b32 IS NOT NULL AND totp_secret_b32 <> ''",
                    params![user_id, now_str],
                )
                .map_err(map_sqlite_err)?;
            if affected == 0 {
                return Err(ServerError::invalid_input(
                    "totp",
                    "请先调用 /api/v1/auth/totp/setup 生成绑定密钥",
                ));
            }
            Ok(())
        })
        .await
    }

    /// 关闭并清除用户的 TOTP 2FA 密钥。
    pub async fn disable_user_totp(
        &self,
        user_id: String,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO fork_user_security (user_id, totp_secret_b32, totp_enabled, updated_at)
                 VALUES (?1, NULL, 0, ?2)
                 ON CONFLICT(user_id) DO UPDATE SET
                    totp_secret_b32 = NULL,
                    totp_enabled = 0,
                    updated_at = excluded.updated_at",
                params![user_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    /// 原子禁用或启用账号；禁用时立即吊销其全部会话 Token 与活跃临时协助链接（Fail-Closed）。
    pub async fn set_user_disabled_by_username(
        &self,
        username: String,
        disabled: bool,
        now: DateTime<Utc>,
    ) -> Result<(UserRecord, RevocationSummary), ServerError> {
        let now_str = now.to_rfc3339();
        let flag = i64::from(disabled);
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let user_opt = tx
                .query_row(
                    "SELECT id, username, password_hash, created_at, disabled
                     FROM users WHERE username = ?1",
                    params![username],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((id, uname, phash, created_raw, _)) = user_opt else {
                return Err(ServerError::NotFound(format!("未找到用户 `{username}`")));
            };
            tx.execute(
                "UPDATE users SET disabled = ?1 WHERE id = ?2",
                params![flag, id],
            )
            .map_err(map_sqlite_err)?;
            let summary = if disabled {
                revoke_user_sessions_and_links_in_tx(&tx, &id, &now_str)?
            } else {
                RevocationSummary::default()
            };
            tx.commit().map_err(map_sqlite_err)?;
            Ok((
                UserRecord {
                    id,
                    username: uname,
                    password_hash: phash,
                    created_at: parse_rfc3339(&created_raw)?,
                    disabled,
                },
                summary,
            ))
        })
        .await
    }

    /// 重置指定用户密码并立即吊销该用户全部历史会话与协助链接，防旧凭据继续滞留。
    pub async fn reset_user_password_by_username(
        &self,
        username: String,
        new_password_hash: String,
        now: DateTime<Utc>,
    ) -> Result<(UserRecord, RevocationSummary), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let user_opt = tx
                .query_row(
                    "SELECT id, username, created_at, disabled FROM users WHERE username = ?1",
                    params![username],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((id, uname, created_raw, disabled)) = user_opt else {
                return Err(ServerError::NotFound(format!("未找到用户 `{username}`")));
            };
            tx.execute(
                "UPDATE users SET password_hash = ?1 WHERE id = ?2",
                params![new_password_hash, id],
            )
            .map_err(map_sqlite_err)?;
            let summary = revoke_user_sessions_and_links_in_tx(&tx, &id, &now_str)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((
                UserRecord {
                    id,
                    username: uname,
                    password_hash: new_password_hash,
                    created_at: parse_rfc3339(&created_raw)?,
                    disabled: disabled != 0,
                },
                summary,
            ))
        })
        .await
    }

    /// 立即吊销指定用户的全部活跃会话与临时协助链接（强制踢下线 / 登出联动）。
    pub async fn revoke_all_user_sessions_by_username(
        &self,
        username: String,
        now: DateTime<Utc>,
    ) -> Result<(String, RevocationSummary), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let uid: Option<String> = tx
                .query_row(
                    "SELECT id FROM users WHERE username = ?1",
                    params![username],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some(user_id) = uid else {
                return Err(ServerError::NotFound(format!("未找到用户 `{username}`")));
            };
            let summary = revoke_user_sessions_and_links_in_tx(&tx, &user_id, &now_str)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((user_id, summary))
        })
        .await
    }

    /// 按用户 ID 吊销全部活跃会话与协助链接（供 MaxKey/OIDC Back-Channel 登出联动调用）。
    pub async fn revoke_all_user_sessions_by_id(
        &self,
        user_id: String,
        now: DateTime<Utc>,
    ) -> Result<RevocationSummary, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let summary = revoke_user_sessions_and_links_in_tx(&tx, &user_id, &now_str)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(summary)
        })
        .await
    }

    /// 按会话 ID 精确踢出单条会话。
    pub async fn revoke_session_by_id(
        &self,
        session_id: String,
        now: DateTime<Utc>,
    ) -> Result<bool, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE sessions SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
                    params![now_str, session_id],
                )
                .map_err(map_sqlite_err)?;
            Ok(affected > 0)
        })
        .await
    }

    /// 记录会话创建时的客户端 IP 与认证方式（`password` / `password+totp` / `oidc:maxkey`）。
    pub async fn record_session_meta(
        &self,
        session_id: String,
        client_ip: String,
        auth_method: String,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO fork_session_meta (session_id, client_ip, last_ip, auth_method, last_seen_at)
                 VALUES (?1, ?2, ?2, ?3, ?4)
                 ON CONFLICT(session_id) DO UPDATE SET
                    last_ip = excluded.last_ip,
                    last_seen_at = excluded.last_seen_at",
                params![session_id, client_ip, auth_method, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    /// 更新活跃会话最近访问 IP；若 IP 较上次发生变化则返回 `Some(previous_ip)`，供安全审计识别 Token 异地漂移。
    pub async fn touch_session_ip_and_detect_drift(
        &self,
        session_id: String,
        current_ip: String,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let prev: Option<String> = conn
                .query_row(
                    "SELECT last_ip FROM fork_session_meta WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let drifted = prev
                .as_deref()
                .filter(|old| !old.is_empty() && *old != "unknown" && *old != current_ip)
                .map(str::to_owned);
            conn.execute(
                "INSERT INTO fork_session_meta (session_id, client_ip, last_ip, auth_method, last_seen_at)
                 VALUES (?1, ?2, ?2, 'password', ?3)
                 ON CONFLICT(session_id) DO UPDATE SET
                    last_ip = excluded.last_ip,
                    last_seen_at = excluded.last_seen_at",
                params![session_id, current_ip, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(drifted)
        })
        .await
    }

    /// 管理员视图：列出全部账号及其安全属性、活跃会话数与设备数。
    pub async fn list_users_admin(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminUserSummary>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT u.id, u.username, u.disabled, u.created_at,
                            COALESCE(sec.is_admin, 0),
                            COALESCE(sec.totp_enabled, 0),
                            sec.oidc_issuer,
                            sec.oidc_subject,
                            (SELECT COUNT(*) FROM sessions s WHERE s.user_id = u.id AND s.revoked_at IS NULL AND s.expires_at > ?1),
                            (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id)
                     FROM users u
                     LEFT JOIN fork_user_security sec ON sec.user_id = u.id
                     ORDER BY u.created_at ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![now_str], |r| {
                    Ok(AdminUserSummary {
                        id: r.get(0)?,
                        username: r.get(1)?,
                        disabled: r.get::<_, i64>(2)? != 0,
                        created_at: r.get(3)?,
                        is_admin: r.get::<_, i64>(4)? != 0,
                        totp_enabled: r.get::<_, i64>(5)? != 0,
                        oidc_issuer: r.get(6)?,
                        oidc_subject: r.get(7)?,
                        active_sessions: r.get::<_, i64>(8)?.max(0) as u64,
                        device_count: r.get::<_, i64>(9)?.max(0) as u64,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    /// 管理员视图：列出所有未过期、未吊销的在线会话。
    pub async fn list_active_sessions_admin(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<AdminSessionSummary>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT s.id, s.user_id, u.username,
                            COALESCE(m.client_ip, 'unknown'),
                            COALESCE(m.last_ip, 'unknown'),
                            COALESCE(m.auth_method, 'password'),
                            s.created_at,
                            COALESCE(m.last_seen_at, s.created_at),
                            s.expires_at
                     FROM sessions s
                     INNER JOIN users u ON u.id = s.user_id
                     LEFT JOIN fork_session_meta m ON m.session_id = s.id
                     WHERE s.revoked_at IS NULL AND s.expires_at > ?1 AND u.disabled = 0
                     ORDER BY s.created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![now_str], |r| {
                    Ok(AdminSessionSummary {
                        session_id: r.get(0)?,
                        user_id: r.get(1)?,
                        username: r.get(2)?,
                        client_ip: r.get(3)?,
                        last_ip: r.get(4)?,
                        auth_method: r.get(5)?,
                        created_at: r.get(6)?,
                        last_seen_at: r.get(7)?,
                        expires_at: r.get(8)?,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    /// 新增或更新一条动态 CIDR IP 规则（`allow` / `block`）。
    pub async fn upsert_ip_rule(
        &self,
        cidr: String,
        action: String,
        note: String,
        expires_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<IpRuleRecord, ServerError> {
        let id = Uuid::new_v4().to_string();
        let created_str = now.to_rfc3339();
        let exp_str = expires_at.map(|dt| dt.to_rfc3339());
        let cidr_c = cidr.clone();
        let action_c = action.clone();
        let note_c = note.clone();
        let exp_c = exp_str.clone();
        let created_c = created_str.clone();
        let actual_id = self
            .with_conn(move |conn| {
                conn.execute(
                    "INSERT INTO fork_ip_rules (id, cidr, action, note, created_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(cidr) DO UPDATE SET
                        action = excluded.action,
                        note = excluded.note,
                        expires_at = excluded.expires_at",
                    params![id, cidr_c, action_c, note_c, created_c, exp_c],
                )
                .map_err(map_sqlite_err)?;
                let resolved_id: String = conn
                    .query_row(
                        "SELECT id FROM fork_ip_rules WHERE cidr = ?1",
                        params![cidr_c],
                        |r| r.get(0),
                    )
                    .map_err(map_sqlite_err)?;
                Ok(resolved_id)
            })
            .await?;
        Ok(IpRuleRecord {
            id: actual_id,
            cidr,
            action,
            note,
            created_at: created_str,
            expires_at: exp_str,
        })
    }

    /// 列出全部动态 CIDR IP 访问规则（自动过滤过期规则）。
    pub async fn list_ip_rules(&self, now: DateTime<Utc>) -> Result<Vec<IpRuleRecord>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let _ = conn.execute(
                "DELETE FROM fork_ip_rules WHERE expires_at IS NOT NULL AND expires_at <= ?1",
                params![now_str],
            );
            let mut stmt = conn
                .prepare(
                    "SELECT id, cidr, action, note, created_at, expires_at
                     FROM fork_ip_rules ORDER BY created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(IpRuleRecord {
                        id: r.get(0)?,
                        cidr: r.get(1)?,
                        action: r.get(2)?,
                        note: r.get(3)?,
                        created_at: r.get(4)?,
                        expires_at: r.get(5)?,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(map_sqlite_err)?);
            }
            Ok(out)
        })
        .await
    }

    /// 按规则 ID 或 CIDR 文本删除动态 IP 规则。
    pub async fn delete_ip_rule(&self, id_or_cidr: String) -> Result<bool, ServerError> {
        self.with_conn(move |conn| {
            let affected = conn
                .execute(
                    "DELETE FROM fork_ip_rules WHERE id = ?1 OR cidr = ?1",
                    params![id_or_cidr],
                )
                .map_err(map_sqlite_err)?;
            Ok(affected > 0)
        })
        .await
    }

    /// 持久化一条短期 OIDC 授权流状态（默认 10 分钟有效，防重放与 CSRF）。
    pub async fn create_oidc_state(
        &self,
        state: String,
        nonce: String,
        code_verifier: String,
        redirect_to: Option<String>,
        now: DateTime<Utc>,
        expires_at: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        let exp_str = expires_at.to_rfc3339();
        self.with_conn(move |conn| {
            let _ = conn.execute(
                "DELETE FROM fork_oidc_states WHERE expires_at <= ?1",
                params![now_str],
            );
            conn.execute(
                "INSERT INTO fork_oidc_states (state, nonce, code_verifier, redirect_to, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![state, nonce, code_verifier, redirect_to, now_str, exp_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    /// 原子消费一次 OIDC `state`（用完即焚，防止回调重放攻击）。
    pub async fn consume_oidc_state(
        &self,
        state: String,
        now: DateTime<Utc>,
    ) -> Result<Option<OidcStateRecord>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let _ = tx.execute(
                "DELETE FROM fork_oidc_states WHERE expires_at <= ?1",
                params![now_str],
            );
            let row = tx
                .query_row(
                    "SELECT state, nonce, code_verifier, redirect_to, expires_at
                     FROM fork_oidc_states WHERE state = ?1",
                    params![state],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((st, nonce, verifier, redirect_to, exp_raw)) = row else {
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(None);
            };
            tx.execute("DELETE FROM fork_oidc_states WHERE state = ?1", params![st])
                .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            let expires_at = parse_rfc3339(&exp_raw)?;
            if expires_at <= now {
                return Ok(None);
            }
            Ok(Some(OidcStateRecord {
                state: st,
                nonce,
                code_verifier: verifier,
                redirect_to,
                expires_at,
            }))
        })
        .await
    }

    /// 按 OIDC `(issuer, subject)` 查找已绑定的本地用户；用于 MaxKey 登录与 Back-Channel 登出联动。
    pub async fn find_user_by_oidc_identity(
        &self,
        issuer: String,
        subject: String,
    ) -> Result<Option<UserRecord>, ServerError> {
        self.with_conn(move |conn| {
            let row = conn
                .query_row(
                    "SELECT u.id, u.username, u.password_hash, u.created_at, u.disabled
                     FROM users u
                     INNER JOIN fork_user_security sec ON sec.user_id = u.id
                     WHERE sec.oidc_issuer = ?1 AND sec.oidc_subject = ?2",
                    params![issuer, subject],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            match row {
                Some((id, username, password_hash, created_raw, disabled)) => Ok(Some(UserRecord {
                    id,
                    username,
                    password_hash,
                    created_at: parse_rfc3339(&created_raw)?,
                    disabled: disabled != 0,
                })),
                None => Ok(None),
            }
        })
        .await
    }

    /// 绑定或自动配置外部 MaxKey/OIDC 账号到本地用户，并同步管理员角色标记。
    pub async fn link_oidc_identity(
        &self,
        user_id: String,
        issuer: String,
        subject: String,
        grant_admin: bool,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        let admin_flag = i64::from(grant_admin);
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO fork_user_security (user_id, is_admin, oidc_issuer, oidc_subject, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(user_id) DO UPDATE SET
                    is_admin = CASE WHEN excluded.is_admin = 1 THEN 1 ELSE fork_user_security.is_admin END,
                    oidc_issuer = excluded.oidc_issuer,
                    oidc_subject = excluded.oidc_subject,
                    updated_at = excluded.updated_at",
                params![user_id, admin_flag, issuer, subject, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }
}

/// 在同一 SQLite 事务内吊销目标用户的全部活跃会话、删除全部名下临时协助链接与房间，并递增吊销纪元。
fn revoke_user_sessions_and_links_in_tx(
    tx: &rusqlite::Transaction<'_>,
    user_id: &str,
    now_str: &str,
) -> Result<RevocationSummary, ServerError> {
    let revoked_sessions = tx
        .execute(
            "UPDATE sessions SET revoked_at = ?1 WHERE user_id = ?2 AND revoked_at IS NULL",
            params![now_str, user_id],
        )
        .map_err(map_sqlite_err)? as u64;
    let _ = tx
        .execute(
            "DELETE FROM assist_rooms WHERE code IN (SELECT code FROM assist_links WHERE owner_user_id = ?1)",
            params![user_id],
        )
        .map_err(map_sqlite_err)?;
    let revoked_assist_links = tx
        .execute(
            "DELETE FROM assist_links WHERE owner_user_id = ?1",
            params![user_id],
        )
        .map_err(map_sqlite_err)? as u64;
    let _ = tx.execute(
        "INSERT INTO fork_user_security (user_id, session_revocation_epoch, updated_at)
         VALUES (?1, 1, ?2)
         ON CONFLICT(user_id) DO UPDATE SET
            session_revocation_epoch = fork_user_security.session_revocation_epoch + 1,
            updated_at = excluded.updated_at",
        params![user_id, now_str],
    );
    Ok(RevocationSummary {
        revoked_sessions,
        revoked_assist_links,
    })
}
