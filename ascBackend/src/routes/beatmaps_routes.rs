// beatmap 工具路由（合并原 parse-beatmap、calculate-mod-stats、parse-osz、
// download-beatmap、download-blob）
//
//   POST /api/beatmaps/parse-url    解析 beatmap URL → osu! API 信息（管理员）
//   POST /api/beatmaps/mod-stats    计算指定 mod 下的难度属性（OsuNodeHelper）
//   POST /api/beatmaps/parse-osz    解析 .osz（multipart 上传或浏览器预解析 JSON）并存档
//   GET  /api/beatmaps/download?sid=&source=   图包下载代理（sayobot/nerinyan/osu）
//   GET  /api/files/{*path}         本地存储文件下载（替代原 download-blob）
use std::io::Read;

use axum::body::Body;
use axum::extract::FromRequest;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::header;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use diesel::prelude::*;
use serde_json::{Value, json};

use crate::auth::AdminUser;
use crate::db::run_db;
use crate::error::{ApiResult, AppError, ok};
use crate::mods::ParsedMods;
use crate::schema::replay_files;
use crate::security::clean_filename;
use crate::state::AppState;
use crate::util::{
    ModSettings, build_mod_stats, calculate_difficulty, custom_osz_path, osu_to_beatmap_info,
    parse_beatmap_url, storage_path,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/beatmaps/parse-url", post(parse_url))
        .route("/api/beatmaps/mod-stats", post(mod_stats))
        .route(
            "/api/beatmaps/parse-osz",
            // 整包 .osz 谱面上传，体积可能很大（管理员端点，单独放宽限制）
            post(parse_osz).layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route("/api/beatmaps/download", get(download_beatmap))
        .route("/api/files/{*path}", get(download_file))
}

// ============ POST /api/beatmaps/parse-url ============

#[derive(serde::Deserialize)]
struct ParseUrlBody {
    url: String,
    // body 中的 osu_id/userId 不再参与鉴权（不可信），serde 直接忽略未知字段。
}

async fn parse_url(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(body): Json<ParseUrlBody>,
) -> ApiResult<Json<Value>> {
    // 权限来自 AdminUser（JWT + 库内 userGroup），不再信任请求体身份。
    let parsed = parse_beatmap_url(&body.url);
    if parsed.beatmap_id.is_none() && parsed.beatmapset_id.is_none() {
        return Err(AppError::bad_request("无效的osu! beatmap URL"));
    }
    let beatmaps = if let Some(bid) = parsed.beatmap_id {
        vec![crate::routes::maps_routes::fetch_beatmap_info(&state, bid).await?]
    } else {
        let bsid = parsed
            .beatmapset_id
            .ok_or_else(|| AppError::bad_request("无效的osu! beatmap URL"))?;
        let maps = crate::routes::maps_routes::fetch_beatmapset_info(&state, bsid).await?;
        if maps.is_empty() {
            return Err(AppError::bad_request("该beatmapset中没有找到任何beatmap"));
        }
        maps
    };
    Ok(ok(json!(beatmaps)))
}

// ============ POST /api/beatmaps/mod-stats ============

#[derive(serde::Deserialize)]
struct ModStatsBody {
    #[serde(default)]
    beatmap: Option<Value>,
    /// mod 选择器输出的 RefMod[]
    #[serde(default)]
    mods: Option<Value>,
    #[serde(default)]
    osu_content: Option<String>,
    #[serde(rename = "osuContent", default)]
    osu_content_alias: Option<String>,
}

async fn mod_stats(
    state: State<AppState>,
    Json(body): Json<ModStatsBody>,
) -> ApiResult<Json<Value>> {
    let beatmap_info = body.beatmap.clone().unwrap_or(Value::Null);
    let beatmap_id = beatmap_info.get("id").and_then(|v| v.as_i64()).or_else(|| {
        body.beatmap
            .as_ref()
            .and_then(|b| b.get("id"))
            .and_then(|v| v.as_i64())
    });
    let osu_content = body.osu_content.or(body.osu_content_alias);
    if beatmap_id.is_none() && osu_content.is_none() {
        return Err(AppError::bad_request(
            "Either beatmapId or osuContent is required",
        ));
    }

    // 倍率 / lazer mod 名 / DA 参数统一由 ParsedMods 从 RefMod[] 解析。
    let mods_value = body.mods.clone().unwrap_or_else(|| json!("NM"));
    let mods_raw = if mods_value.is_array() {
        Some(&mods_value)
    } else {
        None
    };
    let mods = mods_value.as_str().unwrap_or("NM");
    let parsed = ParsedMods::parse(mods_raw, mods, None, None);

    let settings = ModSettings {
        mods,
        custom_mod_name: parsed.custom_name.as_deref(),
        custom_dt_rate: Some(parsed.rate),
        mods_raw,
    };

    // rosu-pp 计算（失败时回退模拟值，保持容错）
    let (full_result, star_rating, aim, speed) =
        match calculate_difficulty(&state, beatmap_id, &settings, osu_content.as_deref()).await {
            Ok(r) => {
                let sr = r.get("star_rating").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let a = r
                    .get("aim_difficulty")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let s = r
                    .get("speed_difficulty")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                (Some(r), sr, a, s)
            }
            Err(e) => {
                tracing::warn!("难度计算失败，使用模拟值: {e}");
                (None, 5.0, 3.0, 2.0)
            }
        };

    let mod_stats = build_mod_stats(
        full_result.as_ref(),
        &beatmap_info,
        &settings,
        parsed.da.as_ref(),
    );
    let _ = (star_rating, aim, speed);

    Ok(ok(json!({
        "modStats": mod_stats,
        "mods": mods,
    })))
}

// ============ POST /api/beatmaps/parse-osz ============

/// 对单个难度执行 mod-stats 计算（内部复用 calculate_difficulty）
async fn compute_beatmap_mods(
    state: &AppState,
    mut info: Value,
    osu_content: Option<&str>,
    selected_mods: &str,
) -> Value {
    let beatmap_id = info.get("beatmapId").and_then(|v| v.as_i64());
    let settings = ModSettings {
        mods: selected_mods,
        custom_mod_name: None,
        custom_dt_rate: None,
        mods_raw: None,
    };
    match calculate_difficulty(state, beatmap_id, &settings, osu_content).await {
        Ok(r) => {
            info["cs"] = r.get("cs").cloned().unwrap_or(info["cs"].clone());
            info["ar"] = r.get("ar").cloned().unwrap_or(info["ar"].clone());
            info["od"] = r.get("od").cloned().unwrap_or(info["od"].clone());
            info["hp"] = r.get("hp").cloned().unwrap_or(info["hp"].clone());
            info["bpm"] = r.get("bpm").cloned().unwrap_or(info["bpm"].clone());
            info["totalLength"] = r
                .get("length")
                .cloned()
                .unwrap_or(info["totalLength"].clone());
            info["maxCombo"] = json!(r.get("max_combo").and_then(|v| v.as_i64()).unwrap_or(0));
            info["starRating"] =
                json!(r.get("star_rating").and_then(|v| v.as_f64()).unwrap_or(5.0));
            info["modStats"] = build_mod_stats(Some(&r), &info, &settings, None);
        }
        Err(e) => {
            tracing::warn!(
                "mod-stats 计算失败（{}）：{e}",
                info.get("osuFilename")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?")
            );
            info["starRating"] = json!(5.0);
            info["maxCombo"] = json!(0);
        }
    }
    info
}

// 解压炸弹防护：解压后总量 / 单条目 / .osu 条目数 / 总条目数上限
const MAX_ZIP_TOTAL_UNCOMPRESSED: u64 = 32 * 1024 * 1024;
const MAX_ZIP_ENTRY_UNCOMPRESSED: u64 = 8 * 1024 * 1024;
const MAX_OSU_ENTRIES: usize = 64;
const MAX_ZIP_ENTRIES: usize = 256;

/// custom_osz_path 输入清洗：去掉路径分隔符、`..` 与控制字符，避免把用户输入拼进路径。
fn safe_path_component(input: &str, fallback: &str) -> String {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect::<String>()
        .replace("..", "_");
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() || cleaned.len() > 64 {
        fallback.to_string()
    } else {
        cleaned
    }
}

#[derive(serde::Deserialize, Default)]
struct ParseOszJsonBody {
    // body 中的 userId/osu_id 一律忽略（不可信身份），不再参与鉴权。
    #[serde(default)]
    season: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(rename = "selectedMods", alias = "modGroup", default)]
    selected_mods: Option<String>,
    #[serde(rename = "modPosition", default)]
    mod_position: Option<Value>,
    #[serde(rename = "customBeatmapId", default)]
    custom_beatmap_id: Option<Value>,
    #[serde(rename = "parsedInBrowser", default)]
    parsed_in_browser: bool,
    #[serde(rename = "beatmapInfos", default)]
    beatmap_infos: Vec<Value>,
}

