//! 通用工具：常量、XML/URL 处理、时间格式与字符串截断。
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_NAME: &str = "PC、工控机、服务器端投屏工具-rust编写";
pub const APP_ID: &str = "YCCastReceiver";
pub const APP_VERSION: &str = "1.2.0";
/// 手机投屏列表中显示的默认设备名称；用户可在界面或 config.json 中自由修改并保存。
pub const DEFAULT_DEVICE_NAME: &str = "PC投屏工具";
/// 设备名称最多允许的字符数（按 Unicode 字符计）。
pub const MAX_DEVICE_NAME_CHARS: usize = 24;
pub const SERVICE_AVT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
pub const SERVICE_RCS: &str = "urn:schemas-upnp-org:service:RenderingControl:1";
pub const SERVICE_CMS: &str = "urn:schemas-upnp-org:service:ConnectionManager:1";
pub const DEVICE_TYPE: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
pub const SSDP_ADDR: &str = "239.255.255.250:1900";
pub const SERVER_HEADER: &str = "Windows/10 UPnP/1.0 YCCast/1.0";

/// 规范化用户输入的投屏显示名称：去掉控制字符、首尾空白并合并连续空白。
/// 为空、仅空白或超过 [`MAX_DEVICE_NAME_CHARS`] 个字符时返回错误说明。
pub fn normalize_device_name(raw: &str) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut last_space = false;
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() && !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let out = out.trim_end().to_string();
    if out.is_empty() {
        return Err("设备名称不能为空".into());
    }
    if out.chars().count() > MAX_DEVICE_NAME_CHARS {
        return Err(format!("设备名称最多 {} 个字符", MAX_DEVICE_NAME_CHARS));
    }
    Ok(out)
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 不允许的控制字符直接丢弃
            c if (c as u32) < 0x20 && c != '\n' && c != '\r' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

pub fn xml_unescape_basic(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// 解析 http/https URL，拆出 (host, port, path_and_query)。
#[derive(Debug, Clone)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_http_url(url: &str) -> Option<ParsedUrl> {
    let lower = url.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("http://") {
        ("http", &url[7..])
    } else if lower.starts_with("https://") {
        ("https", &url[8..])
    } else {
        return None;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let h = &authority[..=close];
        let p = if let Some(rest) = authority[close + 1..].strip_prefix(':') {
            rest.parse().ok()?
        } else if scheme == "https" {
            443
        } else {
            80
        };
        (h.to_string(), p)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let p = p.parse().ok()?;
        if h.is_empty() {
            return None;
        }
        (h.to_string(), p)
    } else {
        (
            authority.to_string(),
            if scheme == "https" { 443 } else { 80 },
        )
    };
    let mut path = if end == rest.len() {
        "/".to_string()
    } else {
        rest[end..].to_string()
    };
    if path.starts_with('?') {
        path.insert(0, '/');
    }
    if let Some(i) = path.find('#') {
        path.truncate(i);
    }
    Some(ParsedUrl {
        scheme: scheme.to_string(),
        host,
        port,
        path,
    })
}

/// 把控制器从手机本机回环地址发来的媒体 URL 改写为手机在局域网中的地址。
pub fn rewrite_loopback_url(url: &str, client_ip: &str) -> Option<String> {
    let p = parse_http_url(url)?;
    let host_trim = p.host.trim_start_matches('[').trim_end_matches(']');
    let is_loop = host_trim.eq_ignore_ascii_case("localhost")
        || host_trim == "127.0.0.1"
        || host_trim == "::1"
        || host_trim == "0.0.0.0";
    if !is_loop {
        return None;
    }
    if client_ip.is_empty() || client_ip == "127.0.0.1" || client_ip == "::1" {
        return None;
    }
    let host = if client_ip.contains(':') {
        format!("[{}]", client_ip)
    } else {
        client_ip.to_string()
    };
    let default_port = (p.scheme == "http" && p.port == 80) || (p.scheme == "https" && p.port == 443);
    let new_url = if default_port {
        format!("{}://{}{}", p.scheme, host, p.path)
    } else {
        format!("{}://{}:{}{}", p.scheme, host, p.port, p.path)
    };
    if new_url != url {
        Some(new_url)
    } else {
        None
    }
}

/// 从 URL 提取适合界面显示的短主机名与文件名。
pub fn url_host(url: &str) -> String {
    match parse_http_url(url) {
        Some(p) => {
            let h = p.host.trim_start_matches('[').trim_end_matches(']');
            if p.port == 80 || p.port == 443 {
                h.to_string()
            } else {
                format!("{}:{}", h, p.port)
            }
        }
        None => String::new(),
    }
}

