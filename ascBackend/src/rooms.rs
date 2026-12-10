// 房间列表装配的公共入口（原先散落在 schedules / matchups / staff / bot）。
use std::collections::HashMap;

use diesel::prelude::*;
use serde_json::Value;

use crate::db::run_db;
use crate::error::{ApiResult, AppError};
use crate::models::MatchRoom;
use crate::schema::match_rooms;
use crate::state::AppState;

pub async fn load_rooms_json_map(state: &AppState) -> ApiResult<HashMap<i32, Value>> {
    let rooms = run_db(&state.pool, |conn| {
        match_rooms::table
            .load::<MatchRoom>(conn)
            .map_err(AppError::from)
    })
    .await?;
    Ok(rooms.into_iter().map(|r| (r.id, r.to_json())).collect())
}
