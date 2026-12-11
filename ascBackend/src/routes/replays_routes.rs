// 回放文件路由（合并原 upload-replay、download-all-replays、uploaded-users）
//
//   POST   /api/replays                          上传回放（multipart：file/filename，管理员 JWT）
//   DELETE /api/replays                          删除回放（JSON：filename，管理员 JWT）
//   GET    /api/replays/archive?season=&category=  打包下载（zip 按 mod 位分目录，管理员 JWT）
//   GET    /api/replays/uploaded?season=&category= 上传状态（mapKey → 用户名列表，管理员 JWT）
//
// 安全模型：磁盘只存哈希文件名（STORAGE_DIR 根目录，无子目录），逻辑文件名等元信息
// 存 replay_files 表；权限一律来自 JWT 的 AdminUser 提取器，请求体中的 userId 不可信、
// 一律忽略（保留读取只是为了兼容旧前端字段，不参与任何权限判定）。
use std::io::Write;

use axum::body::Body;
use axum::extract::{Multipart, Query, State};
use axum::http::header;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use diesel::prelude::*;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::auth::AdminUser;
use crate::db::run_db;
use crate::error::{ApiResult, AppError, ok};
use crate::models::ReplayFile;
use crate::schema::replay_files;
use crate::security::{clean_filename, safe_input_error};
use crate::state::AppState;
use crate::util::{parse_replay_filename, storage_path};

// 回放逻辑名长度上限（含 season/category/basename 三段）
const MAX_LOGICAL_NAME: usize = 300;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/replays",
            // 回放文件（.osr）上传，单独放宽限制
            post(upload_replay)
                .delete(delete_replay)
                .layer(axum::extract::DefaultBodyLimit::max(10 * 1024 * 1024)),
        )
        .route("/api/replays/archive", get(archive))
        .route("/api/replays/uploaded", get(uploaded))
}

// `season` / `category` 段：^[A-Za-z0-9_-]+$
fn is_simple_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

// basename：^[A-Za-z0-9_.-]+$，显式拒绝 `..`、路径分隔符与控制字符。
fn is_safe_basename(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

// ============ POST /api/replays ============

async fn upload_replay(
    State(state): State<AppState>,
    _admin: AdminUser,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut filename = String::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("解析 multipart 失败: {e}")))?
    {
        match field.name().unwrap_or("") {
            "file" => {
                file_bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::bad_request(format!("读取文件失败: {e}")))?
                        .to_vec(),
                );
            }
            "filename" => filename = field.text().await.unwrap_or_default(),
            // 旧前端可能仍带 userId：读取后直接丢弃，绝不用于鉴权。
            "userId" => {
                let _ = field.text().await.unwrap_or_default();
            }
            _ => {}
        }
    }
    let file_bytes = file_bytes.ok_or_else(|| AppError::bad_request("参数缺失"))?;
    if filename.is_empty() {
        return Err(AppError::bad_request("参数缺失"));
    }

    // 逻辑名必须恰好三段：season/category/basename
    let logical_name = filename.trim().to_string();
    if logical_name.is_empty() || logical_name.len() > MAX_LOGICAL_NAME {
        return Err(safe_input_error("非法的文件名", &logical_name));
    }
    let parts: Vec<&str> = logical_name.split('/').collect();
    if parts.len() != 3 {
        return Err(safe_input_error(
            "文件名必须为 season/category/basename",
            &logical_name,
        ));
    }
    let (season, category, basename) = (parts[0], parts[1], parts[2]);
    if !is_simple_token(season) || !is_simple_token(category) || !is_safe_basename(basename) {
        return Err(safe_input_error("非法的文件名", &logical_name));
    }
    let Some(info) = parse_replay_filename(basename) else {
        return Err(safe_input_error("非法的回放文件名", basename));
    };

    // 哈希存储名：hex(SHA256(random 16 bytes || logical_name)) + ".osr"
    let salt = rand::random::<[u8; 16]>();
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(logical_name.as_bytes());
    let storage_key = format!("{}.osr", hex::encode(hasher.finalize()));

    // 写入 STORAGE_DIR 根目录：storage_key 不含 `/`，不会创建任何子目录。
    let abs = storage_path(&state.config, &storage_key)?;
    if let Some(parent) = abs.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    tokio::fs::write(&abs, &file_bytes)
        .await
        .map_err(|e| AppError::internal(format!("上传失败: {e}")))?;

    // upsert：同逻辑名重传时替换记录，并删除旧哈希文件。
    let new_key_c = storage_key.clone();
    let logical_c = logical_name.clone();
    let osu_id_c = _admin.osu_id.clone();
    let username_c = info.username.clone();
    let season_c = season.to_string();
    let category_c = category.to_string();
    let mod_pos_c = info.mod_position.clone();
    let bid_c = info.beatmap_id.clone();
    let size_c = file_bytes.len() as i64;
    let old_key = run_db(&state.pool, move |conn| {
        let old: Option<String> = replay_files::table
            .filter(replay_files::logical_name.eq(&logical_c))
            .select(replay_files::storage_key)
            .first::<String>(conn)
            .optional()?;
        diesel::insert_into(replay_files::table)
            .values((
                replay_files::storage_key.eq(&new_key_c),
                replay_files::logical_name.eq(&logical_c),
                replay_files::osu_id.eq(&osu_id_c),
                replay_files::username.eq(&username_c),
                replay_files::season.eq(&season_c),
                replay_files::category.eq(&category_c),
                replay_files::mod_position.eq(&mod_pos_c),
                replay_files::beatmap_id.eq(&bid_c),
                replay_files::size.eq(&size_c),
            ))
            .on_conflict(replay_files::logical_name)
            .do_update()
            .set((
                replay_files::storage_key.eq(&new_key_c),
                replay_files::osu_id.eq(&osu_id_c),
                replay_files::username.eq(&username_c),
                replay_files::season.eq(&season_c),
                replay_files::category.eq(&category_c),
                replay_files::mod_position.eq(&mod_pos_c),
                replay_files::beatmap_id.eq(&bid_c),
                replay_files::size.eq(&size_c),
            ))
            .execute(conn)?;
        Ok::<Option<String>, AppError>(old)
    })
    .await?;
    if let Some(old) = old_key
        && old != storage_key
        && let Ok(old_abs) = storage_path(&state.config, &old)
    {
        // 旧文件清理失败不影响本次上传成功。
        let _ = tokio::fs::remove_file(old_abs).await;
    }

    Ok(Json(
        json!({ "success": true, "data": { "url": format!("/api/files/{storage_key}") } }),
    ))
}

