//! Fork 服务端扩展表结构的唯一真值源；全部语句幂等，不提升上游 schema 版本号。
//!
//! @author kongweiguang

use rusqlite::Transaction;

use crate::error::ServerError;

/// 协助会话、临时协助链接、设备分组/RBAC 与零信任账号/OIDC/IP 策略扩展表。
pub(crate) const FORK_SCHEMA_SQL: &str = "
    CREATE TABLE IF NOT EXISTS assist_links (
        code TEXT PRIMARY KEY,
        owner_user_id TEXT NOT NULL,
        device_name TEXT NOT NULL,
        ticket TEXT NOT NULL,
        access_mode TEXT NOT NULL,
        remaining_uses INTEGER NOT NULL,
        expires_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_assist_links_expires_at ON assist_links(expires_at);
    CREATE TABLE IF NOT EXISTS assist_rooms (
        code TEXT PRIMARY KEY,
        host_signal_token TEXT NOT NULL,
        viewer_signal_token TEXT NOT NULL,
        expires_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_assist_rooms_expires_at ON assist_rooms(expires_at);
    CREATE TABLE IF NOT EXISTS device_groups (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS group_members (
        group_id TEXT NOT NULL REFERENCES device_groups(id) ON DELETE CASCADE,
        user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        role TEXT NOT NULL,
        added_at TEXT NOT NULL,
        PRIMARY KEY (group_id, user_id)
    );
    CREATE TABLE IF NOT EXISTS group_devices (
        group_id TEXT NOT NULL REFERENCES device_groups(id) ON DELETE CASCADE,
        endpoint_id TEXT NOT NULL,
        added_at TEXT NOT NULL,
        PRIMARY KEY (group_id, endpoint_id)
    );
    CREATE TABLE IF NOT EXISTS fork_user_security (
        user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        is_admin INTEGER NOT NULL DEFAULT 0,
        totp_secret_b32 TEXT,
        totp_enabled INTEGER NOT NULL DEFAULT 0,
        oidc_issuer TEXT,
        oidc_subject TEXT,
        session_revocation_epoch INTEGER NOT NULL DEFAULT 0,
        updated_at TEXT NOT NULL
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_fork_user_security_oidc
        ON fork_user_security(oidc_issuer, oidc_subject)
        WHERE oidc_issuer IS NOT NULL AND oidc_subject IS NOT NULL;
    CREATE TABLE IF NOT EXISTS fork_oidc_states (
        state TEXT PRIMARY KEY,
        nonce TEXT NOT NULL,
        code_verifier TEXT NOT NULL,
        redirect_to TEXT,
        created_at TEXT NOT NULL,
        expires_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_fork_oidc_states_expires_at ON fork_oidc_states(expires_at);
    CREATE TABLE IF NOT EXISTS fork_ip_rules (
        id TEXT PRIMARY KEY,
        cidr TEXT NOT NULL UNIQUE,
        action TEXT NOT NULL,
        note TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL,
        expires_at TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_fork_ip_rules_action ON fork_ip_rules(action);
    CREATE TABLE IF NOT EXISTS fork_session_meta (
        session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        client_ip TEXT NOT NULL,
        last_ip TEXT NOT NULL,
        auth_method TEXT NOT NULL DEFAULT 'password',
        last_seen_at TEXT NOT NULL
    );
";

/// 在迁移事务内幂等创建全部 Fork 扩展表，并保留旧库升级安全性。
pub(crate) fn ensure_fork_schema(tx: &Transaction<'_>) -> Result<(), ServerError> {
    tx.execute_batch(FORK_SCHEMA_SQL).map_err(|err| {
        ServerError::Storage(format!("初始化 Fork 扩展表失败：{err}"))
    })
}
