// osu! API v2 客户端：client_credentials 令牌缓存（提前 60 秒刷新）+ 代理请求
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::Config;
use crate::error::AppError;
use crate::http_util::{
    OSU_API_BASE, OSU_TOKEN_MARGIN_SECS, OSU_TOKEN_URL, response_json, send_bytes, send_json,
};

/// get_json 只接受站内相对路径；绝对 URL 分支已移除，避免 bearer token 发往任意主机
fn validate_api_path(path: &str) -> Result<(), AppError> {
    if !path.starts_with('/') || path.contains("..") {
        return Err(AppError::bad_request("非法的 osu! API 路径"));
    }
    Ok(())
}

/// get_bytes 也必须限定在 osu! 官方主机（含官方 CDN），且禁止 userinfo
fn validate_asset_url(url: &str) -> Result<(), AppError> {
    let parsed =
        reqwest::Url::parse(url).map_err(|_| AppError::bad_request("非法的 osu! 资源地址"))?;
    let trusted = parsed.scheme() == "https"
        && matches!(
            parsed.host_str(),
            Some("osu.ppy.sh" | "assets.ppy.sh" | "a.ppy.sh")
        )
        && parsed.username().is_empty()
        && parsed.password().is_none();
    if !trusted {
        return Err(AppError::bad_request("非法的 osu! 资源地址"));
    }
    Ok(())
}

struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

struct Inner {
    http: reqwest::Client,
    client_id: String,
    client_secret: String,
    token: Mutex<Option<CachedToken>>,
}

#[derive(Clone)]
pub struct OsuClient {
    inner: Arc<Inner>,
}

impl OsuClient {
    pub fn new(http: reqwest::Client, cfg: &Config) -> Self {
        OsuClient {
            inner: Arc::new(Inner {
                http,
                client_id: cfg.osu_client_id.clone(),
                client_secret: cfg.osu_client_secret.clone(),
                token: Mutex::new(None),
            }),
        }
    }

    /// 获取 client_credentials access token（带缓存，过期前 60s 刷新）
    pub async fn access_token(&self) -> Result<String, AppError> {
        let mut guard = self.inner.token.lock().await;
        if let Some(t) = guard.as_ref() {
            if t.expires_at > Instant::now() {
                return Ok(t.access_token.clone());
            }
        }
        let resp = self
            .inner
            .http
            .post(OSU_TOKEN_URL)
            .json(&json!({
                "grant_type": "client_credentials",
                "client_id": self.inner.client_id,
                "client_secret": self.inner.client_secret,
                "scope": "public",
            }))
            .send()
            .await
            .map_err(|e| AppError::internal(format!("获取 osu! API token 失败: {e}")))?;
        let (status, body) = response_json(resp, "osu! token").await?;
        if !status.is_success() {
            return Err(AppError::internal(format!(
                "osu! client_credentials 失败: {body}"
            )));
        }
        let access_token = body["access_token"]
            .as_str()
            .ok_or_else(|| AppError::internal("osu! token 响应缺少 access_token"))?
            .to_string();
        let expires_in = body["expires_in"].as_i64().unwrap_or(3600);
        *guard = Some(CachedToken {
            access_token: access_token.clone(),
            expires_at: Instant::now()
                + Duration::from_secs((expires_in - OSU_TOKEN_MARGIN_SECS).max(60) as u64),
        });
        Ok(access_token)
    }

    /// GET 请求 osu! API v2，返回 JSON
    pub async fn get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, AppError> {
        validate_api_path(path)?;
        let token = self.access_token().await?;
        let url = format!("{OSU_API_BASE}{path}");
        let mut req = self.inner.http.get(&url).bearer_auth(token);
        for (k, v) in query {
            req = req.query(&[(k, v)]);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::internal(format!("请求 osu! API 失败: {e}")))?;
        send_json(resp, "osu! API").await
    }

    /// GET 请求返回原始字节（用于下载 beatmap 文件等）
    pub async fn get_bytes(&self, url: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, AppError> {
        validate_asset_url(url)?;
        let token = self.access_token().await?;
        let mut req = self.inner.http.get(url).bearer_auth(token);
        for (k, v) in query {
            req = req.query(&[(k, v)]);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::internal(format!("下载 osu! 资源失败: {e}")))?;
        send_bytes(resp, "osu! 资源下载").await
    }
}
