// AstrBot 专用接口（服务端到服务端调用，使用 X-Bot-Token 鉴权）
//
// 身份模型：bot token 只证明“请求来自机器人”，具体选手身份必须来自
//   bot_platform_bindings（platform + platformUserId -> osu_id）。
// 绑定码由网站登录用户生成，机器人私聊兑换；不使用 users.qq 做鉴权。
//
//   GET  /api/bot/rules?season=                     比赛规则与赛事信息
//   GET  /api/bot/settings                          全局比赛设置
//   GET  /api/bot/mappool?season=&category=         公开图池（visible + approved）
//   GET  /api/bot/rooms?all=&round=                 房间列表（默认只返回可预约房间）
//   GET  /api/bot/whoami?platform=&platformUserId=  当前平台身份绑定了谁
//   GET  /api/bot/players?platform=&platformUserId= 选手档案 / 可预约对战 / 下一场
//   GET  /api/bot/messages?platform=&platformUserId= 收到的消息
//   GET  /api/bot/schedules?platform=&platformUserId= 赛程列表（管理员）
//   POST /api/bot/scores                             记录比分（管理员）
//   POST /api/bot/bind                              用一次性绑定码绑定平台身份
//   POST /api/bot/bind-link                         生成私聊一键绑定链接
//   POST /api/bot/book                              预约房间（必须带 matchupId；只带 roomId 时返回对战安排）
//   POST /api/bot/book/respond                      接受/拒绝预约邀请
//
// 网站侧（SessionUser）：
//   POST   /api/me/bot-bind-code             生成一次性绑定码
//   POST   /api/me/bot-bind-link             查看绑定链接（不消耗）
//   POST   /api/me/bot-bind-link/confirm     确认绑定（消耗链接）
//   GET    /api/me/bot-bindings              查看已绑定平台身份
//   DELETE /api/me/bot-bindings/{id}         解绑
use std::collections::{BTreeMap, HashMap};

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::StatusCode;
use axum::http::header;
use axum::http::request::Parts;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use diesel::pg::PgConnection;
use diesel::prelude::*;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::db::run_db;
use crate::enums::{
    MatchupStatus, MessageStatus, MessageType, RegistrationStatus, RoomStatus, ScheduleStatus,
    UserGroup, stage_label, stage_to_category,
};
use crate::error::{ApiResult, AppError, ok, ok_msg};
use crate::models::{
    BotBindCode, BotBindLink, BotPlatformBinding, MapSelection, MatchRoom, MatchSchedule, Message,
    PlayerMatchup, User,
};
use crate::routes::messages_routes::{apply_message_action, load_message};
use crate::routes::schedules_routes::{claimed_room_ids, load_bookable_room, notify_booking};
use crate::schema::{
    bot_bind_codes, bot_bind_links, bot_platform_bindings, map_selections, match_rooms,
    match_schedules, messages, player_matchups, season_rules, users,
};
use crate::settings::{
    current_season, load_settings_map, parse_season_param, setting_bool, setting_number,
    setting_str, valid_season_id,
};
use crate::state::AppState;

const BIND_CODE_TTL_MINUTES: i64 = 10;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/bot/rules", get(bot_rules))
        .route("/api/bot/settings", get(bot_settings))
        .route("/api/bot/mappool", get(bot_mappool))
        .route("/api/bot/rooms", get(bot_rooms))
        .route("/api/bot/whoami", get(bot_whoami))
        .route("/api/bot/players", get(bot_player))
        .route("/api/bot/messages", get(bot_messages))
        .route("/api/bot/schedules", get(bot_schedules))
        .route("/api/bot/scores", post(bot_record_score))
        .route("/api/bot/bind", post(bot_bind))
        .route("/api/bot/bind-link", post(create_bot_bind_link))
        .route("/api/bot/book", post(bot_book))
        .route("/api/bot/book/respond", post(bot_respond))
        .route("/api/me/bot-bind-code", post(create_bot_bind_code))
        .route("/api/me/bot-bind-link", post(inspect_bot_bind_link))
        .route("/api/me/bot-bind-link/confirm", post(confirm_bot_bind_link))
        .route("/api/me/bot-bindings", get(list_bot_bindings))
        .route("/api/me/bot-bindings/{id}", delete(delete_bot_binding))
}

// ============ 鉴权 ============

/// Bot 专用鉴权：X-Bot-Token 或 Authorization: Bearer <token>
pub struct BotAuth;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

impl FromRequestParts<AppState> for BotAuth {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let expected = state.config.bot_token.trim();
        if expected.is_empty() {
            return Err(AppError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Bot 接口未启用（后端未配置 BOT_TOKEN）",
            ));
        }
        let provided = parts
            .headers
            .get("x-bot-token")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .or_else(|| {
                parts
                    .headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "))
                    .map(str::trim)
            });
        match provided {
            Some(token) if constant_time_eq(token.as_bytes(), expected.as_bytes()) => Ok(BotAuth),
            _ => Err(AppError::unauthorized("无效的 Bot Token")),
        }
    }
}

// ============ 工具函数 ============

fn round_label(round: i32) -> &'static str {
    match round {
        1 => "QUA",
        2 => "RO16",
        3 => "QF",
        4 => "SF",
        5 => "F",
        6 => "GF",
        _ => "Stage",
    }
}

fn category_label(category: &str) -> &'static str {
    match category {
        "qualification" => "QUA",
        "ro32" => "RO32",
        "ro16" => "RO16",
        "quarterfinals" => "QF",
        "semifinals" => "SF",
        "finals" => "F",
        "grandfinals" => "GF",
        _ => "Stage",
    }
}

fn category_rank(category: &str) -> usize {
    match category {
        "qualification" => 0,
        "ro32" => 1,
        "ro16" => 2,
        "quarterfinals" => 3,
        "semifinals" => 4,
        "finals" => 5,
        "grandfinals" => 6,
        _ => 99,
    }
}

fn mod_rank(mod_name: &str) -> usize {
    const ORDER: &[&str] = &["NM", "HD", "HR", "DT", "FM", "LZ", "TB"];
    ORDER.iter().position(|m| *m == mod_name).unwrap_or(99)
}

/// 图池类别输入：all/全部 表示不过滤；支持短码和长值。
fn normalize_category(input: &str) -> Result<Option<String>, AppError> {
    let value = input.trim().to_ascii_lowercase();
    if value.is_empty() || value == "all" || value == "全部" {
        return Ok(None);
    }
    let category = match value.as_str() {
        "qua" | "qualification" | "资格赛" => "qualification",
        "ro32" | "三十二强" => "ro32",
        "ro16" | "十六强" => "ro16",
        "qf" | "quarterfinals" | "八强" | "四分之一决赛" => "quarterfinals",
        "sf" | "semifinals" | "半决赛" => "semifinals",
        "f" | "finals" | "决赛" => "finals",
        "gf" | "grandfinals" | "总决赛" => "grandfinals",
        _ => {
            return Err(AppError::bad_request(
                "无效的图池阶段，可选：all/QUA/RO16/QF/SF/F/GF",
            ));
        }
    };
    Ok(Some(category.to_string()))
}