// ============ DELETE /api/replays ============

#[derive(serde::Deserialize)]
struct DeleteReplayBody {
    #[serde(default)]
    filename: Option<String>,
    // body 中的 userId/userId 一律忽略（不可信），不再出现在结构体中。
}

async fn delete_replay(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(body): Json<DeleteReplayBody>,
) -> ApiResult<Json<Value>> {
    let filename = body
        .filename
        .ok_or_else(|| AppError::bad_request("参数缺失"))?;
    let filename_c = filename.clone();
    let key = run_db(&state.pool, move |conn| {
        replay_files::table
            .filter(replay_files::logical_name.eq(&filename_c))
            .select(replay_files::storage_key)
            .first::<String>(conn)
            .optional()
            .map_err(AppError::from)
    })
    .await?;
    let Some(key) = key else {
        // 兼容旧目录式存储：管理员可按原逻辑路径删除
        if filename.to_lowercase().ends_with(".osr") {
            if let Ok(abs) = storage_path(&state.config, &filename)
                && abs.is_file()
            {
                tokio::fs::remove_file(&abs)
                    .await
                    .map_err(|e| AppError::internal(format!("删除失败: {e}")))?;
                return Ok(Json(json!({ "success": true, "data": null })));
            }
        }
        return Err(AppError::not_found("删除失败，文件不存在"));
    };

    // 先删磁盘文件（容忍历史脏数据里的文件缺失），再删数据库记录。
    if let Ok(abs) = storage_path(&state.config, &key) {
        match tokio::fs::remove_file(&abs).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(AppError::internal(format!("删除失败: {e}"))),
        }
    }
    let key_c = key.clone();
    run_db(&state.pool, move |conn| {
        diesel::delete(replay_files::table.filter(replay_files::storage_key.eq(&key_c)))
            .execute(conn)?;
        Ok::<(), AppError>(())
    })
    .await?;
    Ok(Json(json!({ "success": true, "data": null })))
}

// ============ 兼容旧存储（迁移前按 赛季/类别/ 分目录存放的文件） ============

struct LegacyReplay {
    cat: String,
    mod_position: String,
    beatmap_id: String,
    username: String,
    path: std::path::PathBuf,
}

/// 读取旧的目录式回放，合并进基于数据库的列表/打包结果，避免历史数据"消失"。
async fn legacy_replays(
    state: &AppState,
    season: &str,
    category: &str,
) -> Result<Vec<LegacyReplay>, AppError> {
    let dirs: Vec<(String, std::path::PathBuf)> = if category == "all" {
        let base = storage_path(&state.config, season)?;
        let mut dirs = Vec::new();
        if base.exists() {
            for entry in crate::util::read_dir_entries(&base).await? {
                if entry.path().is_dir() {
                    dirs.push((
                        entry.file_name().to_string_lossy().to_string(),
                        entry.path(),
                    ));
                }
            }
        }
        dirs
    } else {
        vec![(
            category.to_string(),
            storage_path(&state.config, &format!("{season}/{category}"))?,
        )]
    };
    let mut out = Vec::new();
    for (cat, dir) in dirs {
        if !dir.exists() {
            continue;
        }
        for entry in crate::util::read_dir_entries(&dir).await? {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.to_lowercase().ends_with(".osr") {
                continue;
            }
            if let Some(info) = crate::util::parse_replay_filename(&name) {
                out.push(LegacyReplay {
                    cat: cat.clone(),
                    mod_position: info.mod_position,
                    beatmap_id: info.beatmap_id,
                    username: info.username,
                    path: entry.path(),
                });
            }
        }
    }
    Ok(out)
}

