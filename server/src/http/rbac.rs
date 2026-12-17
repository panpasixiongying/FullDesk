//! 企业级多用户团队设备分组与 RBAC 角色权限控制（`/api/v1/groups*`）。
//!
//! 角色阶梯：
//! - `owner`：群组创建者，拥有全部管理、授权与全控权限；
//! - `admin`：群组管理员，可增删成员与绑定设备、全控组内设备；
//! - `operator`：运维操作员，可对组内设备发起全控与观看，不可修改成员；
//! - `viewer`：只读观察员，仅可对组内设备发起只读观看。

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::{
    error::ServerError,
    http::{AppState, AuthenticatedSession},
};

#[derive(Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
}

#[derive(Serialize)]
pub struct GroupSummary {
    pub id: String,
    pub name: String,
    pub my_role: String,
    pub can_manage: bool,
    pub can_control: bool,
    pub can_view: bool,
    pub created_at: String,
}

#[derive(Serialize)]
pub struct ListGroupsResponse {
    pub groups: Vec<GroupSummary>,
}

#[derive(Deserialize)]
pub struct UpsertMemberRequest {
    pub username: String,
    pub role: String,
}

#[derive(Serialize)]
pub struct MemberUpdatedResponse {
    pub group_id: String,
    pub username: String,
    pub role: String,
}

#[derive(Deserialize)]
pub struct BindGroupDeviceRequest {
    pub endpoint_id: String,
}

#[derive(Serialize)]
pub struct GroupDeviceEntry {
    pub endpoint_id: String,
    pub added_at: String,
}

#[derive(Serialize)]
pub struct GroupDevicesResponse {
    pub group_id: String,
    pub my_role: String,
    pub can_manage: bool,
    pub can_control: bool,
    pub can_view: bool,
    pub devices: Vec<GroupDeviceEntry>,
}

pub fn role_capabilities(role: &str) -> (bool, bool, bool) {
    match role {
        "owner" | "admin" => (true, true, true),
        "operator" => (false, true, true),
        "viewer" => (false, false, true),
        _ => (false, false, false),
    }
}

/// `POST /api/v1/groups`：新建团队设备分组，创建者自动授予 `owner` 角色。
pub async fn create_group(
    State(state): State<AppState>,
    auth: AuthenticatedSession,
    Json(req): Json<CreateGroupRequest>,
) -> Result<(StatusCode, Json<GroupSummary>), ServerError> {
    let name = req.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(ServerError::invalid_input(
            "name",
            "设备分组名称必须在 1~64 个字符之间",
        ));
    }
    let now = Utc::now();
    let id = state
        .store
        .create_device_group(name.clone(), auth.user.id, now)
        .await?;
    let (can_manage, can_control, can_view) = role_capabilities("owner");
    Ok((
        StatusCode::CREATED,
        Json(GroupSummary {
            id,
            name,
            my_role: "owner".to_owned(),
            can_manage,
            can_control,
            can_view,
            created_at: now.to_rfc3339(),
        }),
    ))
}

/// `GET /api/v1/groups`：列出当前用户所属全部团队设备分组及对应 RBAC 权限位。
pub async fn list_groups(
    State(state): State<AppState>,
    auth: AuthenticatedSession,
) -> Result<Json<ListGroupsResponse>, ServerError> {
    let rows = state.store.list_user_groups(auth.user.id).await?;
    let groups = rows
        .into_iter()
        .map(|(id, name, my_role, created_at)| {
            let (can_manage, can_control, can_view) = role_capabilities(&my_role);
            GroupSummary {
                id,
                name,
                my_role,
                can_manage,
                can_control,
                can_view,
                created_at,
            }
        })
        .collect();
    Ok(Json(ListGroupsResponse { groups }))
}

/// `POST /api/v1/groups/{group_id}/members`：向分组添加成员或变更角色（需 `owner` / `admin`）。
pub async fn upsert_group_member(
    State(state): State<AppState>,
    auth: AuthenticatedSession,
    Path(group_id): Path<String>,
    Json(req): Json<UpsertMemberRequest>,
) -> Result<Json<MemberUpdatedResponse>, ServerError> {
    let role = match req.role.trim() {
        "admin" | "operator" | "viewer" => req.role.trim().to_owned(),
        other => {
            return Err(ServerError::invalid_input(
                "role",
                format!("无效角色 `{other}`，仅允许 admin / operator / viewer"),
            ));
        }
    };
    let caller_role = state
        .store
        .get_group_member_role(group_id.clone(), auth.user.id)
        .await?
        .ok_or_else(|| ServerError::Forbidden("无权管理该设备分组".to_owned()))?;
    if !matches!(caller_role.as_str(), "owner" | "admin") {
        return Err(ServerError::Forbidden(
            "仅分组 owner 或 admin 允许增改团队成员".to_owned(),
        ));
    }
    let username = req.username.trim().to_owned();
    state
        .store
        .upsert_group_member_by_username(
            group_id.clone(),
            username.clone(),
            role.clone(),
            Utc::now(),
        )
        .await?;
    Ok(Json(MemberUpdatedResponse {
        group_id,
        username,
        role,
    }))
}

/// `POST /api/v1/groups/{group_id}/devices`：将设备 `endpoint_id` 绑定到分组（需 `owner` / `admin`）。
pub async fn bind_group_device(
    State(state): State<AppState>,
    auth: AuthenticatedSession,
    Path(group_id): Path<String>,
    Json(req): Json<BindGroupDeviceRequest>,
) -> Result<(StatusCode, Json<GroupDeviceEntry>), ServerError> {
    let caller_role = state
        .store
        .get_group_member_role(group_id.clone(), auth.user.id)
        .await?
        .ok_or_else(|| ServerError::Forbidden("无权操作该设备分组".to_owned()))?;
    if !matches!(caller_role.as_str(), "owner" | "admin") {
        return Err(ServerError::Forbidden(
            "仅分组 owner 或 admin 允许绑定设备".to_owned(),
        ));
    }
    let endpoint_id = req.endpoint_id.trim().to_owned();
    if endpoint_id.is_empty() || endpoint_id.len() > 128 {
        return Err(ServerError::invalid_input(
            "endpoint_id",
            "endpoint_id 不能为空且不超过 128 字符",
        ));
    }
    let added_at = Utc::now();
    state
        .store
        .bind_device_to_group(group_id, endpoint_id.clone(), added_at)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(GroupDeviceEntry {
            endpoint_id,
            added_at: added_at.to_rfc3339(),
        }),
    ))
}

/// `GET /api/v1/groups/{group_id}/devices`：查询分组内绑定设备及当前调用者有效 RBAC 权限。
pub async fn list_group_devices(
    State(state): State<AppState>,
    auth: AuthenticatedSession,
    Path(group_id): Path<String>,
) -> Result<Json<GroupDevicesResponse>, ServerError> {
    let my_role = state
        .store
        .get_group_member_role(group_id.clone(), auth.user.id)
        .await?
        .ok_or_else(|| ServerError::Forbidden("无权访问该设备分组".to_owned()))?;
    let (can_manage, can_control, can_view) = role_capabilities(&my_role);
    let rows = state.store.list_group_devices(group_id.clone()).await?;
    let devices = rows
        .into_iter()
        .map(|(endpoint_id, added_at)| GroupDeviceEntry {
            endpoint_id,
            added_at,
        })
        .collect();
    Ok(Json(GroupDevicesResponse {
        group_id,
        my_role,
        can_manage,
        can_control,
        can_view,
        devices,
    }))
}
