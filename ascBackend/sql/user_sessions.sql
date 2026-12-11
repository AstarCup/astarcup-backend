-- 服务端会话状态：JWT 带 jti，退出登录/踢下线可即时吊销
CREATE TABLE IF NOT EXISTS user_sessions (
    jti VARCHAR PRIMARY KEY,
    osu_id VARCHAR NOT NULL,
    expires_at TIMESTAMP NOT NULL,
    revoked BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_user_sessions_osu_id ON user_sessions (osu_id);
