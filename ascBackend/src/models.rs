use chrono::NaiveDateTime;
use serde_json::{Value, json};

// diesel 2.3+ 的 derive 宏需显式导入
#[allow(unused_imports, deprecated)]
use diesel::{Identifiable, Queryable, Selectable};

use crate::enums::*;
use crate::schema::*;
use crate::util::ts;

// ============ ScheduledTask（计划任务） ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = scheduled_tasks)]
pub struct ScheduledTask {
    pub id: i32,
    pub name: String,
    pub title: String,
    pub enabled: bool,
    pub interval_secs: i32,
    pub start_time: String,
    pub run_amount: i32,
    pub params: Value,
    pub last_run_at: Option<NaiveDateTime>,
    pub last_run_note: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl ScheduledTask {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "enabled": self.enabled,
            "intervalSecs": self.interval_secs,
            "startTime": self.start_time,
            "runAmount": self.run_amount,
            "params": self.params,
            "lastRunAt": self.last_run_at.map(ts),
            "lastRunNote": self.last_run_note,
        })
    }
}

// ============ StaffMember（工作人员名单：只记录谁是 staff、分类与职位） ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = staff_members)]
pub struct StaffMember {
    pub id: i32,
    pub osu_id: String,
    pub category: String,
    pub position: String,
    pub sort_order: i32,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

// ============ User ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = users)]
pub struct User {
    pub id: i32,
    pub osu_id: String,
    pub username: String,
    pub registered_at: NaiveDateTime,
    pub avatar_url: Option<String>,
    pub pp: Option<f64>,
    pub global_rank: Option<i32>,
    pub country_rank: Option<i32>,
    pub country: String,
    pub user_group: UserGroup,
    pub registration_status: RegistrationStatus,
    pub season: Option<Vec<String>>,
    pub accuracy: Option<f64>,
    pub stamina: Option<f64>,
    pub first_sight: Option<f64>,
    pub strategy: Option<f64>,
    pub experience: Option<f64>,
    pub custom_key: Option<String>,
    pub custom_value: Option<f64>,
    pub cover_custom_url: Option<String>,
    pub cover_url: Option<String>,
    pub cover_id: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    // g0v0 私服绑定
    pub gu_server_user_id: Option<String>,
    pub gu_server_username: Option<String>,
    pub gu_server_bind_at: Option<NaiveDateTime>,
    pub gu_refresh_token: Option<String>,
    // QQ 联系方式（报名可选填写；仅用于联系，不作为机器人鉴权依据）
    pub qq: Option<String>,
    // cover 刷新时间戳（后台定时保鲜 custom_url）
    pub cover_updated_at: Option<NaiveDateTime>,
}

impl User {
    /// 公开端点使用：绝不返回 QQ、g0v0 绑定等隐私字段
    pub fn to_public_json(&self) -> Value {
        json!({
            "id": self.id,
            "osuId": self.osu_id,
            "username": self.username,
            "registeredAt": ts(self.registered_at),
            "avatarUrl": self.avatar_url,
            "pp": self.pp.unwrap_or(0.0),
            "globalRank": self.global_rank,
            "countryRank": self.country_rank,
            "country": self.country,
            "userGroup": self.user_group.as_str(),
            "registrationStatus": self.registration_status.as_str(),
            "season": self.season,
            "accuracy": self.accuracy,
            "stamina": self.stamina,
            "firstSight": self.first_sight,
            "strategy": self.strategy,
            "experience": self.experience,
            "customKey": self.custom_key,
            "customValue": self.custom_value,
            "cover": self.cover_url.as_ref().map(|url| json!({
                "customUrl": self.cover_custom_url,
                "url": url,
                "id": self.cover_id,
            })),
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "osuId": self.osu_id,
            "username": self.username,
            "registeredAt": ts(self.registered_at),
            "avatarUrl": self.avatar_url,
            "pp": self.pp.unwrap_or(0.0),
            "globalRank": self.global_rank,
            "countryRank": self.country_rank,
            "country": self.country,
            "userGroup": self.user_group.as_str(),
            "registrationStatus": self.registration_status.as_str(),
            "season": self.season,
            "accuracy": self.accuracy,
            "stamina": self.stamina,
            "firstSight": self.first_sight,
            "strategy": self.strategy,
            "experience": self.experience,
            "customKey": self.custom_key,
            "customValue": self.custom_value,
            "cover": self.cover_url.as_ref().map(|url| json!({
                "customUrl": self.cover_custom_url,
                "url": url,
                "id": self.cover_id,
            })),
            "guServerUserId": self.gu_server_user_id,
            "guServerUsername": self.gu_server_username,
            "guServerBindAt": self.gu_server_bind_at.map(ts),
            "g0v0Bound": self.gu_server_user_id.as_deref().map(|s| !s.is_empty()).unwrap_or(false),
            "qq": self.qq,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ ReplayFile（回放哈希存储映射） ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = replay_files)]
pub struct ReplayFile {
    pub id: i32,
    pub storage_key: String,
    pub logical_name: String,
    pub osu_id: String,
    pub username: String,
    pub season: String,
    pub category: String,
    pub mod_position: String,
    pub beatmap_id: String,
    pub size: i64,
    pub created_at: NaiveDateTime,
}

// ============ MatchRoom ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = match_rooms)]
pub struct MatchRoom {
    pub id: i32,
    pub room_name: String,
    pub round_number: i32,
    pub match_date: NaiveDateTime,
    pub match_time: NaiveDateTime,
    pub match_number: i32,
    pub max_participants: i32,
    pub status: RoomStatus,
    pub description: Option<String>,
    pub created_by: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub season: Option<String>,
}

impl MatchRoom {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "roomName": self.room_name,
            "roundNumber": self.round_number,
            "matchDate": ts(self.match_date),
            "matchTime": ts(self.match_time),
            "matchNumber": self.match_number,
            "maxParticipants": self.max_participants,
            "status": self.status.as_str(),
            "description": self.description,
            "season": self.season,
            "createdBy": self.created_by,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ MatchSchedule ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = match_schedules)]
pub struct MatchSchedule {
    pub id: i32,
    pub room_id: i32,
    pub player1_osu_id: String,
    pub player1_username: String,
    pub player2_osu_id: String,
    pub player2_username: String,
    pub season: Option<String>,
    pub red_score: i32,
    pub blue_score: i32,
    pub status: ScheduleStatus,
    pub replay_link: Option<String>,
    pub match_link: Option<String>,
    pub stream_link: Option<String>,
    pub created_by: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl MatchSchedule {
    pub fn to_json(&self, room: Option<&Value>) -> Value {
        let mut v = json!({
            "id": self.id,
            "roomId": self.room_id,
            "player1OsuId": self.player1_osu_id,
            "player1Username": self.player1_username,
            "player2OsuId": self.player2_osu_id,
            "player2Username": self.player2_username,
            "season": self.season,
            "redScore": self.red_score,
            "blueScore": self.blue_score,
            "status": self.status.as_str(),
            "replayLink": self.replay_link,
            "matchLink": self.match_link,
            "streamLink": self.stream_link,
            "createdBy": self.created_by,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        });
        if let Some(room) = room {
            v["room"] = room.clone();
        }
        v
    }
}

// ============ PlayerMatchup ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = player_matchups)]
pub struct PlayerMatchup {
    pub id: i32,
    pub room_id: Option<i32>,
    pub player1_osu_id: String,
    pub player1_username: String,
    pub player2_osu_id: String,
    pub player2_username: String,
    pub status: MatchupStatus,
    pub created_by: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub season: Option<String>,
}

impl PlayerMatchup {
    pub fn to_json(&self, room: Option<&Value>) -> Value {
        let mut v = json!({
            "id": self.id,
            "roomId": self.room_id,
            "player1OsuId": self.player1_osu_id,
            "player1Username": self.player1_username,
            "player2OsuId": self.player2_osu_id,
            "player2Username": self.player2_username,
            "status": self.status.as_str(),
            "season": self.season,
            "createdBy": self.created_by,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        });
        if let Some(room) = room {
            v["room"] = room.clone();
        }
        v
    }
}

// ============ Message ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = messages)]
pub struct Message {
    pub id: i32,
    pub sender_osu_id: String,
    pub sender_username: String,
    pub receiver_osu_id: String,
    pub receiver_username: String,
    pub message_type: MessageType,
    pub title: String,
    pub content: String,
    pub related_matchup_id: Option<i32>,
    pub status: MessageStatus,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl Message {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "senderOsuId": self.sender_osu_id,
            "senderUsername": self.sender_username,
            "receiverOsuId": self.receiver_osu_id,
            "receiverUsername": self.receiver_username,
            "type": self.message_type.as_str(),
            "title": self.title,
            "content": self.content,
            "relatedMatchupId": self.related_matchup_id,
            "status": self.status.as_str(),
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ StaffRoomAssignment ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = staff_room_assignments)]
pub struct StaffRoomAssignment {
    pub id: i32,
    pub room_id: i32,
    pub staff_osu_id: String,
    pub staff_username: String,
    pub role: StaffRole,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl StaffRoomAssignment {
    pub fn to_json(&self, room: Option<&Value>) -> Value {
        let mut v = json!({
            "id": self.id,
            "roomId": self.room_id,
            "staffOsuId": self.staff_osu_id,
            "staffUsername": self.staff_username,
            "role": self.role.as_str(),
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        });
        if let Some(room) = room {
            v["room"] = room.clone();
        }
        v
    }
}

// ============ MatchScore ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = match_scores)]
pub struct MatchScore {
    pub id: i32,
    pub schedule_id: i32,
    pub player_osu_id: String,
    pub player_username: String,
    pub score: i32,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl MatchScore {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "scheduleId": self.schedule_id,
            "playerOsuId": self.player_osu_id,
            "playerUsername": self.player_username,
            "score": self.score,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ TournamentSetting ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = tournament_settings)]
pub struct TournamentSetting {
    pub id: i32,
    pub setting_key: String,
    pub setting_value: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

// ============ MapSelection ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = map_selections)]
pub struct MapSelection {
    pub id: i32,
    pub beatmap_id: i32,
    pub beatmapset_id: i32,
    pub title: String,
    pub title_unicode: Option<String>,
    pub artist: String,
    pub artist_unicode: Option<String>,
    pub version: String,
    pub creator: String,
    pub star_rating: f64,
    pub bpm: f64,
    pub total_length: i32,
    pub max_combo: i32,
    pub ar: f64,
    pub cs: f64,
    pub od: f64,
    pub hp: f64,
    pub mod_group: Option<String>,
    pub mod_position: Option<i32>,
    pub mod_raw_json: Value,
    pub comment: Option<String>,
    pub selected_by: String,
    pub selected_at: NaiveDateTime,
    pub season: Option<String>,
    pub category: Option<String>,
    pub url: Option<String>,
    pub cover_url: Option<String>,
    pub approved: bool,
    pub padding: bool,
    pub is_custome: bool,
    pub is_origin: bool,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl MapSelection {
    /// mod 组字符串 → osu! 标准 mod 数组（RefMod[]，参照 OsuModsEntries.json）。
    /// LZ 的实际 lazer mod 由 modRawJson 指定，这里不预置。
    pub fn mods_to_raw(mods: &str) -> Value {
        let mut arr: Vec<Value> = Vec::new();
        for token in mods.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            let upper = token.to_uppercase();
            if upper == "NM" || upper == "TB" || upper == "FM" || upper == "LZ" {
                continue;
            }
            arr.push(json!({ "acronym": upper }));
        }
        Value::Array(arr)
    }

