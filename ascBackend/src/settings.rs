// 赛事设置的单一事实源：默认值、字符串解析、赛季参数与当前赛季读取。
// 原先这些逻辑散落在 settings_routes / bot_routes / users_routes / schedules_routes。
use std::collections::HashMap;

use diesel::prelude::*;
use serde_json::{Value, json};

use crate::db::run_db;
use crate::error::{ApiResult, AppError};
use crate::models::TournamentSetting;
use crate::schema::tournament_settings;
use crate::state::AppState;

pub fn default_settings() -> Vec<(&'static str, Value)> {
    vec![
        ("tournament_name", json!("")),
        ("max_pp_for_registration", json!(7000)),
        ("min_pp_for_registration", json!(0)),
        ("current_season", json!("s1")),
        ("current_season_stage", json!("registration")),
        ("registration_enabled", json!(true)),
        ("mappool_visible", json!(false)),
        // 是否使用 g0v0 私服比赛：开启后报名才要求绑定 g0v0 账号
        ("use_gv0", json!(false)),
    ]
}

/// 将字符串值转换为合适的 JSON 类型（与原版解析逻辑一致）
pub fn parse_value(raw: &str) -> Value {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        return v;
    }
    match raw.parse::<f64>() {
        Ok(n) if !raw.trim().is_empty() => return json!(n),
        _ => {}
    }
    match raw {
        "true" => json!(true),
        "false" => json!(false),
        _ => json!(raw),
    }
}

/// 设置值可能是裸字符串，也可能是 JSON 编码的字符串
pub fn setting_str(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => s,
        _ => raw.to_string(),
    }
}

pub fn setting_bool(raw: Option<&String>) -> bool {
    raw.map(|r| match serde_json::from_str::<Value>(r) {
        Ok(Value::Bool(b)) => b,
        _ => r.trim().eq_ignore_ascii_case("true"),
    })
    .unwrap_or(false)
}

pub fn setting_number(raw: Option<&String>) -> Option<f64> {
    raw.and_then(|r| match serde_json::from_str::<Value>(r) {
        Ok(Value::Number(n)) => n.as_f64(),
        _ => r.trim().parse::<f64>().ok(),
    })
}

/// 读取全部 tournament_settings 为 HashMap（agent / bot / 后台共用）
pub async fn load_settings_map(state: &AppState) -> ApiResult<HashMap<String, String>> {
    load_settings_map_from_pool(&state.pool).await
}

/// 仅有 DbPool 时（如 agent 工具）的设置读取
pub async fn load_settings_map_from_pool(
    pool: &crate::db::DbPool,
) -> ApiResult<HashMap<String, String>> {
    let rows = run_db(pool, |conn| {
        tournament_settings::table
            .load::<TournamentSetting>(conn)
            .map_err(AppError::from)
    })
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.setting_key, r.setting_value))
        .collect())
}

/// 规范化赛季值：兼容 JSON 编码字符串（"s1"），去空白、统一小写，空值回退 s1。
fn normalize_season(raw: Option<&str>) -> String {
    raw.and_then(|v| {
        let v = v.trim();
        let decoded = serde_json::from_str::<Value>(v)
            .ok()
            .and_then(|x| x.as_str().map(str::to_string))
            .unwrap_or_else(|| v.trim_matches(|c| c == '"' || c == '\'').to_string());
        let s = decoded.trim().to_ascii_lowercase();
        (!s.is_empty()).then_some(s)
    })
    .unwrap_or_else(|| "s1".to_string())
}

/// 读取当前赛季（tournament_settings.current_season），默认 s1。
/// 统一原先 users_routes / schedules_routes 两套不同实现。
pub async fn current_season(state: &AppState) -> ApiResult<String> {
    let raw = run_db(&state.pool, |conn| {
        tournament_settings::table
            .filter(tournament_settings::setting_key.eq("current_season"))
            .select(tournament_settings::setting_value)
            .first::<String>(conn)
            .optional()
            .map_err(AppError::from)
    })
    .await?;
    Ok(normalize_season(raw.as_deref()))
}

/// 防止 season 参数被用于路径穿越
pub fn valid_season_id(season: &str) -> bool {
    !season.is_empty()
        && !season.eq_ignore_ascii_case("all")
        && season != "全部"
        && season.len() <= 32
        && season
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 统一赛季查询参数：trim → 小写 → 空/all/全部 视为不过滤 → 校验。
pub fn parse_season_param(value: Option<&str>) -> ApiResult<Option<String>> {
    let season = value
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all") && *s != "全部")
        .map(|s| s.to_ascii_lowercase());
    if season.as_deref().is_some_and(|s| !valid_season_id(s)) {
        return Err(AppError::bad_request("无效的赛季 ID"));
    }
    Ok(season)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn season_values_are_normalized() {
        assert_eq!(normalize_season(Some("\"S1\"")), "s1");
        assert_eq!(normalize_season(Some(" 'S2' ")), "s2");
        assert_eq!(normalize_season(Some("  ")), "s1");
        assert_eq!(normalize_season(None), "s1");
    }

    #[test]
    fn season_params_treat_all_as_no_filter() {
        assert_eq!(parse_season_param(Some("ALL")).unwrap(), None);
        assert_eq!(parse_season_param(Some("  ")).unwrap(), None);
        assert_eq!(
            parse_season_param(Some(" Ro16 ")).unwrap().as_deref(),
            Some("ro16")
        );
        assert!(parse_season_param(Some("../etc")).is_err());
    }
}