fn seasons_list(raw: Option<&String>) -> Value {
    let mut list: Vec<Value> = raw
        .and_then(|r| serde_json::from_str::<Value>(r).ok())
        .and_then(|v| {
            v.as_object().map(|obj| {
                obj.iter()
                    .map(|(id, v)| {
                        json!({
                            "id": id,
                            "name": v.get("name").and_then(|n| n.as_str()).unwrap_or(id),
                            "status": v.get("status").and_then(|s| s.as_str()).unwrap_or(""),
                        })
                    })
                    .collect::<Vec<_>>()
            })
        })
        .unwrap_or_default();
    list.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or("")
            .cmp(b["id"].as_str().unwrap_or(""))
    });
    Value::Array(list)
}

/// 去掉 Markdown 的 YAML frontmatter，避免把元信息喂给模型
fn strip_front_matter(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().peekable();
    let has_front_matter = lines
        .peek()
        .map(|line| line.trim_end() == "---")
        .unwrap_or(false);
    if !has_front_matter {
        return text.to_string();
    }
    lines.next();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
    }
    if closed {
        lines
            .collect::<Vec<_>>()
            .join("\n")
            .trim_start()
            .to_string()
    } else {
        text.to_string()
    }
}

fn room_summary(room: &MatchRoom, claimed: bool, time_ok: bool) -> Value {
    json!({
        "id": room.id,
        "roomName": room.room_name,
        "roundNumber": room.round_number,
        "roundLabel": round_label(room.round_number),
        "matchNumber": room.match_number,
        "matchDate": room.match_date.format("%Y-%m-%d").to_string(),
        "matchTime": room.match_time.format("%Y-%m-%d %H:%M").to_string(),
        "status": room.status.as_str(),
        "claimed": claimed,
        "available": room.status == RoomStatus::Open && !claimed && time_ok,
        "description": room.description,
    })
}

/// 房间是否还没到「距开赛 2 小时」的时间点
fn time_allows_booking(room: &MatchRoom) -> bool {
    room.match_time > Utc::now().naive_utc() + chrono::Duration::hours(2)
}

fn matchup_summary(matchup: &PlayerMatchup, osu_id: &str, rooms: &HashMap<i32, Value>) -> Value {
    let is_player1 = matchup.player1_osu_id == osu_id;
    let is_player2 = matchup.player2_osu_id == osu_id;
    let is_participant = is_player1 || is_player2;
    let (opponent_id, opponent_name) = if is_player1 {
        (
            matchup.player2_osu_id.as_str(),
            matchup.player2_username.as_str(),
        )
    } else if is_player2 {
        (
            matchup.player1_osu_id.as_str(),
            matchup.player1_username.as_str(),
        )
    } else {
        ("", "")
    };
    let my_side = if is_player1 {
        json!("red")
    } else if is_player2 {
        json!("blue")
    } else {
        Value::Null
    };
    let opponent = if is_participant {
        json!({ "osuId": opponent_id, "username": opponent_name })
    } else {
        Value::Null
    };

    json!({
        "id": matchup.id,
        "status": matchup.status.as_str(),
        "player1": { "osuId": matchup.player1_osu_id, "username": matchup.player1_username },
        "player2": { "osuId": matchup.player2_osu_id, "username": matchup.player2_username },
        "opponent": opponent,
        "mySide": my_side,
        "isParticipant": is_participant,
        "room": matchup.room_id.and_then(|id| rooms.get(&id)),
        "createdAt": crate::util::ts(matchup.created_at),
    })
}

/// 平台身份参数（platform + platformUserId）
#[derive(Deserialize)]
struct PlatformQuery {
    platform: String,
    #[serde(rename = "platformUserId", alias = "platform_user_id")]
    platform_user_id: String,
}

