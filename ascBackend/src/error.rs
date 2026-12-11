use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use std::fmt;

/// 统一错误类型：所有端点错误返回 { success: false, error: "..." }
#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub message: String,
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl AppError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        AppError {
            status,
            message: message.into(),
        }
    }
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, msg)
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, msg)
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, msg)
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, msg)
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, msg)
    }
    /// 上游服务（如 osu! API）不可达，区别于本地逻辑错误
    pub fn bad_gateway(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, msg)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let body = Json(json!({ "success": false, "error": self.message }));
        (self.status, body).into_response()
    }
}

impl From<diesel::result::Error> for AppError {
    fn from(e: diesel::result::Error) -> Self {
        // 唯一约束冲突属于可预期的业务冲突（重复绑定、slug 重复等），返回 409 而不是 500
        if let diesel::result::Error::DatabaseError(
            diesel::result::DatabaseErrorKind::UniqueViolation,
            info,
        ) = &e
        {
            tracing::warn!("db unique violation: {}", info.message());
            return AppError::conflict("数据已存在或存在冲突，请刷新后重试");
        }
        tracing::error!("db error: {e}");
        AppError::internal("数据库操作失败")
    }
}

impl From<r2d2::Error> for AppError {
    fn from(e: r2d2::Error) -> Self {
        tracing::error!("pool error: {e}");
        AppError::internal("数据库连接失败")
    }
}

pub type ApiResult<T> = Result<T, AppError>;

/// 统一成功响应：{ success: true, data } 或 { success: true, message, data }
pub fn ok(data: serde_json::Value) -> Json<serde_json::Value> {
    Json(json!({ "success": true, "data": data }))
}

pub fn ok_msg(message: &str, data: serde_json::Value) -> Json<serde_json::Value> {
    Json(json!({ "success": true, "message": message, "data": data }))
}

/// 构造内部错误（供工具模块使用）
pub fn internal(msg: impl Into<String>) -> AppError {
    AppError::internal(msg)
}

/// 上游错误的客户端安全表示：只暴露状态码，原文仅写服务端日志。
pub fn upstream(label: &str, status: axum::http::StatusCode) -> AppError {
    AppError::new(
        status,
        format!("{label} 请求失败（HTTP {}）", status.as_u16()),
    )
}
