// Mod 参数解析的单一入口：RefMod[] 优先， Legacy mods 字符串兜底。
use serde_json::Value;

/// DA 字段映射：RefMod settings 键 → .osu 文件字段
pub const DA_FIELDS: &[(&str, &str)] = &[
    ("circle_size", "CircleSize"),
    ("approach_rate", "ApproachRate"),
    ("overall_difficulty", "OverallDifficulty"),
    ("drain_rate", "HPDrainRate"),
];

/// 从 RefMod 条目取大写 acronym
pub fn mod_acronym(m: &Value) -> Option<String> {
    m.get("acronym")
        .and_then(Value::as_str)
        .map(|s| s.to_uppercase())
}

#[derive(Debug, Default)]
pub struct ParsedMods {
    /// 难度位（legacy bits）
    pub bits: u32,
    /// 时钟倍率（DT/HT）
    pub rate: f64,
    /// DA 设置对象（若存在）
    pub da: Option<Value>,
    /// 自定义 / lazer mod 名（用于展示与日志）
    pub custom_name: Option<String>,
}

impl ParsedMods {
    /// mods_raw = RefMod[]（OSU 标准 mod 数组）。提供时完全以它为准。
    pub fn parse(
        mods_raw: Option<&Value>,
        mods: &str,
        custom_mod_name: Option<&str>,
        custom_dt_rate: Option<f64>,
    ) -> Self {
        if let Some(arr) = mods_raw.and_then(Value::as_array) {
            let mut out = Self {
                rate: 1.0,
                ..Self::default()
            };
            for entry in arr {
                let Some(acronym) = mod_acronym(entry) else {
                    continue;
                };
                let setting = |k: &str| {
                    entry
                        .get("settings")
                        .and_then(|v| v.get(k))
                        .and_then(Value::as_f64)
                };
                match acronym.as_str() {
                    "HR" => out.bits |= 16,
                    "HD" => out.bits |= 8,
                    "EZ" => out.bits |= 2,
                    "FL" => out.bits |= 1024,
                    "DT" => out.rate = setting("speed_change").unwrap_or(1.5),
                    "HT" => out.rate = setting("speed_change").unwrap_or(0.75),
                    "DA" => {
                        if let Some(settings) = entry.get("settings").cloned() {
                            out.da = Some(settings);
                        }
                    }
                    "NM" | "TB" | "FM" => {}
                    other => out.custom_name = Some(other.to_string()),
                }
            }
            return out;
        }

        // Legacy：mods 字符串 + 自定义参数
        let mut out = Self {
            rate: 1.0,
            custom_name: custom_mod_name.map(str::to_string),
            ..Self::default()
        };
        if mods.is_empty() || mods.eq_ignore_ascii_case("NM") {
            return out;
        }
        let m = mods.to_uppercase();
        if m == "LZ" {
            if let Some(name) = custom_mod_name {
                let cm = name.to_uppercase();
                if cm != "DA"
                    && !["WG", "MR", "RD", "AS", "CL", "SG", "TC", "AC"].contains(&cm.as_str())
                {
                    tracing::info!("未知的 lazer mod: {cm}");
                }
            }
            return out;
        }
        if m.contains("HR") {
            out.bits |= 16;
        }
        if m.contains("HD") {
            out.bits |= 8;
        }
        if m.contains("EZ") {
            out.bits |= 2;
        }
        if m.contains("FL") {
            out.bits |= 1024;
        }
        if m.contains("DT") {
            out.rate = custom_dt_rate.unwrap_or(1.5);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refmod_array_sets_bits_rate_da_and_custom() {
        let mods = json!([
            { "acronym": "HD" },
            { "acronym": "HR" },
            { "acronym": "DT", "settings": { "speed_change": 1.2 } },
            { "acronym": "DA", "settings": { "circle_size": 5.5 } },
            { "acronym": "TC" }
        ]);
        let parsed = ParsedMods::parse(Some(&mods), "NM", None, None);
        assert_eq!(parsed.bits, 24); // HD(8) + HR(16)
        assert_eq!(parsed.rate, 1.2);
        assert_eq!(parsed.da.unwrap()["circle_size"], json!(5.5));
        assert_eq!(parsed.custom_name.as_deref(), Some("TC"));
    }

    #[test]
    fn legacy_string_falls_back_to_custom_rate() {
        let parsed = ParsedMods::parse(None, "HDDT", Some("DA"), Some(1.3));
        assert_eq!(parsed.bits, 8);
        assert_eq!(parsed.rate, 1.3);
        assert_eq!(parsed.custom_name.as_deref(), Some("DA"));
    }

    #[test]
    fn nm_has_no_bits() {
        let parsed = ParsedMods::parse(None, "NM", None, None);
        assert_eq!(parsed.bits, 0);
        assert_eq!(parsed.rate, 1.0);
    }
}
