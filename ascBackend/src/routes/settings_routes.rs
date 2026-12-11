// 统一设置路由（合并原 tournament-settings、season-config、rank-config）
//
//   GET /api/settings   合并返回比赛设置 + 赛季配置 + 段位限制配置
//   PUT /api/settings   更新比赛设置键值（管理员）
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use diesel::prelude::*;
use serde_json::{Value, json};

use crate::db::run_db;
use crate::error::{ApiResult, AppError, ok, ok_msg};
use crate::models::TournamentSetting;
use crate::schema::tournament_settings;
use crate::settings::{default_settings, parse_value};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/settings", get(get_settings).put(update_settings))
}

// ============ GET /api/settings ============

async fn get_settings(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows = run_db(&state.pool, |conn| {
        tournament_settings::table
            .load::<TournamentSetting>(conn)
            .map_err(AppError::from)
    })
    .await?;
    let mut settings = serde_json::Map::new();
    for (k, v) in default_settings() {
        settings.insert(k.to_string(), v);
    }
    for row in &rows {
        settings.insert(row.setting_key.clone(), parse_value(&row.setting_value));
    }
    // 赛季池：seasons 为 { 赛季id: { name, status } } 字典，
    // 据此派生旧版兼容的 availableSeasons 列表（value=id, label=name）
    let available: Vec<Value> = settings
        .get("seasons")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .map(|(id, v)| {
                    json!({
                        "value": id,
                        "label": v.get("name").and_then(|n| n.as_str()).unwrap_or(id).to_string(),
                        "status": v.get("status").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    settings.insert("availableSeasons".to_string(), json!(available));
    Ok(ok(Value::Object(settings)))
}

// ============ PUT /api/settings ============

async fn update_settings(
    State(state): State<AppState>,
    _admin: crate::auth::AdminUser,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    // 支持平铺对象或 { settings: {...} } 两种形式
    let obj = if let Some(s) = body.get("settings") {
        s.clone()
    } else {
        body.clone()
    };
    let Some(map) = obj.as_object() else {
        return Err(AppError::bad_request("无效的设置数据"));
    };
    if map
        .get("tournament_name")
        .and_then(|v| v.as_str())
        .map(|s| s.is_empty())
        .unwrap_or(false)
    {
        return Err(AppError::bad_request("比赛名称不能为空"));
    }
    let pairs: Vec<(String, String)> = map
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| {
            if k.len() > 200 {
                return Err(AppError::bad_request(format!(
                    "设置项名称过长：{}",
                    crate::security::truncate(k, 40)
                )));
            }
            let raw = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            // rules 与赛季规则同源（长 Markdown），单独按正文上限；名称按标题上限；其余设置值 ≤2000
            let max = match k.as_str() {
                "rules" => 200_000,
                "tournament_name" => 300,
                _ => 2_000,
            };
            // 额外限制字节数：sanitize_html 对超 200KB 输入会返回空串，提前拒绝
            if raw.chars().count() > max || (k.as_str() == "rules" && raw.len() > 200_000) {
                return Err(AppError::bad_request(format!(
                    "设置项 {k} 的值过长（最多 {max} 字）"
                )));
            }
            let value = if matches!(k.as_str(), "rules" | "tournament_name") {
                crate::security::sanitize_html(&raw)
            } else {
                raw
            };
            Ok((k.clone(), value))
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    if pairs.is_empty() {
        return Err(AppError::bad_request("没有要更新的设置"));
    }
    run_db(&state.pool, move |conn| {
        conn.transaction(|txn| {
            for (key, value) in &pairs {
                // upsert：存在则更新，不存在则插入
                let existing: Option<i32> = tournament_settings::table
                    .filter(tournament_settings::setting_key.eq(key))
                    .select(tournament_settings::id)
                    .first(txn)
                    .optional()
                    .map_err(AppError::from)?;
                let now = chrono::Utc::now().naive_utc();
                if let Some(id) = existing {
                    diesel::update(tournament_settings::table.find(id))
                        .set((
                            tournament_settings::setting_value.eq(value),
                            tournament_settings::updated_at.eq(now),
                        ))
                        .execute(txn)
                        .map_err(AppError::from)?;
                } else {
                    diesel::insert_into(tournament_settings::table)
                        .values((
                            tournament_settings::setting_key.eq(key),
                            tournament_settings::setting_value.eq(value),
                            tournament_settings::created_at.eq(now),
                            tournament_settings::updated_at.eq(now),
                        ))
                        .execute(txn)
                        .map_err(AppError::from)?;
                }
            }
            Ok(())
        })
    })
    .await?;
    Ok(ok_msg("比赛设置更新成功", Value::Null))
}