    pub fn to_json(&self, selected_by_user: Option<(&str, &str)>) -> Value {
        let mods = self.mod_group.clone().unwrap_or_else(|| "NM".into());
        let raw = &self.mod_raw_json;

        let mut v = json!({
            "id": self.id,
            "beatmapId": self.beatmap_id,
            "beatmapsetId": self.beatmapset_id,
            "title": self.title,
            "title_unicode": self.title_unicode.clone().unwrap_or_else(|| self.title.clone()),
            "artist": self.artist,
            "artist_unicode": self.artist_unicode.clone().unwrap_or_else(|| self.artist.clone()),
            "version": self.version,
            "creator": self.creator,
            "starRating": self.star_rating,
            "bpm": self.bpm,
            "totalLength": self.total_length,
            "maxCombo": self.max_combo,
            "ar": self.ar,
            "cs": self.cs,
            "od": self.od,
            "hp": self.hp,
            "modGroup": mods,
            "modRawJson": raw,
            "modPosition": self.mod_position.unwrap_or(1),
            "comment": self.comment.clone().unwrap_or_default(),
            "selectedBy": self.selected_by,
            "selectedAt": ts(self.selected_at),
            "season": self.season,
            "category": self.category,
            "url": self.url,
            "coverUrl": self.cover_url,
            "approved": self.approved,
            "padding": self.padding,
            "isCustome": self.is_custome,
            "isOrigin": self.is_origin,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        });
        if let Some((username, avatar)) = selected_by_user {
            v["selectedByUsername"] = json!(username);
            v["selectedByAvatar"] = json!(avatar);
        }
        v
    }