pub fn url_filename(url: &str) -> String {
    let path = match parse_http_url(url) {
        Some(p) => p.path,
        None => return String::new(),
    };
    let path = path.split('?').next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    percent_decode(last)
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 去掉 URL 查询串，避免把令牌写进日志。
pub fn redact_url(url: &str) -> String {
    match url.find('?') {
        Some(i) => format!("{}?<已隐藏>", &url[..i]),
        None => url.to_string(),
    }
}

/// 将毫秒格式化为 UPnP 时间字符串 H:MM:SS。
pub fn format_upnp_time(ms: i64) -> String {
    let ms = ms.max(0);
    let total_secs = ms / 1000;
    format!("{}:{:02}:{:02}", total_secs / 3600, (total_secs / 60) % 60, total_secs % 60)
}

/// 界面播放时间 mm:ss 或 h:mm:ss。
pub fn format_clock(ms: i64) -> String {
    let ms = ms.max(0);
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

/// 解析 UPnP Seek 目标：H:MM:SS(.fff) 或纯秒数。
pub fn parse_upnp_time(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if !s.contains(':') {
        let secs: f64 = s.parse().ok()?;
        if !secs.is_finite() || secs < 0.0 {
            return None;
        }
        return Some((secs * 1000.0) as i64);
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let sec: f64 = parts[2].parse().ok()?;
    if h < 0 || m < 0 || !sec.is_finite() || sec < 0.0 {
        return None;
    }
    Some(h * 3_600_000 + m * 60_000 + (sec * 1000.0) as i64)
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// 单行化并截断，用于 tooltip 等。
pub fn one_line(s: &str, max: usize) -> String {
    let cleaned: String = s.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).collect();
    truncate_chars(cleaned.trim(), max)
}

/// 当前 GMT 时间，格式如 "Fri, 25 Dec 2026 22:00:00 GMT"。
pub fn http_date() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let odt = time::OffsetDateTime::from_unix_timestamp(now.as_secs() as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let fmt = time::format_description::parse(
        "[day] [month repr:short] [year] [hour]:[minute]:[second] GMT",
    )
    .unwrap_or_default();
    odt.format(&fmt).unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 GMT".into())
}

pub fn now_local_string() -> String {
    let odt = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let fmt = time::format_description::parse("[year]-[month]-[day] [hour]:[minute]:[second]").unwrap_or_default();
    odt.format(&fmt).unwrap_or_default()
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upnp_time_roundtrip() {
        assert_eq!(format_upnp_time(3_723_000), "1:02:03");
        assert_eq!(parse_upnp_time("1:02:03.500"), Some(3_723_500));
        assert_eq!(parse_upnp_time("12.5"), Some(12_500));
        assert_eq!(parse_upnp_time("bad"), None);
    }

    #[test]
    fn loopback_rewrite() {
        assert_eq!(
            rewrite_loopback_url("http://127.0.0.1:8080/a.mp4?x=1", "192.168.9.55").as_deref(),
            Some("http://192.168.9.55:8080/a.mp4?x=1")
        );
        assert_eq!(rewrite_loopback_url("http://example.com/a.mp4", "192.168.9.55"), None);
        assert_eq!(rewrite_loopback_url("http://127.0.0.1/a.mp4", "127.0.0.1"), None);
    }

    #[test]
    fn url_parse() {
        let p = parse_http_url("https://example.com:8443/video/a%20b.mp4?token=x#t").unwrap();
        assert_eq!(p.scheme, "https");
        assert_eq!(p.host, "example.com");
        assert_eq!(p.port, 8443);
        assert_eq!(p.path, "/video/a%20b.mp4?token=x");
        assert_eq!(url_filename("https://example.com/video/a%20b.mp4?token=x"), "a b.mp4");
    }

    #[test]
    fn xml_escape_works() {
        assert_eq!(xml_escape("a<&\"'>"), "a&lt;&amp;&quot;&apos;&gt;");
    }

    #[test]
    fn device_name_normalization() {
        assert_eq!(normalize_device_name("  电脑  01 \n").unwrap(), "电脑 01");
        assert_eq!(normalize_device_name(DEFAULT_DEVICE_NAME).unwrap(), DEFAULT_DEVICE_NAME);
        assert!(normalize_device_name("   \t \r\n ").is_err());
        assert!(normalize_device_name("").is_err());
        let max = "名".repeat(MAX_DEVICE_NAME_CHARS);
        assert_eq!(normalize_device_name(&max).unwrap(), max);
        let too_long = "名".repeat(MAX_DEVICE_NAME_CHARS + 1);
        assert!(normalize_device_name(&too_long).unwrap_err().contains("最多"));
    }
}
