// 权限判定的单一入口：原先 ~10 处「permissions_json → 取 isadmin → forbidden」。
use diesel::prelude::*;
use serde_json::{Value, json};

use crate::db::run_db;
use crate::enums::{RegistrationStatus, UserGroup};
use crate::error::{ApiResult, AppError};
use crate::schema::users;
use crate::state::AppState;

/// 权限判定：isadmin = userGroup==admin；isplayer = 非管理员且已报名
pub async fn permissions_json(state: &AppState, osu_id: &str) -> ApiResult<Value> {
    let osu_id = osu_id.to_string();
    let u = run_db(&state.pool, move |conn| {
        users::table
            .filter(users::osu_id.eq(&osu_id))
            .select((users::user_group, users::registration_status))
            .first::<(UserGroup, RegistrationStatus)>(conn)
            .optional()
            .map_err(AppError::from)
    })
    .await?;
    let is_admin = u
        .as_ref()
        .map(|(g, _)| *g == UserGroup::Admin)
        .unwrap_or(false);
    let is_registered = u
        .as_ref()
        .map(|(_, s)| {
            matches!(
                s,
                RegistrationStatus::Registered | RegistrationStatus::Approved
            )
        })
        .unwrap_or(false);
    Ok(json!({
        "isplayer": !is_admin && is_registered,
        "isadmin": is_admin,
    }))
}

pub async fn is_admin_osu(state: &AppState, osu_id: &str) -> ApiResult<bool> {
    Ok(permissions_json(state, osu_id).await?["isadmin"]
        .as_bool()
        .unwrap_or(false))
}

/// 管理员校验（自定义错误文案）
pub async fn require_admin_osu_msg(state: &AppState, osu_id: &str, message: &str) -> ApiResult<()> {
    if !is_admin_osu(state, osu_id).await? {
        return Err(AppError::forbidden(message.to_string()));
    }
    Ok(())
}

/// 管理员校验（默认文案）
pub async fn require_admin_osu(state: &AppState, osu_id: &str) -> ApiResult<()> {
    require_admin_osu_msg(state, osu_id, "需要管理员权限").await
}

/// 选图系统访问校验（沿用原文案）
pub async fn require_map_access(state: &AppState, osu_id: &str) -> ApiResult<()> {
    require_admin_osu_msg(state, osu_id, "您没有权限访问选图系统").await
}
