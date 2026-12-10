// HTTP 响应解析的公共样板：status / body / 错误映射。
use axum::http::StatusCode;
use reqwest::Response;
use serde_json::Value;

use crate::error::{ApiResult, AppError};

pub const OSU_API_BASE: &str = "https://osu.ppy.sh/api/v2";
pub const OSU_TOKEN_URL: &str = "https://osu.ppy.sh/oauth/token";
pub const OSU_ME_URL: &str = "https://osu.ppy.sh/api/v2/me";
/// 令牌过期前视为无效的秒数（避免请求中途过期）
pub const OSU_TOKEN_MARGIN_SECS: i64 = 60;

/// 读出状态码与 JSON body，统一解析失败的错误文案。
pub async fn response_json(resp: Response, label: &str) -> ApiResult<(StatusCode, Value)> {
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| AppError::internal(format!("解析 {label} 响应失败: {e}")))?;
    Ok((status, body))
}

/// 成功返回 body；非 2xx 按原状态码映射为 AppError（保留响应体便于排查）。
pub async fn send_json(resp: Response, label: &str) -> ApiResult<Value> {
    let (status, body) = response_json(resp, label).await?;
    if !status.is_success() {
        let code =
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return Err(AppError::new(
            code,
            format!("{label} 失败 ({}): {body}", status.as_u16()),
        ));
    }
    Ok(body)
}

pub async fn send_bytes(resp: Response, label: &str) -> ApiResult<Vec<u8>> {
    let status = resp.status();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| AppError::internal(format!("读取 {label} 响应失败: {e}")))?;
    if !status.is_success() {
        let code =
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return Err(AppError::new(
            code,
            format!("{label} 失败: HTTP {}", status.as_u16()),
        ));
    }
    Ok(bytes.to_vec())
}