// ============ GET /api/replays/archive ============

#[derive(serde::Deserialize)]
struct ArchiveQuery {
    season: Option<String>,
    category: Option<String>,
}

async fn archive(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(q): Query<ArchiveQuery>,
) -> Result<Response, AppError> {
    let season = q.season.unwrap_or_else(|| "s1".into());
    let category = q.category.unwrap_or_else(|| "qualification".into());
    let season_c = season.clone();
    let category_c = category.clone();
    let rows = run_db(&state.pool, move |conn| {
        let mut query = replay_files::table
            .filter(replay_files::season.eq(&season_c))
            .into_boxed();
        if category_c != "all" {
            query = query.filter(replay_files::category.eq(&category_c));
        }
        query
            .order(replay_files::id.asc())
            .load::<ReplayFile>(conn)
            .map_err(AppError::from)
    })
    .await?;

    // filename 格式: modPosition_bid_username.osr；分组 key 与 zip 目录保持一致。
    let mut files_by_mod: std::collections::BTreeMap<String, Vec<(String, Vec<u8>)>> =
        Default::default();
    // 旧目录式文件兼容
    for legacy in legacy_replays(&state, &season, &category).await? {
        let bytes = tokio::fs::read(&legacy.path)
            .await
            .map_err(|e| AppError::internal(format!("读取回放失败: {e}")))?;
        let new_name = format!(
            "{}_{}_{}.osr",
            legacy.mod_position, legacy.username, legacy.beatmap_id
        );
        let key = if category == "all" {
            format!("{}/{}", legacy.cat, legacy.mod_position)
        } else {
            legacy.mod_position
        };
        files_by_mod.entry(key).or_default().push((new_name, bytes));
    }
    for row in rows {
        let abs = storage_path(&state.config, &row.storage_key)?;
        let bytes = tokio::fs::read(&abs)
            .await
            .map_err(|e| AppError::internal(format!("读取回放失败: {e}")))?;
        let new_name = format!(
            "{}_{}_{}.osr",
            row.mod_position, row.username, row.beatmap_id
        );
        let key = if category == "all" {
            format!("{}/{}", row.category, row.mod_position)
        } else {
            row.mod_position.clone()
        };
        files_by_mod.entry(key).or_default().push((new_name, bytes));
    }
    if files_by_mod.is_empty() {
        return Err(AppError::not_found("该赛季和类别下没有已上传的回放文件"));
    }

    // 生成 zip，按 mod 位分目录
    let buf = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, AppError> {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default();
        for (mod_position, files) in &files_by_mod {
            for (name, content) in files {
                let entry = format!("{mod_position}/{name}");
                zip.start_file(entry, options)
                    .map_err(|e| AppError::internal(format!("压缩失败: {e}")))?;
                zip.write_all(content)
                    .map_err(|e| AppError::internal(format!("压缩失败: {e}")))?;
            }
        }
        let writer = zip
            .finish()
            .map_err(|e| AppError::internal(format!("生成zip失败: {e}")))?;
        Ok(writer.into_inner())
    })
    .await
    .map_err(|e| AppError::internal(format!("任务调度失败: {e}")))??;

    let zip_name = clean_filename(&format!("{season}_{category}_replays.zip"));
    Ok(Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{zip_name}\""),
        )
        .body(Body::from(buf))
        .map_err(|e| AppError::internal(format!("构建响应失败: {e}")))?)
}

// ============ GET /api/replays/uploaded ============

async fn uploaded(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(q): Query<ArchiveQuery>,
) -> ApiResult<Json<Value>> {
    let season = q.season.unwrap_or_else(|| "s1".into());
    let category = q.category.unwrap_or_else(|| "qualification".into());
    let season_c = season.clone();
    let category_c = category.clone();
    let rows = run_db(&state.pool, move |conn| {
        let mut query = replay_files::table
            .filter(replay_files::season.eq(&season_c))
            .into_boxed();
        if category_c != "all" {
            query = query.filter(replay_files::category.eq(&category_c));
        }
        query
            .order(replay_files::id.asc())
            .load::<ReplayFile>(conn)
            .map_err(AppError::from)
    })
    .await?;

    let mut uploaded_users: Map<String, Value> = Map::new();
    for legacy in legacy_replays(&state, &season, &category).await? {
        let key = format!("{}/{}/{}", season, legacy.cat, legacy.beatmap_id);
        let list = uploaded_users.entry(key).or_insert_with(|| json!([]));
        if let Some(arr) = list.as_array_mut()
            && !arr
                .iter()
                .any(|v| v.as_str() == Some(legacy.username.as_str()))
        {
            arr.push(json!(legacy.username));
        }
    }
    for row in rows {
        let key = format!("{}/{}/{}", row.season, row.category, row.beatmap_id);
        let list = uploaded_users.entry(key).or_insert_with(|| json!([]));
        if let Some(arr) = list.as_array_mut()
            && !arr
                .iter()
                .any(|v| v.as_str() == Some(row.username.as_str()))
        {
            arr.push(json!(row.username));
        }
    }
    Ok(ok(Value::Object(uploaded_users)))
}