async fn parse_osz(
    State(state): State<AppState>,
    _admin: AdminUser,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let is_multipart = content_type.starts_with("multipart/form-data");

    let (
        file_name,
        file_size,
        mut file_bytes,
        season,
        category,
        selected_mods,
        mod_position,
        custom_beatmap_id,
        browser_infos,
    ) = if is_multipart {
        let http_req = axum::http::Request::builder()
            .header(header::CONTENT_TYPE, &content_type)
            .body(Body::from(body))
            .map_err(|e| AppError::internal(format!("构造请求失败: {e}")))?;
        let mut multipart = Multipart::from_request(http_req, &state)
            .await
            .map_err(|e| AppError::bad_request(format!("解析 multipart 失败: {e}")))?;
        let mut file_name = String::new();
        let mut file_bytes: Vec<u8> = Vec::new();
        let mut season = "s1".to_string();
        let mut category = "qualification".to_string();
        let mut selected_mods = "NM".to_string();
        let mut mod_position = "1".to_string();
        let mut custom_beatmap_id: Option<String> = None;
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| AppError::bad_request(format!("读取 multipart 字段失败: {e}")))?
        {
            match field.name().unwrap_or("") {
                "file" => {
                    file_name = field.file_name().unwrap_or("").to_string();
                    file_bytes = field
                        .bytes()
                        .await
                        .map_err(|e| AppError::bad_request(format!("读取文件失败: {e}")))?
                        .to_vec();
                }
                // 旧字段：读取后丢弃，绝不用于鉴权。
                "userId" => {
                    let _ = field.text().await.unwrap_or_default();
                }
                "season" => {
                    let v = field.text().await.unwrap_or_default();
                    if !v.is_empty() {
                        season = v;
                    }
                }
                "category" => {
                    let v = field.text().await.unwrap_or_default();
                    if !v.is_empty() {
                        category = v;
                    }
                }
                "selectedMods" => {
                    let v = field.text().await.unwrap_or_default();
                    if !v.is_empty() {
                        selected_mods = v;
                    }
                }
                "modPosition" => {
                    let v = field.text().await.unwrap_or_default();
                    if !v.is_empty() {
                        mod_position = v;
                    }
                }
                "customBeatmapId" => {
                    let v = field.text().await.unwrap_or_default();
                    if !v.is_empty() {
                        custom_beatmap_id = Some(v);
                    }
                }
                _ => {}
            }
        }
        (
            file_name,
            file_bytes.len(),
            Some(file_bytes),
            season,
            category,
            selected_mods,
            mod_position,
            custom_beatmap_id,
            Vec::new(),
        )
    } else {
        let json_body: ParseOszJsonBody = serde_json::from_slice(&body)
            .map_err(|e| AppError::bad_request(format!("解析 JSON 失败: {e}")))?;
        let infos = if json_body.parsed_in_browser {
            // 浏览器预解析分支同样限制难度数量，避免超大 JSON 打爆后续计算。
            if json_body.beatmap_infos.len() > MAX_OSU_ENTRIES {
                return Err(AppError::bad_request("难度数量不能超过64"));
            }
            json_body.beatmap_infos
        } else {
            return Err(AppError::bad_request("缺少必要参数：beatmapInfos"));
        };
        (
            "browser-parsed.osz".to_string(),
            0,
            None,
            json_body.season.unwrap_or_else(|| "s1".into()),
            json_body.category.unwrap_or_else(|| "qualification".into()),
            json_body.selected_mods.unwrap_or_else(|| "NM".into()),
            json_body
                .mod_position
                .as_ref()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "1".into()),
            json_body.custom_beatmap_id.as_ref().map(|v| v.to_string()),
            infos,
        )
    };

    // 权限由 AdminUser（JWT + userGroup）完成；body/multipart 的 userId 不再参与鉴权。
    let selected_mods_c = selected_mods.clone(); // 原值用于难度计算
    let mod_position_i: i64 = mod_position.parse().unwrap_or(1);
    // 仅用于拼存储路径的值做校验/清洗，避免 ../ 等路径穿越。
    let season_c = if crate::settings::valid_season_id(&season) {
        season.clone()
    } else {
        safe_path_component(&season, "s1")
    };
    const CATEGORIES: &[&str] = &[
        "qualification",
        "ro32",
        "ro16",
        "quarterfinals",
        "semifinals",
        "finals",
        "grandfinals",
    ];
    let category_c = if CATEGORIES.contains(&category.as_str()) {
        category.clone()
    } else {
        safe_path_component(&category, "qualification")
    };
    let selected_mods_path = safe_path_component(&selected_mods, "NM");

    // 逐难度计算并合并
    let mut with_mods: Vec<Value> = Vec::new();
    if !browser_infos.is_empty() {
        for info in browser_infos {
            let osu_content = info
                .get("osuContent")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let mut merged = info.clone();
            if let Some(content) = &osu_content {
                merged =
                    compute_beatmap_mods(&state, merged, Some(content), &selected_mods_c).await;
            } else {
                merged["starRating"] = json!(5.0);
                merged["maxCombo"] = json!(0);
            }
            merged["osuContent"] = Value::Null;
            with_mods.push(merged);
        }
    } else {
        // multipart 分支：解压 .osz
        let file_bytes = file_bytes
            .take()
            .ok_or_else(|| AppError::bad_request("缺少文件"))?;
        let name_lower = file_name.to_lowercase();
        if !name_lower.ends_with(".osz") {
            return Err(AppError::bad_request("只支持.osz文件格式"));
        }
        if file_size > 50 * 1024 * 1024 {
            return Err(AppError::bad_request("文件大小不能超过50MB"));
        }
        let reader = std::io::Cursor::new(&file_bytes);
        let mut zip = zip::ZipArchive::new(reader)
            .map_err(|e| AppError::bad_request(format!("解析osz文件失败: {e}")))?;
        if zip.len() > MAX_ZIP_ENTRIES {
            return Err(AppError::bad_request("osz文件内条目过多"));
        }
        // 收集 .osu 文件名，并用中央目录声明的大小做总量/单条目预检。
        let mut osu_names: Vec<String> = Vec::new();
        let mut declared_total: u64 = 0;
        for i in 0..zip.len() {
            let f = zip
                .by_index_raw(i)
                .map_err(|e| AppError::bad_request(format!("读取zip失败: {e}")))?;
            let name = f
                .name()
                .map_err(|e| AppError::bad_request(format!("读取zip文件名失败: {e}")))?
                .into_owned();
            let entry_size = f.size();
            if entry_size > MAX_ZIP_ENTRY_UNCOMPRESSED {
                return Err(AppError::bad_request("osz文件内单条目过大"));
            }
            declared_total = declared_total.saturating_add(entry_size);
            if declared_total > MAX_ZIP_TOTAL_UNCOMPRESSED {
                return Err(AppError::bad_request("osz文件解压后总大小超过32MB"));
            }
            if name.to_lowercase().ends_with(".osu") {
                if osu_names.len() >= MAX_OSU_ENTRIES {
                    return Err(AppError::bad_request("osz文件内.osu条目过多"));
                }
                osu_names.push(name);
            }
        }
        if osu_names.is_empty() {
            return Err(AppError::bad_request("在osz文件中未找到.osu文件"));
        }
        let mut parsed_infos: Vec<(String, Value)> = Vec::new();
        let mut read_total: u64 = 0;
        for (idx, name) in osu_names.iter().enumerate() {
            let f = zip
                .by_name(name)
                .map_err(|e| AppError::bad_request(format!("读取 {name} 失败: {e}")))?;
            // 即使中央目录被伪造，也用 take 硬限制实际读取量；读到上限即拒绝。
            let remaining = MAX_ZIP_TOTAL_UNCOMPRESSED.saturating_sub(read_total);
            let limit = MAX_ZIP_ENTRY_UNCOMPRESSED.min(remaining);
            let mut content = String::new();
            let read_len = f
                .take(limit.saturating_add(1))
                .read_to_string(&mut content)
                .map_err(|e| AppError::bad_request(format!("读取.osu内容失败: {e}")))?;
            read_total = read_total.saturating_add(read_len as u64);
            if read_len as u64 > limit {
                return Err(AppError::bad_request("osu文件内容过大"));
            }
            let mut info = osu_to_beatmap_info(&content, name, idx);
            info["osuContent"] = json!(content);
            parsed_infos.push((name.clone(), info));
        }
        if parsed_infos.is_empty() {
            return Err(AppError::bad_request("无法解析任何.osu文件"));
        }
        // 按难度名排序
        parsed_infos.sort_by(|a, b| {
            let av = a.1["version"].as_str().unwrap_or("");
            let bv = b.1["version"].as_str().unwrap_or("");
            av.cmp(bv)
        });
        for (_, mut info) in parsed_infos {
            let content = info
                .get("osuContent")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if let Some(c) = &content {
                info = compute_beatmap_mods(&state, info, Some(c), &selected_mods_c).await;
            } else {
                info["starRating"] = json!(5.0);
                info["maxCombo"] = json!(0);
            }
            with_mods.push(info);
        }
    }
    with_mods.sort_by(|a, b| {
        let av = a["version"].as_str().unwrap_or("");
        let bv = b["version"].as_str().unwrap_or("");
        av.cmp(bv)
    });

    // 生成存储路径
    let final_beatmap_id: Option<i64> = custom_beatmap_id
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|v| *v < 0)
        .or_else(|| {
            with_mods
                .first()
                .and_then(|i| i.get("beatmapId"))
                .and_then(|v| v.as_i64())
                .filter(|v| *v > 0)
        });
    let blob_path = custom_osz_path(
        &season_c,
        &category_c,
        &selected_mods_path,
        mod_position_i,
        final_beatmap_id,
    );

    // 保存 .osz 到本地存储
    let mut blob_url = String::new();
    if let Some(bytes) = &file_bytes {
        let abs = storage_path(&state.config, &blob_path)?;
        if let Some(parent) = abs.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&abs, bytes) {
            Ok(_) => blob_url = format!("/api/files{}", blob_path),
            Err(e) => tracing::error!("保存osz失败: {e}"),
        }
    }

    let total = with_mods.len();
    Ok(crate::error::ok_msg(
        "osz文件解析成功",
        json!({
            "beatmapInfos": with_mods,
            "fileInfo": {
                "originalName": file_name,
                "size": file_size,
                "blobPath": blob_path,
                "blobUrl": blob_url,
                "uploaded": !blob_url.is_empty(),
            },
            "totalDifficulties": total,
        }),
    ))
}

