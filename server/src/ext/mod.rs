//! Fork 服务端扩展模块边界：扩展表结构、零信任账号/2FA/IP 策略、MaxKey OIDC 接入与 AI 安全审计统一收口于此。
//!
//! @author kongweiguang

pub mod access_guard;
pub mod account_store;
pub mod admin;
pub mod audit_ai;
pub mod audit_report;
pub mod audit_rules;
pub mod cli_ops;
pub mod oidc;
pub mod schema;
pub mod security_audit;
pub mod totp;