/// 绑定码有效期 10 分钟，32 位随机十六进制
fn generate_bind_code() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_bind_code(code: &str) -> String {
    let digest = Sha256::digest(code.trim().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn validate_platform_identity(platform: &str, platform_user_id: &str) -> Result<(), AppError> {
    let platform = platform.trim();
    let user_id = platform_user_id.trim();
    if platform.is_empty() || platform.len() > 64 {
        return Err(AppError::bad_request("无效的 platform"));
    }
    if !platform
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    {
        return Err(AppError::bad_request("platform 只能包含字母、数字和 _-.:"));
    }
    if user_id.is_empty() || user_id.len() > 128 {
        return Err(AppError::bad_request("无效的 platformUserId"));
    }
    if user_id.chars().any(char::is_control) {
        return Err(AppError::bad_request("platformUserId 包含非法字符"));
    }
    Ok(())
}

/// 查询平台身份绑定及对应选手。未绑定时返回 None（不视为错误）。
async fn lookup_binding(
    state: &AppState,
    platform: &str,
    platform_user_id: &str,
) -> Result<Option<(BotPlatformBinding, User)>, AppError> {
    validate_platform_identity(platform, platform_user_id)?;
    let platform = platform.trim().to_string();
    let platform_user_id = platform_user_id.trim().to_string();
    run_db(&state.pool, move |conn| {
        let binding = bot_platform_bindings::table
            .filter(bot_platform_bindings::platform.eq(&platform))
            .filter(bot_platform_bindings::platform_user_id.eq(&platform_user_id))
            .first::<BotPlatformBinding>(conn)
            .optional()
            .map_err(AppError::from)?;
        let Some(binding) = binding else {
            return Ok::<_, AppError>(None);
        };
        let user = users::table
            .filter(users::osu_id.eq(&binding.osu_id))
            .first::<User>(conn)
            .optional()
            .map_err(AppError::from)?;
        Ok(user.map(|user| (binding, user)))
    })
    .await
}

/// 所有需要身份的操作都通过绑定关系解析选手，绝不接受客户端直接传 osuId。
async fn resolve_bound_user(
    state: &AppState,
    platform: &str,
    platform_user_id: &str,
) -> Result<User, AppError> {
    lookup_binding(state, platform, platform_user_id)
        .await?
        .map(|(_, user)| user)
        .ok_or_else(|| {
            AppError::forbidden(
                "该账号尚未绑定 astarcup。请私聊机器人发送 /bind 获取一次性绑定链接",
            )
        })
}

fn ensure_can_book(user: &User) -> Result<(), AppError> {
    if matches!(
        user.registration_status,
        RegistrationStatus::Registered | RegistrationStatus::Approved
    ) {
        Ok(())
    } else {
        Err(AppError::forbidden("该账号尚未完成报名或审核未通过"))
    }
}

fn require_admin(user: &User) -> Result<(), AppError> {
    if user.user_group == UserGroup::Admin {
        Ok(())
    } else {
        Err(AppError::forbidden("需要管理员权限"))
    }
}

async fn available_matchups(
    state: &AppState,
    osu_id: &str,
) -> Result<Vec<PlayerMatchup>, AppError> {
    let osu_id = osu_id.to_string();
    run_db(&state.pool, move |conn| {
        player_matchups::table
            .filter(
                player_matchups::player1_osu_id
                    .eq(&osu_id)
                    .or(player_matchups::player2_osu_id.eq(&osu_id)),
            )
            .filter(player_matchups::status.eq(MatchupStatus::Available))
            .order(player_matchups::created_at.asc())
            .load::<PlayerMatchup>(conn)
            .map_err(AppError::from)
    })
    .await
}

/// bot 的 rules/settings/mappool 共用的赛事设置上下文：
/// 一次读取全部设置与当前赛季，再装配各接口共用的 JSON 片段。
struct TournamentContext {
    settings: HashMap<String, String>,
    current_season: String,
    site: String,
}

impl TournamentContext {
    async fn load(state: &AppState) -> ApiResult<Self> {
        Ok(Self {
            settings: load_settings_map(state).await?,
            current_season: current_season(state).await?,
            site: state.config.frontend_url.trim_end_matches('/').to_string(),
        })
    }

    /// 当前赛季（默认 s1）
    fn season(&self) -> &str {
        &self.current_season
    }

    /// 当前阶段（默认 registration）
    fn stage(&self) -> String {
        self.settings
            .get("current_season_stage")
            .map(|s| setting_str(s))
            .unwrap_or_else(|| "registration".to_string())
    }

    fn season_name(&self, season: &str) -> Option<String> {
        self.settings
            .get("seasons")
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| {
                v.get(season)
                    .and_then(|s| s.get("name"))
                    .and_then(|n| n.as_str())
                    .map(str::to_string)
            })
    }

    fn tournament_name(&self) -> String {
        self.settings
            .get("tournament_name")
            .map(|s| setting_str(s))
            .unwrap_or_default()
    }

    fn rules_markdown(&self) -> Option<String> {
        self.settings
            .get("rules")
            .map(|r| strip_front_matter(&setting_str(r)))
            .filter(|s| !s.trim().is_empty())
    }

    /// 原始 seasons 对象（解析失败为 null）
    fn seasons(&self) -> Value {
        self.settings
            .get("seasons")
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or(Value::Null)
    }

    fn seasons_list(&self) -> Value {
        seasons_list(self.settings.get("seasons"))
    }

    /// 报名开关与 PP 区间（默认 0 / 7000）
    fn registration(&self) -> Value {
        json!({
            "enabled": self.settings
                .get("registration_enabled")
                .map(|raw| setting_bool(Some(raw)))
                .unwrap_or(true),
            "ppRange": {
                "min": setting_number(self.settings.get("min_pp_for_registration")).unwrap_or(0.0),
                "max": setting_number(self.settings.get("max_pp_for_registration")).unwrap_or(7000.0),
            },
        })
    }

    fn mappool_visible(&self) -> bool {
        self.settings
            .get("mappool_visible")
            .map(|raw| setting_bool(Some(raw)))
            .unwrap_or(false)
    }

    fn booking_policy(&self) -> Value {
        json!({
            "timezone": "UTC+8",
            "minHoursBeforeStart": 2,
            "note": "距开赛不足 2 小时、房间已被安排、或对战已被预约时无法预约",
        })
    }

    /// `include_home`：settings 接口带 home，rules 接口不带。
    fn site_links(&self, include_home: bool) -> Value {
        let mut links = json!({
            "guide": format!("{}/guide", self.site),
            "schedule": format!("{}/schedule", self.site),
            "mappool": format!("{}/mappool", self.site),
            "register": format!("{}/register", self.site),
        });
        if include_home {
            links["home"] = json!(self.site.as_str());
        }
        links
    }

    fn site(&self) -> &str {
        &self.site
    }
}

// ============ GET /api/bot/rules ============

#[derive(Deserialize)]
struct RulesQuery {
    season: Option<String>,
}

async fn bot_rules(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<RulesQuery>,
) -> ApiResult<Json<Value>> {
    let ctx = TournamentContext::load(&state).await?;

    let season = q
        .season
        .as_deref()
        .map(setting_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ctx.season().to_string());

    let season_name = ctx.season_name(&season);

    // 规则文本优先级：tournament_settings.rules（全局覆盖） → season_rules 表 → BOT_RULES_DIR/{season}.md 文件兜底
    let mut rules_markdown = ctx.rules_markdown();
    let mut rules_source = if rules_markdown.is_some() {
        "settings"
    } else {
        "none"
    };
    if rules_markdown.is_none() && valid_season_id(&season) {
        let s = season.clone();
        let from_db = match run_db(&state.pool, move |conn| {
            season_rules::table
                .filter(season_rules::season.eq(s))
                .select(season_rules::content)
                .first::<String>(conn)
                .optional()
                .map_err(AppError::from)
        })
        .await
        {
            Ok(v) => v,
            Err(e) => {
                // 表未迁移等情况不应让整个接口失败，降级到文件兜底
                tracing::warn!("读取 season_rules 失败，回退到 rules 目录: {e}");
                None
            }
        };
        if let Some(text) = from_db {
            let cleaned = strip_front_matter(&text);
            if !cleaned.trim().is_empty() {
                rules_markdown = Some(cleaned);
                rules_source = "database";
            }
        }
    }
    if rules_markdown.is_none() && valid_season_id(&season) {
        let path = std::path::Path::new(&state.config.bot_rules_dir).join(format!("{season}.md"));
        if let Ok(text) = tokio::fs::read_to_string(&path).await {
            let cleaned = strip_front_matter(&text);
            if !cleaned.trim().is_empty() {
                rules_markdown = Some(cleaned);
                rules_source = "file";
            }
        }
    }

    Ok(ok(json!({
        "tournamentName": ctx.tournament_name(),
        "season": season,
        "seasonName": season_name,
        "stage": ctx.stage(),
        "seasons": ctx.seasons(),
        "registration": ctx.registration(),
        "mappoolVisible": ctx.mappool_visible(),
        "rulesMarkdown": rules_markdown,
        "rulesSource": rules_source,
        "bookingPolicy": ctx.booking_policy(),
        "site": ctx.site_links(false),
    })))
}

// ============ GET /api/bot/settings ============

async fn bot_settings(State(state): State<AppState>, _bot: BotAuth) -> ApiResult<Json<Value>> {
    let ctx = TournamentContext::load(&state).await?;
    let stage = ctx.stage();

    Ok(ok(json!({
        "tournamentName": ctx.tournament_name(),
        "currentSeason": ctx.season(),
        "currentSeasonName": ctx.season_name(ctx.season()),
        "currentStage": stage,
        "currentStageLabel": stage_label(&stage),
        "seasons": ctx.seasons_list(),
        "registration": ctx.registration(),
        "mappoolVisible": ctx.mappool_visible(),
        "bookingPolicy": ctx.booking_policy(),
        "site": ctx.site_links(true),
    })))
}

// ============ GET /api/bot/mappool ============

#[derive(Deserialize)]
struct MappoolQuery {
    season: Option<String>,
    category: Option<String>,
}

async fn bot_mappool(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<MappoolQuery>,
) -> ApiResult<Json<Value>> {
    let ctx = TournamentContext::load(&state).await?;
    let stage = ctx.stage();
    let visible = ctx.mappool_visible();
    // 无 season 参数时回退到当前赛季（与 rules 接口一致）
    let season_param = q.season.as_deref().map(setting_str);
    let season =
        parse_season_param(season_param.as_deref())?.unwrap_or_else(|| ctx.season().to_string());
    let season_name = ctx.season_name(&season);
    let tournament_name = ctx.tournament_name();

    if !visible {
        return Ok(ok(json!({
            "visible": false,
            "tournamentName": tournament_name,
            "season": season,
            "seasonName": season_name,
            "message": "图池尚未公开",
        })));
    }

    let category = match q.category.as_deref() {
        Some(input) if !input.trim().is_empty() => normalize_category(input)?,
        _ => stage_to_category(&stage).map(str::to_string),
    };
    let category_label_value = category.as_deref().map(category_label);
    let season_for_db = season.clone();
    let category_for_db = category.clone();

    let rows = run_db(&state.pool, move |conn| {
        let mut query = map_selections::table
            .filter(map_selections::season.eq(&season_for_db))
            .filter(map_selections::approved.eq(true))
            .into_boxed();
        if let Some(c) = category_for_db {
            query = query.filter(map_selections::category.eq(c));
        }
        query
            .order((
                map_selections::category.asc(),
                map_selections::mod_position.asc(),
                map_selections::selected_at.asc(),
            ))
            .load::<MapSelection>(conn)
            .map_err(AppError::from)
    })
    .await?;

    let mut grouped: BTreeMap<String, BTreeMap<String, Vec<Value>>> = BTreeMap::new();
    let mut count = 0usize;
    for m in &rows {
        let category_value = m.category.clone().unwrap_or_else(|| "unknown".to_string());
        let mod_name = MapSelection::base_mod(m.mod_group.as_deref().unwrap_or("NM"));
        let map = json!({
            "category": category_value,
            "categoryLabel": category_label(&category_value),
            "mod": mod_name,
            "position": m.mod_position.unwrap_or(0),
            "title": m.title,
            "artist": m.artist,
            "version": m.version,
            "creator": m.creator,
            "starRating": m.star_rating,
            "bpm": m.bpm,
            "lengthSeconds": m.total_length,
            "beatmapId": m.beatmap_id,
            "beatmapsetId": m.beatmapset_id,
            "url": m.url,
            "padding": m.padding,
            "comment": m.comment.clone().unwrap_or_default(),
        });
        count += 1;
        grouped
            .entry(category_value)
            .or_default()
            .entry(mod_name)
            .or_default()
            .push(map);
    }

    let groups: Vec<Value> = {
        let mut categories: Vec<(&String, &BTreeMap<String, Vec<Value>>)> =
            grouped.iter().collect();
        categories.sort_by_key(|(c, _)| category_rank(c));
        categories
            .into_iter()
            .map(|(category, mods)| {
                let mut mod_groups: Vec<(&String, &Vec<Value>)> = mods.iter().collect();
                mod_groups.sort_by_key(|(m, _)| mod_rank(m));
                json!({
                    "category": category,
                    "label": category_label(category),
                    "mods": mod_groups
                        .into_iter()
                        .map(|(mod_name, maps)| json!({
                            "mod": mod_name,
                            "maps": maps,
                        }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect()
    };

    let mappool_url = format!(
        "{}/mappool?season={}",
        ctx.site(),
        crate::auth::url_encode(&season)
    );

    Ok(ok(json!({
        "visible": true,
        "tournamentName": tournament_name,
        "season": season,
        "seasonName": season_name,
        "stage": stage,
        "category": category,
        "categoryLabel": category_label_value,
        "count": count,
        "groups": groups,
        "site": { "mappool": mappool_url },
    })))
}

// ============ GET /api/bot/rooms ============

#[derive(Deserialize)]
struct RoomsQuery {
    #[serde(default)]
    all: bool,
    #[serde(default)]
    round: Option<i32>,
}

async fn bot_rooms(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<RoomsQuery>,
) -> ApiResult<Json<Value>> {
    let include_all = q.all;
    let round = q.round;
    let rooms = run_db(&state.pool, move |conn| {
        let mut query = match_rooms::table.into_boxed();
        if !include_all {
            query = query.filter(match_rooms::status.eq(RoomStatus::Open));
        }
        if let Some(round) = round {
            query = query.filter(match_rooms::round_number.eq(round));
        }
        query
            .order(match_rooms::match_time.asc())
            .load::<MatchRoom>(conn)
            .map_err(AppError::from)
    })
    .await?;
    let claimed = claimed_room_ids(&state).await?;

    let list: Vec<Value> = rooms
        .iter()
        .map(|r| room_summary(r, claimed.contains(&r.id), time_allows_booking(r)))
        .collect();
    let available_count = list
        .iter()
        .filter(|r| r["available"].as_bool().unwrap_or(false))
        .count();

    Ok(ok(json!({
        "timezone": "UTC+8",
        "total": list.len(),
        "availableCount": available_count,
        "rooms": list,
    })))
}

// ============ GET /api/bot/whoami ============

async fn bot_whoami(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<PlatformQuery>,
) -> ApiResult<Json<Value>> {
    match lookup_binding(&state, &q.platform, &q.platform_user_id).await? {
        None => Ok(ok(json!({ "bound": false }))),
        Some((binding, user)) => Ok(ok(json!({
            "bound": true,
            "binding": binding.to_json(),
            "player": {
                "osuId": user.osu_id,
                "username": user.username,
                "registrationStatus": user.registration_status.as_str(),
                "canBook": matches!(
                    user.registration_status,
                    RegistrationStatus::Registered | RegistrationStatus::Approved
                ),
            },
        }))),
    }
}

// ============ GET /api/bot/players ============

async fn bot_player(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<PlatformQuery>,
) -> ApiResult<Json<Value>> {
    let user = resolve_bound_user(&state, &q.platform, &q.platform_user_id).await?;
    let osu_id = user.osu_id.clone();
    let lookup = osu_id.clone();
    let (matchups, schedules, rooms) = run_db(&state.pool, move |conn| {
        let matchups = player_matchups::table
            .filter(
                player_matchups::player1_osu_id
                    .eq(&lookup)
                    .or(player_matchups::player2_osu_id.eq(&lookup)),
            )
            .order(player_matchups::created_at.asc())
            .load::<PlayerMatchup>(conn)
            .map_err(AppError::from)?;
        let schedules = match_schedules::table
            .filter(
                match_schedules::player1_osu_id
                    .eq(&lookup)
                    .or(match_schedules::player2_osu_id.eq(&lookup)),
            )
            .order(match_schedules::created_at.asc())
            .load::<MatchSchedule>(conn)
            .map_err(AppError::from)?;
        let rooms = match_rooms::table
            .load::<MatchRoom>(conn)
            .map_err(AppError::from)?;
        Ok::<_, AppError>((matchups, schedules, rooms))
    })
    .await?;

    let room_time_by_id: HashMap<i32, chrono::NaiveDateTime> =
        rooms.iter().map(|r| (r.id, r.match_time)).collect();
    let room_by_id: HashMap<i32, Value> = crate::rooms::load_rooms_json_map(&state).await?;
    let available: Vec<Value> = matchups
        .iter()
        .filter(|m| m.status == MatchupStatus::Available)
        .map(|m| matchup_summary(m, &osu_id, &room_by_id))
        .collect();
    let all_matchups: Vec<Value> = matchups
        .iter()
        .map(|m| matchup_summary(m, &osu_id, &room_by_id))
        .collect();

    let next_schedule = schedules
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                ScheduleStatus::Pending | ScheduleStatus::Confirmed
            )
        })
        .filter_map(|s| room_time_by_id.get(&s.room_id).map(|time| (*time, s)))
        .min_by_key(|(time, _)| *time)
        .map(|(_, s)| s.to_json(room_by_id.get(&s.room_id)));

    let lookup = osu_id.clone();
    let pending_invitations = run_db(&state.pool, move |conn| {
        messages::table
            .filter(messages::receiver_osu_id.eq(&lookup))
            .filter(messages::message_type.eq(MessageType::MatchInvitation))
            .filter(messages::status.eq(MessageStatus::Unread))
            .order(messages::created_at.desc())
            .load::<Message>(conn)
            .map_err(AppError::from)
    })
    .await?;

    Ok(ok(json!({
        "osuId": user.osu_id,
        "username": user.username,
        "userGroup": user.user_group.as_str(),
        "registrationStatus": user.registration_status.as_str(),
        "season": user.season,
        "canBook": matches!(
            user.registration_status,
            RegistrationStatus::Registered | RegistrationStatus::Approved
        ),
        "availableMatchups": available,
        "matchups": all_matchups,
        "nextSchedule": next_schedule,
        "pendingInvitations": pending_invitations.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
    })))
}

// ============ GET /api/bot/messages ============

async fn bot_messages(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<PlatformQuery>,
) -> ApiResult<Json<Value>> {
    let user = resolve_bound_user(&state, &q.platform, &q.platform_user_id).await?;
    let osu_id = user.osu_id.clone();
    let list = run_db(&state.pool, move |conn| {
        messages::table
            .filter(messages::receiver_osu_id.eq(&osu_id))
            .order(messages::created_at.desc())
            .limit(20)
            .load::<Message>(conn)
            .map_err(AppError::from)
    })
    .await?;
    Ok(ok(json!({
        "count": list.len(),
        "messages": list.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
    })))
}

// ============ GET /api/bot/schedules（管理员） ============

#[derive(Deserialize)]
struct BotSchedulesQuery {
    #[serde(flatten)]
    identity: PlatformQuery,
    status: Option<String>,
    season: Option<String>,
    limit: Option<i64>,
}

async fn bot_schedules(
    State(state): State<AppState>,
    _bot: BotAuth,
    Query(q): Query<BotSchedulesQuery>,
) -> ApiResult<Json<Value>> {
    let user =
        resolve_bound_user(&state, &q.identity.platform, &q.identity.platform_user_id).await?;
    require_admin(&user)?;

    let statuses = match q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let mut parsed = Vec::new();
            for part in raw.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let status = ScheduleStatus::parse(part)
                    .ok_or_else(|| AppError::bad_request(format!("无效的状态：{part}")))?;
                parsed.push(status);
            }
            if parsed.is_empty() {
                None
            } else {
                Some(parsed)
            }
        }
        None => None,
    };
    let limit = q.limit.unwrap_or(30).clamp(1, 100);
    let season = parse_season_param(q.season.as_deref())?;

    let schedules = run_db(&state.pool, move |conn| {
        let mut query = match_schedules::table.into_boxed();
        if let Some(statuses) = statuses {
            query = query.filter(match_schedules::status.eq_any(statuses));
        }
        if let Some(season) = season {
            query = query.filter(match_schedules::season.eq(season));
        }
        query
            .order(match_schedules::created_at.desc())
            .limit(limit)
            .load::<MatchSchedule>(conn)
            .map_err(AppError::from)
    })
    .await?;

    let room_by_id: HashMap<i32, Value> = crate::rooms::load_rooms_json_map(&state).await?;
    let list: Vec<Value> = schedules
        .iter()
        .map(|s| {
            let room = room_by_id.get(&s.room_id);
            let round_number = room.and_then(|r| r["roundNumber"].as_i64()).unwrap_or(0) as i32;
            // MatchRoom::to_json 的 matchTime 是 RFC3339，转回原来的 "%Y-%m-%d %H:%M" 展示格式
            let match_time = room
                .and_then(|r| r["matchTime"].as_str())
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|dt| dt.naive_utc().format("%Y-%m-%d %H:%M").to_string());
            json!({
                "id": s.id,
                "season": s.season,
                "roomId": s.room_id,
                "roomName": room.map(|r| r["roomName"].as_str().unwrap_or("")).unwrap_or(""),
                "roundNumber": round_number,
                "roundLabel": round_label(round_number),
                "matchTime": match_time,
                "player1": { "osuId": s.player1_osu_id, "username": s.player1_username },
                "player2": { "osuId": s.player2_osu_id, "username": s.player2_username },
                "redScore": s.red_score,
                "blueScore": s.blue_score,
                "status": s.status.as_str(),
            })
        })
        .collect();

    Ok(ok(json!({
        "count": list.len(),
        "timezone": "UTC+8",
        "schedules": list,
    })))
}