// ============ GET /api/beatmaps/download ============

#[derive(serde::Deserialize)]
struct DownloadQuery {
    sid: Option<String>,
    source: Option<String>,
}

async fn download_beatmap(
    Query(q): Query<DownloadQuery>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    let sid = q
        .sid
        .ok_or_else(|| AppError::bad_request("Missing sid parameter"))?;
    // sid 只允许纯数字且足够短，避免被拼进任意 URL（SSRF / 路径注入）。
    if sid.is_empty() || sid.len() > 20 || !sid.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::bad_request("Invalid sid parameter"));
    }
    let source = q.source.unwrap_or_else(|| "sayobot".into());
    let download_url = match source.as_str() {
        "osu" => format!("https://osu.ppy.sh/beatmapsets/{sid}/download"),
        "nerinyan" => format!("https://api.nerinyan.moe/d/{sid}"),
        "sayobot" => format!("https://dl.sayobot.cn/beatmaps/download/full/{sid}"),
        _ => return Err(AppError::bad_request("Invalid source parameter")),
    };
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36")
        .to_string();

    let client = reqwest::Client::builder()
        // 不跟随任何跳转：上游 30x 可指向任意内网地址，禁用跳转可彻底避免 SSRF。
        // 注意：若某下载源强依赖跳转，需改为「只允许可信 CDN 主机」的自定义策略。
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| AppError::internal(format!("构建下载客户端失败: {e}")))?;
    let resp = client
        .get(&download_url)
        .header(header::USER_AGENT, &user_agent)
        .header(header::REFERER, "https://www.rino.ink/")
        .header(header::ACCEPT, "*/*")
        .send()
        .await
        .map_err(|e| AppError::internal(format!("下载代理请求失败: {e}")))?;
    if !resp.status().is_success() {
        let status = axum::http::StatusCode::from_u16(resp.status().as_u16())
            .unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
        return Err(crate::error::upstream("下载代理", status));
    }
    // 拒绝异常大的响应，避免代理被超大文件拖垮。
    const MAX_DOWNLOAD_SIZE: u64 = 200 * 1024 * 1024;
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_DOWNLOAD_SIZE)
    {
        return Err(AppError::bad_request("下载文件过大"));
    }
    let filename = clean_filename(
        &resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(|cd| {
                let re = regex::Regex::new(r#"filename[^;=\n]*=([^;\n]+)"#).ok()?;
                re.captures(cd).and_then(|c| c.get(1)).map(|m| {
                    m.as_str()
                        .trim_matches(|c| c == '\'' || c == '"')
                        .to_string()
                })
            })
            .unwrap_or_else(|| format!("beatmap_{sid}.osz")),
    );

    let stream = resp.bytes_stream();
    Ok(Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .map_err(|e| AppError::internal(format!("构建下载响应失败: {e}")))?)
}

