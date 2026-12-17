//! SQLite 账号、会话与设备归属持久化层（`rusqlite 0.43.0` bundled SQLite + WAL + 外键 + 迁移表）。
//!
//! 所有阻塞型数据库操作均通过 `tokio::task::spawn_blocking` 执行，避免阻塞 Tokio 异步网络线程；
//! 设备目录 CRUD 与复合主键隔离逻辑拆分至子模块 `devices.rs`。
//!
//! @author kongweiguang

mod devices;
mod migrations;

pub use devices::{HeartbeatDeviceInput, PatchDeviceInput, RegisterDeviceInput, UserDeviceCounts};

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use rusqlite::{
    Connection, Error as SqliteError, ErrorCode, OptionalExtension, TransactionBehavior, params,
};
use tokio::task;
use uuid::Uuid;

use crate::{
    domain::{SessionRecord, UserRecord},
    error::ServerError,
};

/// 线程安全、支持异步调用的 SQLite 持久化仓库。
#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    /// 打开或初始化位于 `db_path` 的 SQLite 数据库，开启 WAL、外键约束并执行版本迁移。
    pub fn open(db_path: &Path) -> Result<Self, ServerError> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                ServerError::Storage(format!("创建数据库目录 `{}` 失败：{err}", parent.display()))
            })?;
        }
        let mut conn = Connection::open(db_path).map_err(|err| {
            ServerError::Storage(format!(
                "打开 SQLite 数据库 `{}` 失败：{err}",
                db_path.display()
            ))
        })?;
        configure_connection(&conn)?;
        migrations::run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// 原子创建新用户账号；用户名已存在时返回 `ServerError::Conflict`。
    pub async fn create_user(
        &self,
        username: String,
        password_hash: String,
        now: DateTime<Utc>,
    ) -> Result<UserRecord, ServerError> {
        let user_id = Uuid::new_v4().to_string();
        let created_str = now.to_rfc3339();
        let username_clone = username.clone();
        let password_hash_clone = password_hash.clone();
        let user_id_clone = user_id.clone();

        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let res = tx.execute(
                "INSERT INTO users (id, username, password_hash, created_at, disabled)
                 VALUES (?1, ?2, ?3, ?4, 0)",
                params![
                    user_id_clone,
                    username_clone,
                    password_hash_clone,
                    created_str
                ],
            );
            match res {
                Ok(_) => {
                    tx.commit().map_err(map_sqlite_err)?;
                    Ok(())
                }
                Err(SqliteError::SqliteFailure(err, _))
                    if err.code == ErrorCode::ConstraintViolation =>
                {
                    Err(ServerError::Conflict("用户名已被占用".to_owned()))
                }
                Err(err) => Err(map_sqlite_err(err)),
            }
        })
        .await?;

        Ok(UserRecord {
            id: user_id,
            username,
            password_hash,
            created_at: now,
            disabled: false,
        })
    }

    /// 按规范化用户名查询账号记录。
    pub async fn find_user_by_username(
        &self,
        username: String,
    ) -> Result<Option<UserRecord>, ServerError> {
        self.with_conn(move |conn| {
            conn.query_row(
                "SELECT id, username, password_hash, created_at, disabled
                 FROM users WHERE username = ?1",
                params![username],
                row_to_user,
            )
            .optional()
            .map_err(map_sqlite_err)?
            .transpose()
        })
        .await
    }

    /// 按用户主键查询账号记录及受控主机（`Host`）与主控端（`Controller`）分类数量。
    ///
    /// 设计说明：将受控主机数与纯主控端数显式拆分统计，保证 `/api/v1/auth/me` 的 `device_count`
    /// 与默认 `GET /api/v1/devices` 返回的受控主机列表条数严格一致，不被移动端登录节点放大。
    pub async fn get_user_with_device_counts(
        &self,
        user_id: String,
    ) -> Result<Option<(UserRecord, UserDeviceCounts)>, ServerError> {
        self.with_conn(move |conn| {
            let Some(user) = conn
                .query_row(
                    "SELECT id, username, password_hash, created_at, disabled
                     FROM users WHERE id = ?1",
                    params![user_id],
                    row_to_user,
                )
                .optional()
                .map_err(map_sqlite_err)?
                .transpose()?
            else {
                return Ok(None);
            };
            let counts = devices::query_user_device_counts(conn, &user.id)?;
            Ok(Some((user, counts)))
        })
        .await
    }

    /// 按用户主键查询账号记录与名下受控主机（`role == 'host'`）数量（向后兼容统计入口）。
    pub async fn get_user_with_device_count(
        &self,
        user_id: String,
    ) -> Result<Option<(UserRecord, u64)>, ServerError> {
        Ok(self
            .get_user_with_device_counts(user_id)
            .await?
            .map(|(user, counts)| (user, counts.host_count)))
    }

    /// 持久化新会话记录（数据库仅存储 Bearer Token 的 BLAKE3 摘要，绝不存明文）。
    pub async fn create_session(
        &self,
        user_id: String,
        token_hash: String,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> Result<SessionRecord, ServerError> {
        let session_id = Uuid::new_v4().to_string();
        let expires_at = now + chrono::TimeDelta::seconds(ttl.as_secs() as i64);
        let record = SessionRecord {
            id: session_id.clone(),
            user_id: user_id.clone(),
            token_hash: token_hash.clone(),
            created_at: now,
            expires_at,
            revoked_at: None,
        };
        let created_str = now.to_rfc3339();
        let expires_str = expires_at.to_rfc3339();

        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO sessions (id, user_id, token_hash, created_at, expires_at, revoked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
                params![session_id, user_id, token_hash, created_str, expires_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await?;

        Ok(record)
    }

    /// 根据 Token BLAKE3 摘要校验当前会话是否有效（未吊销、未过期、所属账号未禁用）。
    pub async fn authenticate_session(
        &self,
        token_hash: String,
        now: DateTime<Utc>,
    ) -> Result<Option<(SessionRecord, UserRecord)>, ServerError> {
        self.with_conn(move |conn| {
            let row_opt = conn
                .query_row(
                    "SELECT s.id, s.user_id, s.token_hash, s.created_at, s.expires_at, s.revoked_at,
                            u.id, u.username, u.password_hash, u.created_at, u.disabled
                     FROM sessions s
                     INNER JOIN users u ON u.id = s.user_id
                     WHERE s.token_hash = ?1",
                    params![token_hash],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, String>(6)?,
                            row.get::<_, String>(7)?,
                            row.get::<_, String>(8)?,
                            row.get::<_, String>(9)?,
                            row.get::<_, i64>(10)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;

            let Some((
                s_id,
                s_user_id,
                s_token_hash,
                s_created,
                s_expires,
                s_revoked,
                u_id,
                u_name,
                u_hash,
                u_created,
                u_disabled,
            )) = row_opt
            else {
                return Ok(None);
            };

            let session = SessionRecord {
                id: s_id,
                user_id: s_user_id,
                token_hash: s_token_hash,
                created_at: parse_rfc3339(&s_created)?,
                expires_at: parse_rfc3339(&s_expires)?,
                revoked_at: s_revoked.as_deref().map(parse_rfc3339).transpose()?,
            };
            let user = UserRecord {
                id: u_id,
                username: u_name,
                password_hash: u_hash,
                created_at: parse_rfc3339(&u_created)?,
                disabled: u_disabled != 0,
            };

            if user.disabled || session.revoked_at.is_some() || session.expires_at <= now {
                return Ok(None);
            }
            Ok(Some((session, user)))
        })
        .await
    }

    /// 吊销指定会话令牌（写入 `revoked_at`），使后续携带该 Token 的请求立即失效。
    pub async fn revoke_session(
        &self,
        token_hash: String,
        now: DateTime<Utc>,
    ) -> Result<bool, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE sessions SET revoked_at = ?1
                     WHERE token_hash = ?2 AND revoked_at IS NULL",
                    params![now_str, token_hash],
                )
                .map_err(map_sqlite_err)?;
            Ok(affected > 0)
        })
        .await
    }

    /// 清理所有已过期（`expires_at <= now`）或已吊销（`revoked_at IS NOT NULL`）的会话记录，返回删除行数。
    ///
    /// 设计说明：
    /// - 在单个 `Immediate` 事务内先批量删除所有 `revoked_at IS NOT NULL` 记录；
    /// - 再通过 SQLite `julianday` 粗筛叠加 1 秒安全边界，并在 Rust 侧精确按 RFC3339 UTC 时刻比较
    ///   `expires_at <= now`，兼容不同时区偏移与纳秒精度格式，防止长期运行后 `sessions` 表无限膨胀。
    pub async fn purge_expired_and_revoked_sessions(
        &self,
        now: DateTime<Utc>,
    ) -> Result<u64, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;

            let revoked_deleted = tx
                .execute("DELETE FROM sessions WHERE revoked_at IS NOT NULL", [])
                .map_err(map_sqlite_err)?;

            let candidates: Vec<(String, String)> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, expires_at FROM sessions
                         WHERE julianday(expires_at) IS NULL
                            OR julianday(expires_at) <= julianday(?1) + (1.0 / 86400.0)",
                    )
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map(params![now_str], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })
                    .map_err(map_sqlite_err)?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?
            };

            let mut expired_deleted = 0usize;
            for (session_id, expires_raw) in candidates {
                let is_expired = parse_rfc3339(&expires_raw).is_ok_and(|dt| dt <= now);
                if is_expired {
                    expired_deleted += tx
                        .execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
                        .map_err(map_sqlite_err)?;
                }
            }

            tx.commit().map_err(map_sqlite_err)?;
            Ok((revoked_deleted + expired_deleted) as u64)
        })
        .await
    }

    /// 统计当前 `sessions` 表中的总行数，用于长期稳定性验证与清理后观测。
    pub async fn count_sessions(&self) -> Result<u64, ServerError> {
        self.with_conn(|conn| {
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .map_err(map_sqlite_err)?;
            Ok(count.max(0) as u64)
        })
        .await
    }
}