// ============ POST /api/bot/scores（管理员） ============

#[derive(Deserialize)]
struct RecordScoreBody {
    platform: String,
    #[serde(rename = "platformUserId", alias = "platform_user_id")]
    platform_user_id: String,
    #[serde(rename = "scheduleId", alias = "schedule_id")]
    schedule_id: i64,
    #[serde(rename = "redScore", alias = "red_score")]
    red_score: i64,
    #[serde(rename = "blueScore", alias = "blue_score")]
    blue_score: i64,
    #[serde(default)]
    season: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

async fn bot_record_score(
    State(state): State<AppState>,
    _bot: BotAuth,
    Json(body): Json<RecordScoreBody>,
) -> ApiResult<Json<Value>> {
    let user = resolve_bound_user(&state, &body.platform, &body.platform_user_id).await?;
    require_admin(&user)?;

    let schedule_id = crate::util::parse_id(body.schedule_id, "赛程ID")?;
    if !(0..=99).contains(&body.red_score) || !(0..=99).contains(&body.blue_score) {
        return Err(AppError::bad_request("比分必须在 0-99 之间"));
    }
    let red_score = crate::util::parse_id(body.red_score, "红方比分")?;
    let blue_score = crate::util::parse_id(body.blue_score, "蓝方比分")?;
    let status = match body
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            ScheduleStatus::parse(raw).ok_or_else(|| AppError::bad_request("无效的赛程状态"))?
        }
        None => ScheduleStatus::Completed,
    };
    let season = parse_season_param(body.season.as_deref())?;

    let now = Utc::now().naive_utc();
    let (schedule, room) = run_db(&state.pool, move |conn| {
        let affected = diesel::update(match_schedules::table.find(schedule_id))
            .set((
                season.map(|v| match_schedules::season.eq(v)),
                match_schedules::red_score.eq(red_score),
                match_schedules::blue_score.eq(blue_score),
                match_schedules::status.eq(status),
                match_schedules::updated_at.eq(now),
            ))
            .execute(conn)
            .map_err(AppError::from)?;
        if affected == 0 {
            return Err(AppError::not_found("赛程不存在"));
        }
        let schedule = match_schedules::table
            .find(schedule_id)
            .first::<MatchSchedule>(conn)
            .map_err(AppError::from)?;
        let room = match_rooms::table
            .find(schedule.room_id)
            .first::<MatchRoom>(conn)
            .optional()
            .map_err(AppError::from)?;
        Ok::<_, AppError>((schedule, room))
    })
    .await?;

    tracing::info!(
        "bot score recorded: admin_osu_id={} schedule_id={} score={}:{} status={}",
        user.osu_id,
        schedule.id,
        schedule.red_score,
        schedule.blue_score,
        schedule.status.as_str()
    );
    Ok(ok_msg(
        "比分已记录",
        json!({
            "scheduleId": schedule.id,
            "season": schedule.season,
            "redScore": schedule.red_score,
            "blueScore": schedule.blue_score,
            "status": schedule.status.as_str(),
            "player1": { "osuId": schedule.player1_osu_id, "username": schedule.player1_username },
            "player2": { "osuId": schedule.player2_osu_id, "username": schedule.player2_username },
            "room": room.map(|r| r.to_json()),
        }),
    ))
}

