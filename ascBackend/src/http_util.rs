// HTTP 响应解析的公共样板：status / body / 错误映射。
// 所有上游响应都有大小上限；原文只脱敏后写日志，绝不回显给客户端。
use axum::http::StatusCode;
use reqwest::Response;
use serde_json::Value;

use crate::error::{ApiResult, AppError, upstream};
use crate::security::redact_secrets;

pub const OSU_API_BASE: &str = "https://osu.ppy.sh/api/v2";
pub const OSU_TOKEN_URL: &str = "https://osu.ppy.sh/oauth/token";
pub const OSU_ME_URL: &str = "https://osu.ppy.sh/api/v2/me";
/// 令牌过期前视为无效的秒数（避免请求中途过期）
pub const OSU_TOKEN_MARGIN_SECS: i64 = 60;

const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_RAW_BYTES: usize = 32 * 1024 * 1024;

/// 流式读取响应体并限制总大小（防止恶意/异常上游撑爆内存）
pub async fn limited_bytes(resp: Response, max: usize, label: &str) -> ApiResult<(StatusCode, Vec<u8>)> {
    let status = resp.status();
    let mut resp = resp;
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AppError::bad_gateway(format!("读取 {label} 响应失败: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > max {
            return Err(AppError::bad_gateway(format!("{label} 响应过大")));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok((status, buf))
}

/// 读出状态码与 JSON body，统一解析失败的错误文案。
pub async fn response_json(resp: Response, label: &str) -> ApiResult<(StatusCode, Value)> {
    let (status, bytes) = limited_bytes(resp, MAX_JSON_BYTES, label).await?;
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| AppError::bad_gateway(format!("解析 {label} 响应失败")))?;
    Ok((status, body))
}

/// 成功返回 body；非 2xx 只返回状态码，原文脱敏后写服务端日志。
pub async fn send_json(resp: Response, label: &str) -> ApiResult<Value> {
    let (status, bytes) = limited_bytes(resp, MAX_JSON_BYTES, label).await?;
    if !status.is_success() {
        tracing::warn!(
            "{label} 失败 ({}): {}",
            status.as_u16(),
            redact_secrets(&String::from_utf8_lossy(&bytes))
        );
        return Err(upstream(label, status));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| AppError::bad_gateway(format!("解析 {label} 响应失败")))
}

pub async fn send_bytes(resp: Response, label: &str) -> ApiResult<Vec<u8>> {
    let (status, bytes) = limited_bytes(resp, MAX_RAW_BYTES, label).await?;
    if !status.is_success() {
        return Err(upstream(label, status));
    }
    Ok(bytes)
}
