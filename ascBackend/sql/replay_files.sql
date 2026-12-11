-- 回放文件：磁盘只存哈希文件名（STORAGE_DIR 根目录，无子目录），
-- 逻辑文件名/赛季/类别/选手等信息存表，下载时按逻辑文件名回传。
CREATE TABLE IF NOT EXISTS replay_files (
    id SERIAL PRIMARY KEY,
    storage_key VARCHAR NOT NULL UNIQUE,
    logical_name VARCHAR NOT NULL UNIQUE,
    osu_id VARCHAR NOT NULL,
    username VARCHAR NOT NULL,
    season VARCHAR NOT NULL,
    category VARCHAR NOT NULL,
    mod_position VARCHAR NOT NULL,
    beatmap_id VARCHAR NOT NULL,
    size BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_replay_files_scope ON replay_files (season, category);
CREATE INDEX IF NOT EXISTS idx_replay_files_uploader ON replay_files (osu_id);
