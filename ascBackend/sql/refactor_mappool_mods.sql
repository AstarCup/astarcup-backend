-- MapSelection mod 字段重构（安全迁移：不清库、不删任何数据行）
--
--   "selectedMods" -> "modGroup"   仍然存 HD / DT / HD+HR 这类 mod 组字符串
--   "modPosition"  -> "modPosition" 不变，即「mod位」
--   新增 "modRawJson" JSONB        osu! 标准 mod 数组，形状参照前端
--                                  src/data/OsuModsEntries.json / RefMod[]：
--                                  [{"acronym":"DT","settings":{"speed_change":1.3}}]
--
-- 旧的「自定lz名 / 自定dt倍率」原本塞在 selectedMods 的 JSON 字符串里，
-- 这里统一抽成 modRawJson；回填完成后旧列名 selectedMods 随重命名消失。

BEGIN;

ALTER TABLE "MapSelection" RENAME COLUMN "selectedMods" TO "modGroup";
ALTER TABLE "MapSelection" ADD COLUMN "modRawJson" JSONB NOT NULL DEFAULT '[]'::jsonb;

DO $$
DECLARE
    r RECORD;
    grp TEXT;
    dt_rate DOUBLE PRECISION;
    lz_name TEXT;
    tok TEXT;
    arr JSONB;
BEGIN
    FOR r IN SELECT id, "modGroup" FROM "MapSelection" LOOP
        grp := COALESCE(NULLIF(BTRIM(r."modGroup"), ''), 'NM');
        dt_rate := NULL;
        lz_name := NULL;
        arr := '[]'::jsonb;

        -- 旧 JSON 形式：{"customDTRate":1.3,"mod":"DT"} / {"customModName":"DA","mod":"LZ"}
        IF grp LIKE '{%' THEN
            BEGIN
                dt_rate := NULLIF(grp::jsonb ->> 'customDTRate', '')::double precision;
                lz_name := NULLIF(BTRIM(COALESCE(grp::jsonb ->> 'customModName', '')), '');
                grp := COALESCE(NULLIF(grp::jsonb ->> 'mod', ''), 'NM');
            EXCEPTION WHEN OTHERS THEN
                -- 坏 JSON 保持原值，不丢数据
                NULL;
            END;
        END IF;

        FOREACH tok IN ARRAY string_to_array(upper(BTRIM(grp)), '+') LOOP
            tok := BTRIM(tok);
            CONTINUE WHEN tok = '' OR tok IN ('NM', 'TB', 'FM');
            IF tok = 'DT' THEN
                arr := arr || CASE WHEN dt_rate IS NOT NULL
                    THEN jsonb_build_object('acronym', 'DT', 'settings', jsonb_build_object('speed_change', dt_rate))
                    ELSE jsonb_build_object('acronym', 'DT') END;
            ELSIF tok = 'HT' THEN
                arr := arr || CASE WHEN dt_rate IS NOT NULL
                    THEN jsonb_build_object('acronym', 'HT', 'settings', jsonb_build_object('speed_change', dt_rate))
                    ELSE jsonb_build_object('acronym', 'HT') END;
            ELSIF tok = 'LZ' THEN
                -- LZ 的「自定lz名」直接作为 lazer mod 的 acronym（如 DA）
                IF lz_name IS NOT NULL THEN
                    arr := arr || jsonb_build_object('acronym', upper(lz_name));
                END IF;
            ELSE
                arr := arr || jsonb_build_object('acronym', tok);
            END IF;
        END LOOP;

        UPDATE "MapSelection" SET "modGroup" = grp, "modRawJson" = arr WHERE id = r.id;
    END LOOP;
END $$;

COMMENT ON COLUMN "MapSelection"."modGroup" IS 'MOD 组字符串（HD / DT / HD+HR / LZ / TB / NM / FM）';
COMMENT ON COLUMN "MapSelection"."modPosition" IS 'MOD 位（组内序号）';
COMMENT ON COLUMN "MapSelection"."modRawJson" IS 'osu! 标准 mod 数组 RefMod[]，参照 OsuModsEntries.json，含 speed_change 等自定义参数';

COMMIT;
