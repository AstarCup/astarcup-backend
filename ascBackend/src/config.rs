use std::env;

#[derive(Clone)]
pub struct Config {
    pub port: u16,
    #[allow(dead_code)]
    pub database_url: String,
    pub cors_origins: Vec<String>,
    pub frontend_url: String,
    pub jwt_secret: String,
    pub jwt_expire_days: i64,
    pub cookie_domain: String,
    pub cookie_secure: bool,
    pub osu_client_id: String,
    pub osu_client_secret: String,
    pub osu_redirect_uri: String,
    pub storage_dir: String,
    pub vocab_dir: String,
    // AstrBot 专用接口（留空则禁用）
    pub bot_token: String,
    pub bot_rules_dir: String,
    // g0v0 私服 OAuth 绑定（API 与 osu! v2 一致）
    pub g0v0_enabled: bool,
    pub g0v0_client_id: String,
    pub g0v0_client_secret: String,
    pub g0v0_redirect_uri: String,
    pub g0v0_oauth_base: String,
    // DeepSeek（裁判 agent；API key 留空则禁用）
    pub deepseek_api_key: String,
    pub deepseek_base_url: String,
    pub deepseek_model: String,
    /// 静态令牌加密密钥（为空时从 JWT_SECRET 派生，并有告警）
    pub token_encryption_key: String,
    /// 裁判 hub 地址；只允许官方域名或显式配置的可信反代
    pub spectator_base: String,
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_bool(key: &str, default: bool) -> bool {
    match env_or(key, if default { "true" } else { "false" })
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "true" | "1" | "yes" => true,
        "false" | "0" | "no" => false,
        _ => default,
    }
}

impl Config {
    pub fn from_env() -> Self {
        // 会话签名密钥绝不能有默认值：漏配时直接拒绝启动（可用 openssl rand -base64 48 生成）
        let jwt_secret = env::var("JWT_SECRET")
            .ok()
            .filter(|v| !v.is_empty())
            .expect("JWT_SECRET 未配置：请设置一个至少 32 字符的随机密钥（openssl rand -base64 48）");
        if jwt_secret.len() < 32 {
            panic!("JWT_SECRET 太短：至少需要 32 字符的随机密钥");
        }
        let frontend_url = env_or("FRONTEND_URL", "http://localhost:3000");
        // Secure cookie 在 HTTP 页面上会被浏览器丢弃，导致 OAuth state/会话 cookie 失效；
        // 默认跟随 FRONTEND_URL 的协议，仅在显式配置 COOKIE_SECURE 时覆盖。
        let cookie_secure_default = frontend_url.trim_start().to_ascii_lowercase().starts_with("https://");
        Config {
            port: env_or("PORT", "4000").parse().unwrap_or(4000),
            database_url: env_or("DATABASE_URL", ""),
            cors_origins: env_or("CORS_ORIGINS", "http://localhost:3000")
                .split(',')
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            frontend_url,
            jwt_secret: jwt_secret.clone(),
            jwt_expire_days: env_or("JWT_EXPIRE_DAYS", "7").parse().unwrap_or(7),
            cookie_domain: env_or("COOKIE_DOMAIN", ""),
            cookie_secure: env_bool("COOKIE_SECURE", cookie_secure_default),
            osu_client_id: env_or("OSU_CLIENT_ID", ""),
            osu_client_secret: env_or("OSU_CLIENT_SECRET", ""),
            osu_redirect_uri: env_or(
                "OSU_REDIRECT_URI",
                "http://localhost:4000/api/auth/callback",
            ),
            storage_dir: env_or("STORAGE_DIR", "./storage"),
            vocab_dir: env_or("VOCAB_DIR", "./Vocabulary"),
            bot_token: env_or("BOT_TOKEN", ""),
            bot_rules_dir: env_or("BOT_RULES_DIR", "./rules"),
            g0v0_enabled: env_bool("G0V0_ENABLED", false),
            g0v0_client_id: env_or("G0V0_CLIENT_ID", ""),
            g0v0_client_secret: env_or("G0V0_CLIENT_SECRET", ""),
            g0v0_redirect_uri: env_or(
                "G0V0_REDIRECT_URI",
                "http://localhost:4000/api/bind/callback",
            ),
            g0v0_oauth_base: env_or("G0V0_OAUTH_BASE", "https://lazer-api.g0v0.top"),
            deepseek_api_key: env_or("DEEPSEEK_API_KEY", ""),
            deepseek_base_url: env_or("DEEPSEEK_BASE_URL", "https://api.deepseek.com"),
            deepseek_model: env_or("DEEPSEEK_MODEL", "deepseek-chat"),
            token_encryption_key: {
                let k = env_or("TOKEN_ENCRYPTION_KEY", "");
                if k.is_empty() {
                    tracing::warn!(
                        "TOKEN_ENCRYPTION_KEY 未配置：使用由 JWT_SECRET 派生的密钥加密静态令牌；建议单独配置以减少密钥复用"
                    );
                    format!("derived:{jwt_secret}")
                } else {
                    k
                }
            },
            spectator_base: env_or("SPECTATOR_BASE", ""),
        }
    }
}
