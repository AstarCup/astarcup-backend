// 统一认证路由：
//   GET  /api/auth/url           获取 osu! 授权跳转地址（带 CSRF nonce cookie）
//   GET  /api/auth/callback      OAuth 回调（签发 JWT cookie 并重定向首页）
//   POST /api/auth/logout        注销（吊销服务端会话）
//   GET  /api/auth/me            当前用户信息 + 权限（未登录返回 401）
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::auth::{
    SessionUser, authorize_url, clear_session_cookie, create_token, exchange_code, fetch_osu_me,
    read_cookie, revoke_session, session_cookie, verify_token, upsert_osu_user,
};
use crate::db::run_db;
use crate::error::{ApiResult, AppError, ok};
use crate::security::is_safe_redirect;
use crate::state::AppState;

const AUTH_STATE_COOKIE: &str = "astra_auth_state";
const AUTH_REDIRECT_COOKIE: &str = "astra_auth_redirect";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/auth/url", get(auth_url))
        .route("/api/auth/callback", get(callback))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
}

/// GET /api/auth/url?redirect=/xxx —— 返回 osu! 授权地址
#[derive(serde::Deserialize)]
struct AuthUrlQuery {
    redirect: Option<String>,
}

fn cookie(cfg: &crate::config::Config, name: &str, value: &str, max_age: i64) -> String {
    let mut s = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}");
    if cfg.cookie_secure {
        s.push_str("; Secure");
    }
    if !cfg.cookie_domain.is_empty() {
        s.push_str(&format!("; Domain={}", cfg.cookie_domain));
    }
    s
}

async fn auth_url(
    State(state): State<AppState>,
    Query(q): Query<AuthUrlQuery>,
) -> ApiResult<Response> {
    // 跳转目标与 CSRF nonce 分开存：state 只承担一次性随机值
    let redirect = q.redirect.filter(|r| is_safe_redirect(r)).unwrap_or("/".into());
    let nonce = format!("{:032x}", rand::random::<u128>());
    let auth_url = authorize_url(&state.config, Some(&nonce));
    let mut resp = ok(json!({ "authUrl": auth_url })).into_response();
    let headers = resp.headers_mut();
    for (name, value) in [
        (AUTH_STATE_COOKIE, nonce.as_str()),
        (AUTH_REDIRECT_COOKIE, redirect.as_str()),
    ] {
        if let Ok(v) = header::HeaderValue::from_str(&cookie(&state.config, name, value, 600)) {
            headers.append(header::SET_COOKIE, v);
        }
    }
    Ok(resp)
}

/// GET /api/auth/callback?code=...&state=<nonce> —— OAuth 回调
async fn callback(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    // 裁判控制台授权复用同一回调地址，按 state 前缀分流（其自身有独立 nonce 校验）
    if params
        .get("state")
        .is_some_and(|s| s.starts_with(crate::routes::ref_routes::REF_STATE_PREFIX))
    {
        return crate::routes::ref_routes::bind_callback(state, &params, &headers).await;
    }
    let frontend = state.config.frontend_url.trim_end_matches('/').to_string();
    let err_redirect = |code: &str| -> Response {
        Redirect::temporary(&format!("{frontend}/register?error={code}")).into_response()
    };

    // CSRF：OAuth state 必须与 Cookie 中的 nonce 一致
    let oauth_state = params.get("state").map(String::as_str).unwrap_or("");
    if oauth_state.is_empty()
        || read_cookie(&headers, AUTH_STATE_COOKIE).as_deref() != Some(oauth_state)
    {
        return err_redirect("invalid_state");
    }
    if let Some(e) = params.get("error") {
        tracing::warn!("OAuth 回调返回错误: {}", crate::security::truncate(e, 120));
        return err_redirect("auth_failed");
    }
    let Some(code) = params.get("code") else {
        return err_redirect("no_code");
    };

    let result = async {
        let token = exchange_code(&state.config, &state.http, code).await?;
        let me = fetch_osu_me(&state.http, &token.access_token).await?;
        let user = upsert_osu_user(&state.pool, &me).await?;
        let jwt = create_token(
            &state,
            &user.osu_id,
            &user.username,
            user.avatar_url.as_deref(),
        )
        .await?;
        Ok::<String, AppError>(jwt)
    }
    .await;

    // 跳转目标取自服务端 Cookie，而不是回调 URL 参数（防止开放重定向）
    let redirect = read_cookie(&headers, AUTH_REDIRECT_COOKIE)
        .filter(|r| is_safe_redirect(r))
        .unwrap_or_else(|| "/".to_string());

    match result {
        Ok(jwt) => {
            let mut resp = Redirect::temporary(&format!("{frontend}{redirect}")).into_response();
            if let Ok(v) = header::HeaderValue::from_str(&session_cookie(&state.config, &jwt)) {
                resp.headers_mut().append(header::SET_COOKIE, v);
            }
            // 清理一次性 Cookie
            for name in [AUTH_STATE_COOKIE, AUTH_REDIRECT_COOKIE] {
                if let Ok(v) = header::HeaderValue::from_str(&cookie(&state.config, name, "", 0)) {
                    resp.headers_mut().append(header::SET_COOKIE, v);
                }
            }
            resp
        }
        Err(e) => {
            tracing::error!("OAuth 回调失败: {}", e.message);
            let code = if e.status == StatusCode::BAD_GATEWAY {
                "osu_unreachable"
            } else {
                "token_failed"
            };
            err_redirect(code)
        }
    }
}

/// POST /api/auth/logout —— 吊销服务端会话并清除 Cookie
async fn logout(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    _user: SessionUser,
) -> ApiResult<Response> {
    if let Some(token) = read_cookie(&headers, crate::auth::cookie_name(&state.config)) {
        if let Ok(claims) = verify_token(&state.config, &token) {
            revoke_session(&state.pool, &claims.jti).await?;
        }
    }
    let mut resp = (
        StatusCode::OK,
        crate::error::ok_msg("退出登录成功", Value::Null),
    )
        .into_response();
    if let Ok(v) = header::HeaderValue::from_str(&clear_session_cookie(&state.config)) {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(resp)
}

/// GET /api/auth/me —— 当前用户信息与权限
async fn me(State(state): State<AppState>, user: SessionUser) -> ApiResult<Json<Value>> {
    let osu_id = user.osu_id.clone();
    let db_user = run_db(&state.pool, move |conn| {
        use crate::schema::users;
        use diesel::prelude::*;
        users::table
            .filter(users::osu_id.eq(&osu_id))
            .first::<crate::models::User>(conn)
            .optional()
            .map_err(AppError::from)
    })
    .await?;

    let Some(db_user) = db_user else {
        return Err(AppError::unauthorized("用户不存在"));
    };
    let is_admin = db_user.user_group == crate::enums::UserGroup::Admin;
    let is_registered = matches!(
        db_user.registration_status,
        crate::enums::RegistrationStatus::Registered | crate::enums::RegistrationStatus::Approved
    );
    Ok(ok(json!({
        "user": db_user.to_json(),
        "permissions": {
            "isplayer": !is_admin && is_registered,
            "isadmin": is_admin,
        },
    })))
}