// ============ POST /api/bot/book ============

#[derive(Deserialize)]
struct BookBody {
    platform: String,
    #[serde(rename = "platformUserId", alias = "platform_user_id")]
    platform_user_id: String,
    #[serde(rename = "roomId", alias = "room_id")]
    room_id: i64,
    #[serde(rename = "matchupId", alias = "matchup_id", default)]
    matchup_id: Option<i64>,
}

async fn bot_book(
    State(state): State<AppState>,
    _bot: BotAuth,
    Json(body): Json<BookBody>,
) -> ApiResult<Json<Value>> {
    let user = resolve_bound_user(&state, &body.platform, &body.platform_user_id).await?;
    ensure_can_book(&user)?;
    let room_id = crate::util::parse_id(body.room_id, "房间ID")?;

    // 指定了对战：校验归属与状态；未指定：自动选择唯一一场可预约对战
    let matchup = if let Some(id) = body.matchup_id {
        let id = crate::util::parse_id(id, "对战ID")?;
        let osu_id = user.osu_id.clone();
        let matchup = run_db(&state.pool, move |conn| {
            player_matchups::table
                .find(id)
                .first::<PlayerMatchup>(conn)
                .optional()
                .map_err(AppError::from)
        })
        .await?
        .ok_or_else(|| AppError::not_found("对战不存在"))?;
        if matchup.player1_osu_id != osu_id && matchup.player2_osu_id != osu_id {
            return Err(AppError::forbidden("您不是该对战的参赛选手"));
        }
        if matchup.status != MatchupStatus::Available {
            return Err(AppError::bad_request("该对战已被预约或已完成"));
        }
        matchup
    } else {
        let list = available_matchups(&state, &user.osu_id).await?;
        if list.is_empty() {
            return Err(AppError::bad_request("当前没有可预约的对战"));
        }
        let room_by_id: HashMap<i32, Value> = crate::rooms::load_rooms_json_map(&state).await?;
        return Ok(ok_msg(
            "请先确认对战安排（红方=player1，蓝方=player2），然后带上 matchupId 再预约",
            json!({
                "needsMatchupChoice": true,
                "matchups": list
                    .iter()
                    .map(|m| matchup_summary(m, &user.osu_id, &room_by_id))
                    .collect::<Vec<_>>(),
            }),
        ));
    };

    let room = load_bookable_room(&state, room_id).await?;
    let (message_id, opponent_id, opponent_name) =
        notify_booking(&state, &matchup, &room, &user.osu_id, &user.username).await?;

    Ok(ok_msg(
        "预约成功，已发送确认请求给对手",
        json!({
            "matchupId": matchup.id,
            "messageId": message_id,
            "opponent": { "osuId": opponent_id, "username": opponent_name },
            "player1": { "osuId": matchup.player1_osu_id, "username": matchup.player1_username },
            "player2": { "osuId": matchup.player2_osu_id, "username": matchup.player2_username },
            "mySide": if matchup.player1_osu_id == user.osu_id { "red" } else { "blue" },
            "room": room_summary(&room, true, time_allows_booking(&room)),
            "timezone": "UTC+8",
        }),
    ))
}