    /// 从 mod 组字符串提取主 mod（兼容历史 JSON 字符串）。
    pub fn base_mod(mods_stored: &str) -> String {
        match serde_json::from_str::<Value>(mods_stored) {
            Ok(obj) if obj.is_object() => obj
                .get("mod")
                .and_then(|m| m.as_str())
                .unwrap_or(mods_stored)
                .to_string(),
            _ => mods_stored.to_string(),
        }
    }
}

// ============ MapComment ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = map_comments)]
pub struct MapComment {
    pub id: i32,
    pub map_selection_id: i32,
    pub user_id: String,
    pub username: String,
    pub avatar_url: String,
    pub comment: String,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl MapComment {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "mapSelectionId": self.map_selection_id,
            "userId": self.user_id,
            "username": self.username,
            "avatarUrl": self.avatar_url,
            "comment": self.comment,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ Bot 身份绑定 ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = bot_platform_bindings)]
pub struct BotPlatformBinding {
    pub id: i32,
    pub platform: String,
    pub platform_user_id: String,
    pub osu_id: String,
    pub display_name: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl BotPlatformBinding {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "platform": self.platform,
            "platformUserId": self.platform_user_id,
            "osuId": self.osu_id,
            "displayName": self.display_name,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = bot_bind_codes)]
pub struct BotBindCode {
    pub id: i32,
    pub code_hash: String,
    pub osu_id: String,
    pub expires_at: NaiveDateTime,
    pub used_at: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = bot_bind_links)]
pub struct BotBindLink {
    pub id: i32,
    pub token_hash: String,
    pub platform: String,
    pub platform_user_id: String,
    pub display_name: Option<String>,
    pub expires_at: NaiveDateTime,
    pub used_at: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
}

// ============ News ============

#[derive(Debug, Queryable, Identifiable, Selectable)]
#[diesel(table_name = news)]
pub struct News {
    pub id: i32,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub date: String,
    pub content: String,
    pub published: bool,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl News {
    /// 列表用（不含正文，正文只在详情返回）
    pub fn to_list_json(&self) -> Value {
        json!({
            "id": self.id,
            "slug": self.slug,
            "title": self.title,
            "description": self.description,
            "date": self.date,
            "published": self.published,
            "updatedAt": ts(self.updated_at),
        })
    }

    /// 详情用（含 markdown 正文）
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "slug": self.slug,
            "title": self.title,
            "description": self.description,
            "date": self.date,
            "content": self.content,
            "published": self.published,
            "createdAt": ts(self.created_at),
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ SeasonRule ============

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = season_rules)]
pub struct SeasonRule {
    pub season: String,
    pub content: String,
    pub updated_at: NaiveDateTime,
}

impl SeasonRule {
    pub fn to_json(&self) -> Value {
        json!({
            "season": self.season,
            "content": self.content,
            "updatedAt": ts(self.updated_at),
        })
    }
}

// ============ RefereeToken（裁判控制台 osu! OAuth 授权） ============

#[allow(dead_code)] // 字段需与表列一一对应（Queryable），部分仅作留存
#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = referee_tokens)]
pub struct RefereeToken {
    pub osu_id: String,
    pub username: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: NaiveDateTime,
    pub scope: String,
    pub bound_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl RefereeToken {
    pub fn to_json(&self) -> Value {
        json!({
            "bound": true,
            "username": self.username,
            "osuId": self.osu_id,
            "expiresAt": ts(self.expires_at),
        })
    }
}

// ============ PlayerSticker（选手卡片表情贴纸） ============

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = player_stickers)]
pub struct PlayerSticker {
    pub id: i32,
    pub osu_id: String,
    pub token: String,
    pub x: f64,
    pub y: f64,
    pub created_by: String,
    pub created_at: NaiveDateTime,
}

impl PlayerSticker {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "osuId": self.osu_id,
            "token": self.token,
            "x": self.x,
            "y": self.y,
            "createdBy": self.created_by,
            "createdAt": ts(self.created_at),
        })
    }
}
// ============ CanvasSticker（首页画布贴纸） ============

#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = canvas_stickers)]
pub struct CanvasSticker {
    pub id: i32,
    pub page: String,
    pub token: String,
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub rotation: f64,
    pub created_by: String,
    pub created_at: NaiveDateTime,
}

impl CanvasSticker {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "page": self.page,
            "token": self.token,
            "x": self.x,
            "y": self.y,
            "scale": self.scale,
            "rotation": self.rotation,
            "createdBy": self.created_by,
            "createdAt": ts(self.created_at),
        })
    }
}