// ============ GET /api/files/{*path} ============

async fn download_file(
    State(state): State<AppState>,
    Path(path): Path<String>,
) -> Result<Response, AppError> {
    // storage_path 已拒绝 ParentDir/RootDir/Prefix/CurDir 等非 Normal 组件。
    let abs = storage_path(&state.config, &path)?;
    if !abs.exists() {
        return Err(AppError::not_found("文件不存在"));
    }
    // 本地文件读取上限（.osz / 哈希命名的 .osr 都适用）。
    const MAX_LOCAL_FILE_SIZE: u64 = 64 * 1024 * 1024;
    let meta = tokio::fs::metadata(&abs)
        .await
        .map_err(|e| AppError::internal(format!("读取文件信息失败: {e}")))?;
    if !meta.is_file() || meta.len() > MAX_LOCAL_FILE_SIZE {
        return Err(AppError::bad_request("文件过大或不是普通文件"));
    }
    let bytes = tokio::fs::read(&abs)
        .await
        .map_err(|e| AppError::internal(format!("读取文件失败: {e}")))?;

    // 命中回放哈希存储时，用表里的逻辑文件名（basename）回传给前端，
    // 磁盘上仍读哈希命名文件；未命中则沿用原来的 .osz 命名逻辑。
    let path_c = path.clone();
    let logical_name: Option<String> = run_db(&state.pool, move |conn| {
        replay_files::table
            .filter(replay_files::storage_key.eq(&path_c))
            .select(replay_files::logical_name)
            .first::<String>(conn)
            .optional()
            .map_err(AppError::from)
    })
    .await?;
    let filename = if let Some(logical) = logical_name {
        clean_filename(&logical)
    } else {
        let file_name = abs.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let name = clean_filename(file_name);
        if name.to_lowercase().ends_with(".osz") {
            name
        } else {
            format!("{name}.osz")
        }
    };
    // 保证 Content-Disposition 永远是清洗过的安全文件名。
    let filename = clean_filename(&filename);

    let mut resp = Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(bytes))
        .map_err(|e| AppError::internal(format!("构建响应失败: {e}")))?;
    resp.headers_mut().remove(header::CONTENT_LENGTH);
    Ok(resp)
}