// ============ POST /api/bot/book/respond ============

#[derive(Deserialize)]
struct RespondBody {
    platform: String,
    #[serde(rename = "platformUserId", alias = "platform_user_id")]
    platform_user_id: String,
    #[serde(rename = "messageId", alias = "message_id")]
    message_id: i64,
    action: String,
}

async fn bot_respond(
    State(state): State<AppState>,
    _bot: BotAuth,
    Json(body): Json<RespondBody>,
) -> ApiResult<Json<Value>> {
    if !matches!(body.action.as_str(), "accept" | "decline") {
        return Err(AppError::bad_request("action 只能是 accept 或 decline"));
    }
    let user = resolve_bound_user(&state, &body.platform, &body.platform_user_id).await?;
    let message_id = crate::util::parse_id(body.message_id, "消息ID")?;
    let message = load_message(&state, message_id).await?;
    apply_message_action(&state, &message, &user.osu_id, &body.action).await?;

    let mut data = json!({
        "messageId": message.id,
        "action": body.action,
        "matchupId": message.related_matchup_id,
    });
    if let Some(matchup_id) = message.related_matchup_id {
        let matchup = run_db(&state.pool, move |conn| {
            player_matchups::table
                .find(matchup_id)
                .first::<PlayerMatchup>(conn)
                .optional()
                .map_err(AppError::from)
        })
        .await?;
        if let Some(m) = matchup {
            data["matchupStatus"] = json!(m.status.as_str());
            data["roomId"] = json!(m.room_id);
        }
    }
    Ok(ok_msg(
        if body.action == "accept" {
            "已接受预约"
        } else {
            "已拒绝预约"
        },
        data,
    ))
}

// ============ 网站侧：生成绑定码 / 查看与解除绑定 ============

async fn create_bot_bind_code(
    State(state): State<AppState>,
    user: crate::auth::SessionUser,
) -> ApiResult<Json<Value>> {
    let code = generate_bind_code();
    let code_hash = hash_bind_code(&code);
    let osu_id = user.osu_id.clone();
    let now = Utc::now().naive_utc();
    let expires_at = now + chrono::Duration::minutes(BIND_CODE_TTL_MINUTES);

    run_db(&state.pool, move |conn| {
        conn.transaction::<_, AppError, _>(|conn| {
            // 同一账号只保留最新一个绑定码（旧码无论是否用过都作废）
            diesel::delete(bot_bind_codes::table.filter(bot_bind_codes::osu_id.eq(&osu_id)))
                .execute(conn)?;
            diesel::insert_into(bot_bind_codes::table)
                .values((
                    bot_bind_codes::code_hash.eq(&code_hash),
                    bot_bind_codes::osu_id.eq(&osu_id),
                    bot_bind_codes::expires_at.eq(expires_at),
                    bot_bind_codes::created_at.eq(now),
                ))
                .execute(conn)?;
            Ok(())
        })
    })
    .await?;

    tracing::info!("bot bind code issued for osu_id={}", user.osu_id);
    Ok(ok(json!({
        "code": code,
        "expiresAt": crate::util::ts(expires_at),
        "ttlMinutes": BIND_CODE_TTL_MINUTES,
        "command": format!("/bind {code}"),
    })))
}

async fn list_bot_bindings(
    State(state): State<AppState>,
    user: crate::auth::SessionUser,
) -> ApiResult<Json<Value>> {
    let osu_id = user.osu_id;
    let list = run_db(&state.pool, move |conn| {
        bot_platform_bindings::table
            .filter(bot_platform_bindings::osu_id.eq(&osu_id))
            .order(bot_platform_bindings::created_at.desc())
            .load::<BotPlatformBinding>(conn)
            .map_err(AppError::from)
    })
    .await?;
    Ok(ok(json!(
        list.iter().map(|b| b.to_json()).collect::<Vec<_>>()
    )))
}

async fn delete_bot_binding(
    State(state): State<AppState>,
    user: crate::auth::SessionUser,
    Path(id): Path<i32>,
) -> ApiResult<Json<Value>> {
    let osu_id = user.osu_id.clone();
    let actor = user.osu_id;
    let affected = run_db(&state.pool, move |conn| {
        diesel::delete(
            bot_platform_bindings::table
                .filter(bot_platform_bindings::id.eq(id))
                .filter(bot_platform_bindings::osu_id.eq(&osu_id)),
        )
        .execute(conn)
        .map_err(AppError::from)
    })
    .await?;
    if affected == 0 {
        return Err(AppError::not_found("绑定不存在"));
    }
    tracing::info!("bot binding {} removed by osu_id={}", id, actor);
    Ok(ok_msg("已解绑", Value::Null))
}