/// 持久化创建一次性临时协助链接的结构化参数。
pub struct NewAssistLinkRow {
    pub code: String,
    pub owner_user_id: String,
    pub device_name: String,
    pub ticket: String,
    pub access_mode: String,
    pub remaining_uses: u32,
    pub expires_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub max_stored: usize,
    /// 主控端（被控主机上的桌面端应答器）专用信令令牌，仅随创建响应返回给签发者。
    pub host_signal_token: String,
    /// 浏览器观看端专用信令令牌，随核销响应返回给一次性链接持有者。
    pub viewer_signal_token: String,
}

impl SqliteStore {
    /// 持久化创建一条一次性限时临时协助链接记录，同时清理过期/已耗尽条目。
    pub async fn create_assist_link(&self, row: NewAssistLinkRow) -> Result<(), ServerError> {
        let now_str = row.now.to_rfc3339();
        let exp_str = row.expires_at.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM assist_links WHERE expires_at <= ?1 OR remaining_uses <= 0",
                params![now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM assist_rooms WHERE expires_at <= ?1",
                params![now_str],
            )
            .map_err(map_sqlite_err)?;
            let count: i64 = tx
                .query_row("SELECT COUNT(*) FROM assist_links", [], |r| r.get(0))
                .map_err(map_sqlite_err)?;
            if count as usize >= row.max_stored {
                return Err(ServerError::TooManyRequests {
                    retry_after_secs: 60,
                });
            }
            tx.execute(
                "INSERT INTO assist_links
                 (code, owner_user_id, device_name, ticket, access_mode, remaining_uses, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    row.code,
                    row.owner_user_id,
                    row.device_name,
                    row.ticket,
                    row.access_mode,
                    i64::from(row.remaining_uses),
                    exp_str
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO assist_rooms
                 (code, host_signal_token, viewer_signal_token, expires_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    row.code,
                    row.host_signal_token,
                    row.viewer_signal_token,
                    exp_str
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }
}

impl SqliteStore {
    /// 查询一次性协助房间对应的主控端/观看端信令令牌（同时清理过期房间）。
    /// 未签发过协助链接的普通房间返回 `None`，保持对旧信令调用方的兼容。
    pub async fn assist_room_signal_tokens(
        &self,
        code: String,
        now: DateTime<Utc>,
    ) -> Result<Option<(String, String)>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            conn.execute(
                "DELETE FROM assist_rooms WHERE expires_at <= ?1",
                params![now_str],
            )
            .map_err(map_sqlite_err)?;
            conn.query_row(
                "SELECT host_signal_token, viewer_signal_token
                 FROM assist_rooms WHERE code = ?1",
                params![code],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(map_sqlite_err)
        })
        .await
    }
}

impl SqliteStore {
    /// 原子核销并消费一次临时协助链接（用尽即焚，支持跨重启持久化）。
    pub async fn redeem_assist_link(
        &self,
        code: String,
        now: DateTime<Utc>,
    ) -> Result<Option<(String, String, String, String, u32, DateTime<Utc>)>, ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM assist_links WHERE expires_at <= ?1 OR remaining_uses <= 0",
                params![now_str],
            )
            .map_err(map_sqlite_err)?;
            let row = tx
                .query_row(
                    "SELECT owner_user_id, device_name, ticket, access_mode, remaining_uses, expires_at
                     FROM assist_links WHERE code = ?1",
                    params![code],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some((owner_user_id, device_name, ticket, access_mode, rem, exp_raw)) = row else {
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(None);
            };
            let next_rem = (rem - 1).max(0) as u32;
            if next_rem == 0 {
                tx.execute("DELETE FROM assist_links WHERE code = ?1", params![code])
                    .map_err(map_sqlite_err)?;
            } else {
                tx.execute(
                    "UPDATE assist_links SET remaining_uses = ?1 WHERE code = ?2",
                    params![i64::from(next_rem), code],
                )
                .map_err(map_sqlite_err)?;
            }
            tx.commit().map_err(map_sqlite_err)?;
            let expires_at = parse_rfc3339(&exp_raw)?;
            Ok(Some((
                owner_user_id,
                device_name,
                ticket,
                access_mode,
                next_rem,
                expires_at,
            )))
        })
        .await
    }

    /// 创建团队设备分组，并自动将创建者写入 `group_members` 授予 `owner` 角色。
    pub async fn create_device_group(
        &self,
        name: String,
        owner_user_id: String,
        now: DateTime<Utc>,
    ) -> Result<String, ServerError> {
        let group_id = Uuid::new_v4().to_string();
        let gid_ret = group_id.clone();
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO device_groups (id, name, owner_user_id, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![group_id, name, owner_user_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "INSERT INTO group_members (group_id, user_id, role, added_at)
                 VALUES (?1, ?2, 'owner', ?3)",
                params![group_id, owner_user_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(gid_ret)
        })
        .await
    }

    /// 列出指定用户所属全部设备分组及角色。
    pub async fn list_user_groups(
        &self,
        user_id: String,
    ) -> Result<Vec<(String, String, String, String)>, ServerError> {
        self.with_conn(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT g.id, g.name, m.role, g.created_at
                     FROM device_groups g
                     INNER JOIN group_members m ON m.group_id = g.id
                     WHERE m.user_id = ?1
                     ORDER BY g.created_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![user_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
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

    /// 查询用户在指定设备分组中的 RBAC 角色（非成员返回 `None`）。
    pub async fn get_group_member_role(
        &self,
        group_id: String,
        user_id: String,
    ) -> Result<Option<String>, ServerError> {
        self.with_conn(move |conn| {
            conn.query_row(
                "SELECT role FROM group_members WHERE group_id = ?1 AND user_id = ?2",
                params![group_id, user_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(map_sqlite_err)
        })
        .await
    }

    /// 按用户名向设备分组添加或更新成员角色。
    pub async fn upsert_group_member_by_username(
        &self,
        group_id: String,
        username: String,
        role: String,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            let target_uid: Option<String> = conn
                .query_row(
                    "SELECT id FROM users WHERE username = ?1",
                    params![username],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            let Some(uid) = target_uid else {
                return Err(ServerError::NotFound(format!("未找到用户 `{username}`")));
            };
            // 通过 UPSERT 的 WHERE 门禁原子保护 owner：分组创建者的角色不允许被
            // admin/其他成员覆盖或降级（0 行受影响即视为越权修改 owner）。
            let changed = conn
                .execute(
                    "INSERT INTO group_members (group_id, user_id, role, added_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(group_id, user_id) DO UPDATE SET role = excluded.role
                 WHERE group_members.role <> 'owner'",
                    params![group_id, uid, role, now_str],
                )
                .map_err(map_sqlite_err)?;
            if changed == 0 {
                return Err(ServerError::Forbidden(
                    "不允许修改设备分组 owner 的角色".to_owned(),
                ));
            }
            Ok(())
        })
        .await
    }

    /// 绑定受控设备到指定团队设备分组。
    pub async fn bind_device_to_group(
        &self,
        group_id: String,
        endpoint_id: String,
        now: DateTime<Utc>,
    ) -> Result<(), ServerError> {
        let now_str = now.to_rfc3339();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO group_devices (group_id, endpoint_id, added_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(group_id, endpoint_id) DO UPDATE SET added_at = excluded.added_at",
                params![group_id, endpoint_id, now_str],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })
        .await
    }

    /// 列出团队设备分组下已绑定的全部设备端点。
    pub async fn list_group_devices(
        &self,
        group_id: String,
    ) -> Result<Vec<(String, String)>, ServerError> {
        self.with_conn(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT endpoint_id, added_at FROM group_devices
                     WHERE group_id = ?1 ORDER BY added_at DESC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![group_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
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

    pub(crate) async fn with_conn<F, R>(&self, work: F) -> Result<R, ServerError>
    where
        F: FnOnce(&mut Connection) -> Result<R, ServerError> + Send + 'static,
        R: Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        task::spawn_blocking(move || {
            let mut guard = conn
                .lock()
                .map_err(|_| ServerError::Storage("SQLite 连接互斥锁已损坏".to_owned()))?;
            work(&mut guard)
        })
        .await
        .map_err(|err| ServerError::Internal(format!("SQLite 后台任务异常终止：{err}")))?
    }
}

/// 配置连接级安全与并发参数（WAL 模式、外键约束、5 秒忙等待超时）。
fn configure_connection(conn: &Connection) -> Result<(), ServerError> {
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(map_sqlite_err)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(map_sqlite_err)?;
    Ok(())
}

/// 将 SQLite 行映射为 `UserRecord`。
fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<UserRecord, ServerError>> {
    let id: String = row.get(0)?;
    let username: String = row.get(1)?;
    let password_hash: String = row.get(2)?;
    let created_raw: String = row.get(3)?;
    let disabled: i64 = row.get(4)?;
    Ok(parse_rfc3339(&created_raw).map(|created_at| UserRecord {
        id,
        username,
        password_hash,
        created_at,
        disabled: disabled != 0,
    }))
}

/// 解析 RFC3339 时间戳为 UTC `DateTime`。
pub(crate) fn parse_rfc3339(raw: &str) -> Result<DateTime<Utc>, ServerError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| ServerError::Storage(format!("解析时间戳 `{raw}` 失败：{err}")))
}

/// 将底层 `rusqlite::Error` 统一包装为 `ServerError::Storage`。
pub(crate) fn map_sqlite_err(err: SqliteError) -> ServerError {
    ServerError::Storage(err.to_string())
}
