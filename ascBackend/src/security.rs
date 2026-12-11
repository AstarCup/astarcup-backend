// 通用安全工具：日志脱敏、错误体脱敏、文件名清洗、存储型 HTML 消毒
use axum::http::Uri;
use regex::Regex;

use crate::error::AppError;

/// 日志中的 URI：敏感 query 参数一律打码（OAuth code / state / 各类 token）
pub fn redact_uri(uri: &Uri) -> String {
    let path = uri.path();
    let Some(query) = uri.query() else {
        return path.to_string();
    };
    let sensitive = ["code", "state", "token", "access_token", "refresh_token", "key", "secret", "sig"];
    let redacted = query
        .split('&')
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if sensitive.iter().any(|s| k.eq_ignore_ascii_case(s)) && !v.is_empty() {
                format!("{k}=<redacted>")
            } else {
                pair.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{path}?{redacted}")
}

/// 上游错误体脱敏：只用于写服务端日志，绝不回显给客户端。
pub fn redact_secrets(input: &str) -> String {
    let mut s = input.to_string();
    // JSON 中的凭据字段
    if let Ok(re) = Regex::new(r#"(?i)("(?:access_token|refresh_token|client_secret|api_key|token|authorization)"\s*:\s*")[^"]*(")"#) {
        s = re.replace_all(&s, "$1<redacted>$2").to_string();
    }
    // Bearer 头 / URL query 中的 token
    if let Ok(re) = Regex::new(r#"(?i)(bearer\s+|access_token=|refresh_token=|code=)[^\s&"']+"#) {
        s = re.replace_all(&s, "$1<redacted>").to_string();
    }
    truncate(&s, 512)
}

/// 截断到指定字符数（避免日志/响应被超长上游内容刷屏）
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}…")
}

/// 清洗下载文件名：只保留 basename 与安全字符，去掉引号/控制字符/路径分隔符
pub fn clean_filename(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("file")
        .trim()
        .trim_matches(|c: char| c == '\'' || c == '"');
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_start_matches('.');
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned.chars().take(180).collect()
    }
}

/// 存储型 HTML 消毒：只剥离明显的 XSS 载荷，不重写普通文本。
/// 注意：前端 Markdown 渲染器会先做 HTML 转义，这里不能做 HTML 实体编码，
/// 否则 `&` 会在页面上显示成 `&amp;`。真正的 XSS 防线是前端转义 + 这里的载荷剥离。
pub fn sanitize_html(input: &str) -> String {
    if input.len() > 200_000 {
        return String::new();
    }
    let mut s = input.to_string();
    // 成对的危险标签（含内容）
    for tag in ["script", "style", "iframe", "object", "embed"] {
        if let Ok(re) = Regex::new(&format!(
            r"(?is)<{tag}\b[^>]*>.*?</{tag}\s*>"
        )) {
            s = re.replace_all(&s, "").to_string();
        }
        if let Ok(re) = Regex::new(&format!(r"(?is)<{tag}\b[^>]*/?>")) {
            s = re.replace_all(&s, "").to_string();
        }
    }
    // 事件处理器属性
    if let Ok(re) = Regex::new(r#"(?is)\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)"#) {
        s = re.replace_all(&s, "").to_string();
    }
    // javascript:/data: 协议
    if let Ok(re) = Regex::new(r#"(?i)(?:href|src)\s*=\s*(?:"|')?\s*(?:javascript|data):[^"'\s>]*"#) {
        s = re.replace_all(&s, "#").to_string();
    }
    truncate_chars(&s, 100_000)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// 校验站内相对跳转（保留原有规则，集中复用）
pub fn is_safe_redirect(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.len() <= 512
}

/// 把用户错误输入统一截断，避免反射超长内容
pub fn safe_input_error(label: &str, input: &str) -> AppError {
    AppError::bad_request(format!("{label}：{}", truncate(input, 80)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_and_filename_are_scrubbed() {
        let uri: Uri = "/api/auth/callback?code=abc123&state=ref%3Axyz&foo=bar".parse().unwrap();
        let out = redact_uri(&uri);
        assert!(out.contains("code=<redacted>"));
        assert!(out.contains("state=<redacted>"));
        assert!(out.contains("foo=bar"));
        assert_eq!(clean_filename("../../etc/passwd\""), "passwd");
        assert_eq!(clean_filename("a/b/中文 name.osz"), "___name.osz");
    }

    #[test]
    fn html_sanitizer_drops_script() {
        let s = sanitize_html("# 标题\n<script>alert(1)</script>\n正文");
        assert!(!s.contains("script"));
        assert!(s.contains("标题"));
    }
}