// ============ POST /api/bot/bind ============

/// 写入/更新平台身份绑定；两边唯一约束的冲突会转成 409。
fn upsert_binding(
    conn: &mut PgConnection,
    platform: &str,
    platform_user_id: &str,
    display_name: Option<String>,
    osu_id: &str,
    now: chrono::NaiveDateTime,
) -> Result<(), AppError> {
    let existing = bot_platform_bindings::table
        .filter(bot_platform_bindings::platform.eq(platform))
        .filter(bot_platform_bindings::platform_user_id.eq(platform_user_id))
        .first::<BotPlatformBinding>(conn)
        .optional()?;
    if let Some(binding) = existing {
        if binding.osu_id != osu_id {
            return Err(AppError::conflict(
                "该平台账号已绑定其他选手，请先让原账号在网站解绑",
            ));
        }
        let new_display = display_name.or(binding.display_name);
        diesel::update(bot_platform_bindings::table.find(binding.id))
            .set((
                bot_platform_bindings::display_name.eq(new_display),
                bot_platform_bindings::updated_at.eq(now),
            ))
            .execute(conn)?;
        return Ok(());
    }

    let same_player = bot_platform_bindings::table
        .filter(bot_platform_bindings::platform.eq(platform))
        .filter(bot_platform_bindings::osu_id.eq(osu_id))
        .first::<BotPlatformBinding>(conn)
        .optional()?;
    if same_player.is_some() {
        return Err(AppError::conflict(
            "该选手已绑定其他平台账号，请先在网站解绑",
        ));
    }

    diesel::insert_into(bot_platform_bindings::table)
        .values((
            bot_platform_bindings::platform.eq(platform),
            bot_platform_bindings::platform_user_id.eq(platform_user_id),
            bot_platform_bindings::osu_id.eq(osu_id),
            bot_platform_bindings::display_name.eq(display_name),
            bot_platform_bindings::created_at.eq(now),
            bot_platform_bindings::updated_at.eq(now),
        ))
        .execute(conn)?;
    Ok(())
}

// ============ 绑定码 / 绑定链接兑换的公共核心 ============

/// 兑换记录的最小公共视图（bot_bind_codes 与 bot_bind_links 都能提供）。
struct RedeemRecord {
    id: i32,
    used_at: Option<chrono::NaiveDateTime>,
    expires_at: chrono::NaiveDateTime,
    osu_id: String,
    platform: String,
    platform_user_id: String,
    display_name: Option<String>,
}

