-- guRefreshToken 全库无任何读取逻辑，属于无必要留存的高价值凭据，清空历史值。
UPDATE "User" SET "guRefreshToken" = NULL WHERE "guRefreshToken" IS NOT NULL;
