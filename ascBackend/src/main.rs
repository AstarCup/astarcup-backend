// Astra Cup 后端（Rust / axum 重写版）
// 统一 JWT 认证 + 整合优化后的 API（见各 routes 模块顶部注释）
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

mod agent;
mod auth;
mod config;
mod crypto;
mod db;
mod enums;
mod error;
mod glibc_compat;
mod http_util;
mod models;
mod mods;
mod osu_client;
mod permissions;
mod proxy;
mod referee;
mod rooms;
mod routes;
mod security;
mod scheduler;
mod schema;
mod settings;
mod state;
mod util;

use config::Config;
use state::AppState;

// 全局请求日志：记录 IP、方法、路径、状态码、耗时与登录用户名
async fn log_request(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().clone();
    let uri = req.uri().clone();
    let ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip().to_string())
        .unwrap_or_else(|| "-".to_string());
    let username = req
        .headers()
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.split(';')
                .map(|p| p.trim())
                .find_map(|p| p.strip_prefix(&format!("{}=", auth::cookie_name(&state.config))))
        })
        .and_then(|token| auth::verify_token(&state.config, token).ok())
        .map(|claims| claims.username)
        .unwrap_or_else(|| "-".to_string());
    let response = next.run(req).await;
    tracing::info!(
        "[req] {} {} {} {} -> {} ({}ms)",
        ip,
        username,
        method,
        crate::security::redact_uri(&uri),
        response.status(),
        start.elapsed().as_millis()
    );
    response
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    // 日志：stdout 彩色输出 + 落盘（按天滚动，控制单文件体积）
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "ascBackend=info,tower_http=info".into());
    let file_appender = tracing_appender::rolling::daily("logs", "ascBackend.log");
    let (file_writer, _file_guard) = tracing_appender::non_blocking(file_appender);
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stdout)
                .with_ansi(true),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(file_writer)
                .with_ansi(false),
        )
        .init();

    let config = Arc::new(Config::from_env());
    let pool = db::init_pool();

    let http = proxy::apply(
        reqwest::Client::builder()
            .user_agent("astarcup-backend/1.0")
            .timeout(std::time::Duration::from_secs(15))
            .connect_timeout(std::time::Duration::from_secs(5)),
    )
    .build()
    .expect("构建 HTTP 客户端失败");
    let osu = Arc::new(osu_client::OsuClient::new(http.clone(), &config));
    let referee = Arc::new(referee::RefereeService::new(
        pool.clone(),
        config.clone(),
        http.clone(),
        osu.clone(),
    ));
    let agent = Arc::new(agent::AgentService::new(
        pool.clone(),
        config.clone(),
        http.clone(),
        referee.clone(),
    ));

    let cors = CorsLayer::new()
        .allow_origin(
            config
                .cors_origins
                .iter()
                .map(|o| o.parse().unwrap())
                .collect::<Vec<_>>(),
        )
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::PUT,
            axum::http::Method::PATCH,
            axum::http::Method::DELETE,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::header::AUTHORIZATION,
            axum::http::header::ACCEPT,
        ])
        .allow_credentials(true);

    let state = AppState {
        pool,
        config: config.clone(),
        http,
        osu,
        referee,
        agent,
    };

    // 后台任务：每小时清理过期会话记录，避免 user_sessions 无限增长
    {
        let bg_state = state.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(3600));
            loop {
                ticker.tick().await;
                let pool = bg_state.pool.clone();
                let _ = tokio::task::spawn_blocking(move || -> Result<usize, String> {
                    use diesel::prelude::*;
                    let mut conn = pool.get().map_err(|e| e.to_string())?;
                    diesel::delete(
                        crate::schema::user_sessions::table.filter(
                            crate::schema::user_sessions::expires_at
                                .lt(chrono::Utc::now().naive_utc()),
                        ),
                    )
                    .execute(&mut conn)
                    .map_err(|e| e.to_string())
                })
                .await;
            }
        });
    }

    // 后台任务：每分钟把距开赛不足 2 小时的房间自动置为 closed
    {
        let bg_state = state.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                ticker.tick().await;
                match routes::rooms_routes::close_due_rooms(&bg_state).await {
                    Ok(n) if n > 0 => tracing::info!("自动关闭 {n} 个到点房间"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!("自动关闭房间失败: {}", e.message),
                }
            }
        });
    }

    // 计划任务调度器（cover 刷新等，配置见 scheduled_tasks 表 / 管理后台）
    scheduler::spawn(state.clone());

    let app = routes::build_router()
        // 显式全局请求体上限（2MB）：上传端点在各自路由层单独放宽
        .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(cors)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            log_request,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let addr = format!("0.0.0.0:{}", config.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("端口绑定失败");
    tracing::info!("Astra Cup 后端已启动: http://{addr}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .unwrap();
}

/// 收到 SIGTERM（systemctl restart/stop）或 Ctrl+C 时停止接收新连接，
/// 让在途请求处理完成后再退出，减少部署时的 502/连接重置。
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("注册 SIGTERM 处理失败");
        let mut int = signal(SignalKind::interrupt()).expect("注册 SIGINT 处理失败");
        tokio::select! {
            _ = term.recv() => tracing::info!("收到 SIGTERM，优雅退出"),
            _ = int.recv() => tracing::info!("收到 SIGINT，优雅退出"),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("收到 Ctrl+C，优雅退出");
    }
}