/// 两条兑换链路各自的错误文案与状态码，保持原有响应不变。
struct RedeemLabels<'a> {
    invalid: (StatusCode, &'a str),
    used: &'a str,
    expired: &'a str,
    user_missing: (StatusCode, &'a str),
    raced: &'a str,
}

struct RedeemedBinding {
    user: User,
    platform: String,
    platform_user_id: String,
}

/// 公共兑换流程：取记录 → used/expired 校验 → 查用户 → upsert_binding → 条件标记已用。
/// `load` / `mark_used` 由调用方提供，因为两张表的查询与更新不同。
fn redeem_binding<F, G>(
    conn: &mut PgConnection,
    now: chrono::NaiveDateTime,
    load: F,
    mark_used: G,
    labels: RedeemLabels<'_>,
) -> Result<RedeemedBinding, AppError>
where
    F: FnOnce(&mut PgConnection) -> Result<Option<RedeemRecord>, AppError>,
    G: FnOnce(&mut PgConnection, i32, chrono::NaiveDateTime) -> Result<usize, AppError>,
{
    let record = load(conn)?.ok_or_else(|| AppError::new(labels.invalid.0, labels.invalid.1))?;
    if record.used_at.is_some() {
        return Err(AppError::bad_request(labels.used));
    }
    if record.expires_at <= now {
        return Err(AppError::bad_request(labels.expired));
    }
    let user = users::table
        .filter(users::osu_id.eq(&record.osu_id))
        .first::<User>(conn)
        .optional()?
        .ok_or_else(|| AppError::new(labels.user_missing.0, labels.user_missing.1))?;

    upsert_binding(
        conn,
        &record.platform,
        &record.platform_user_id,
        record.display_name.clone(),
        &record.osu_id,
        now,
    )?;

    // 带 used_at IS NULL 条件，避免同一码/链接并发兑换
    let marked = mark_used(conn, record.id, now)?;
    if marked == 0 {
        return Err(AppError::bad_request(labels.raced));
    }

    Ok(RedeemedBinding {
        user,
        platform: record.platform,
        platform_user_id: record.platform_user_id,
    })
}

#[derive(Deserialize)]
struct BindBody {
    platform: String,
    #[serde(rename = "platformUserId", alias = "platform_user_id")]
    platform_user_id: String,
    #[serde(rename = "displayName", alias = "display_name", default)]
    display_name: Option<String>,
    code: String,
}

async fn bot_bind(
    State(state): State<AppState>,
    _bot: BotAuth,
    Json(body): Json<BindBody>,
) -> ApiResult<Json<Value>> {
    validate_platform_identity(&body.platform, &body.platform_user_id)?;
    let platform = body.platform.trim().to_string();
    let platform_user_id = body.platform_user_id.trim().to_string();
    let display_name = body
        .display_name
        .map(|s| s.trim().chars().take(128).collect::<String>())
        .filter(|s| !s.is_empty());
    let code_hash = hash_bind_code(&body.code);
    let now = Utc::now().naive_utc();

    let result = run_db(&state.pool, move |conn| {
        conn.transaction::<_, AppError, _>(|conn| {
            let redeemed = redeem_binding(
                conn,
                now,
                |conn: &mut PgConnection| -> Result<Option<RedeemRecord>, AppError> {
                    let row = bot_bind_codes::table
                        .filter(bot_bind_codes::code_hash.eq(&code_hash))
                        .first::<BotBindCode>(conn)
                        .optional()?;
                    Ok(row.map(|r| RedeemRecord {
                        id: r.id,
                        used_at: r.used_at,
                        expires_at: r.expires_at,
                        osu_id: r.osu_id,
                        platform: platform.clone(),
                        platform_user_id: platform_user_id.clone(),
                        display_name: display_name.clone(),
                    }))
                },
                |conn: &mut PgConnection, id: i32, now| -> Result<usize, AppError> {
                    diesel::update(bot_bind_codes::table.find(id))
                        .filter(bot_bind_codes::used_at.is_null())
                        .set(bot_bind_codes::used_at.eq(now))
                        .execute(conn)
                        .map_err(AppError::from)
                },
                RedeemLabels {
                    invalid: (StatusCode::BAD_REQUEST, "绑定码无效"),
                    used: "绑定码已使用，请重新生成",
                    expired: "绑定码已过期，请重新生成",
                    user_missing: (StatusCode::NOT_FOUND, "绑定的选手不存在"),
                    raced: "绑定码已被使用，请重新生成",
                },
            )?;
            Ok(json!({
                "osuId": redeemed.user.osu_id,
                "username": redeemed.user.username,
                "platform": redeemed.platform,
                "platformUserId": redeemed.platform_user_id,
            }))
        })
    })
    .await?;

    tracing::info!(
        "bot bind: platform={} platform_user_id={} osu_id={}",
        result["platform"].as_str().unwrap_or("-"),
        result["platformUserId"].as_str().unwrap_or("-"),
        result["osuId"].as_str().unwrap_or("-"),
    );
    Ok(ok_msg("绑定成功", result))
}

// ============ 私聊一键绑定链接 ============

#[derive(Deserialize)]
struct BindLinkBody {
    platform: String,
    #[serde(rename = "platformUserId", alias = "platform_user_id")]
    platform_user_id: String,
    #[serde(rename = "displayName", alias = "display_name", default)]
    display_name: Option<String>,
}

/// POST /api/bot/bind-link —— 机器人为当前平台身份生成一次性绑定链接
async fn create_bot_bind_link(
    State(state): State<AppState>,
    _bot: BotAuth,
    Json(body): Json<BindLinkBody>,
) -> ApiResult<Json<Value>> {
    validate_platform_identity(&body.platform, &body.platform_user_id)?;
    let platform = body.platform.trim().to_string();
    let platform_user_id = body.platform_user_id.trim().to_string();
    let display_name = body
        .display_name
        .map(|s| s.trim().chars().take(128).collect::<String>())
        .filter(|s| !s.is_empty());

    let token = generate_bind_code();
    let token_hash = hash_bind_code(&token);
    let now = Utc::now().naive_utc();
    let expires_at = now + chrono::Duration::minutes(BIND_CODE_TTL_MINUTES);

    let platform_for_db = platform.clone();
    let user_id_for_db = platform_user_id.clone();
    run_db(&state.pool, move |conn| {
        conn.transaction::<_, AppError, _>(|conn| {
            // 同一平台身份只保留最新一个绑定链接（旧链接无论是否用过都作废）
            diesel::delete(
                bot_bind_links::table
                    .filter(bot_bind_links::platform.eq(&platform_for_db))
                    .filter(bot_bind_links::platform_user_id.eq(&user_id_for_db)),
            )
            .execute(conn)?;
            diesel::insert_into(bot_bind_links::table)
                .values((
                    bot_bind_links::token_hash.eq(&token_hash),
                    bot_bind_links::platform.eq(&platform_for_db),
                    bot_bind_links::platform_user_id.eq(&user_id_for_db),
                    bot_bind_links::display_name.eq(display_name),
                    bot_bind_links::expires_at.eq(expires_at),
                    bot_bind_links::created_at.eq(now),
                ))
                .execute(conn)?;
            Ok(())
        })
    })
    .await?;

    // token 放在 fragment 中：浏览器不会把它发给服务器，也不会进入访问日志
    let frontend = state.config.frontend_url.trim_end_matches('/');
    tracing::info!(
        "bot bind link issued: platform={} platform_user_id={}",
        platform,
        platform_user_id
    );
    Ok(ok(json!({
        "url": format!("{frontend}/bind#token={token}"),
        "expiresAt": crate::util::ts(expires_at),
        "ttlMinutes": BIND_CODE_TTL_MINUTES,
    })))
}

#[derive(Deserialize)]
struct BindLinkTokenBody {
    token: String,
}

/// POST /api/me/bot-bind-link —— 查看链接对应平台身份（不消耗 token）
async fn inspect_bot_bind_link(
    State(state): State<AppState>,
    user: crate::auth::SessionUser,
    Json(body): Json<BindLinkTokenBody>,
) -> ApiResult<Json<Value>> {
    let token_hash = hash_bind_code(&body.token);
    let now = Utc::now().naive_utc();
    let link = run_db(&state.pool, move |conn| {
        bot_bind_links::table
            .filter(bot_bind_links::token_hash.eq(&token_hash))
            .first::<BotBindLink>(conn)
            .optional()
            .map_err(AppError::from)
    })
    .await?
    .ok_or_else(|| AppError::not_found("绑定链接无效"))?;

    if link.used_at.is_some() {
        return Err(AppError::bad_request(
            "绑定链接已使用，请在私聊重新发送 /bind",
        ));
    }
    if link.expires_at <= now {
        return Err(AppError::bad_request(
            "绑定链接已过期，请在私聊重新发送 /bind",
        ));
    }

    let platform = link.platform.clone();
    let platform_user_id = link.platform_user_id.clone();
    let osu_id = user.osu_id.clone();
    let already_bound = run_db(&state.pool, move |conn| {
        bot_platform_bindings::table
            .filter(bot_platform_bindings::platform.eq(&platform))
            .filter(bot_platform_bindings::platform_user_id.eq(&platform_user_id))
            .filter(bot_platform_bindings::osu_id.eq(&osu_id))
            .first::<BotPlatformBinding>(conn)
            .optional()
            .map_err(AppError::from)
            .map(|v| v.is_some())
    })
    .await?;

    Ok(ok(json!({
        "platform": link.platform,
        "platformUserId": link.platform_user_id,
        "displayName": link.display_name,
        "expiresAt": crate::util::ts(link.expires_at),
        "osuId": user.osu_id,
        "username": user.username,
        "alreadyBound": already_bound,
    })))
}

/// POST /api/me/bot-bind-link/confirm —— 登录用户确认绑定（消耗 token）
async fn confirm_bot_bind_link(
    State(state): State<AppState>,
    user: crate::auth::SessionUser,
    Json(body): Json<BindLinkTokenBody>,
) -> ApiResult<Json<Value>> {
    let token_hash = hash_bind_code(&body.token);
    let osu_id = user.osu_id.clone();
    let now = Utc::now().naive_utc();

    let result = run_db(&state.pool, move |conn| {
        conn.transaction::<_, AppError, _>(|conn| {
            let redeemed = redeem_binding(
                conn,
                now,
                |conn: &mut PgConnection| -> Result<Option<RedeemRecord>, AppError> {
                    let row = bot_bind_links::table
                        .filter(bot_bind_links::token_hash.eq(&token_hash))
                        .first::<BotBindLink>(conn)
                        .optional()?;
                    Ok(row.map(|r| RedeemRecord {
                        id: r.id,
                        used_at: r.used_at,
                        expires_at: r.expires_at,
                        osu_id: osu_id.clone(),
                        platform: r.platform,
                        platform_user_id: r.platform_user_id,
                        display_name: r.display_name,
                    }))
                },
                |conn: &mut PgConnection, id: i32, now| -> Result<usize, AppError> {
                    diesel::update(bot_bind_links::table.find(id))
                        .filter(bot_bind_links::used_at.is_null())
                        .set(bot_bind_links::used_at.eq(now))
                        .execute(conn)
                        .map_err(AppError::from)
                },
                RedeemLabels {
                    invalid: (StatusCode::NOT_FOUND, "绑定链接无效"),
                    used: "绑定链接已使用，请重新获取",
                    expired: "绑定链接已过期，请在私聊重新发送 /bind",
                    user_missing: (StatusCode::UNAUTHORIZED, "用户不存在，请重新登录"),
                    raced: "绑定链接已被使用",
                },
            )?;
            Ok(json!({
                "osuId": redeemed.user.osu_id,
                "username": redeemed.user.username,
                "platform": redeemed.platform,
                "platformUserId": redeemed.platform_user_id,
            }))
        })
    })
    .await?;

    tracing::info!(
        "bot bind link confirmed: platform={} platform_user_id={} osu_id={}",
        result["platform"].as_str().unwrap_or("-"),
        result["platformUserId"].as_str().unwrap_or("-"),
        result["osuId"].as_str().unwrap_or("-"),
    );
    Ok(ok_msg("绑定成功", result))
}
