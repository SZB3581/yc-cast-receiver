//! 配置读写。设备名称（`device_name`）可由用户自由编辑并持久化，默认 `util::DEFAULT_DEVICE_NAME`。
use crate::util::{normalize_device_name, APP_ID, DEFAULT_DEVICE_NAME};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 播放结束后的行为模式（可在托盘菜单或主界面侧栏切换，立即持久化）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlaybackMode {
    /// 仅播放当前投屏视频：播完直接进入 Ended 并自动收起至托盘。
    Single,
    /// 循环播放当前投屏视频：播完用当前 URI 重新播放。
    Loop,
    /// 自动播放下一个视频（当前模式）：优先播放控制端预置的下一 URI，没有下一项时收起至托盘。
    AutoNext,
}

impl PlaybackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PlaybackMode::Single => "single",
            PlaybackMode::Loop => "loop",
            PlaybackMode::AutoNext => "auto_next",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PlaybackMode::Single => "仅播放当前投屏视频",
            PlaybackMode::Loop => "循环播放当前投屏视频",
            PlaybackMode::AutoNext => "自动播放下一个视频（当前模式）",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            PlaybackMode::Single => "仅播放当前",
            PlaybackMode::Loop => "循环当前视频",
            PlaybackMode::AutoNext => "自动下一个",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "single" => Some(PlaybackMode::Single),
            "loop" => Some(PlaybackMode::Loop),
            "auto_next" | "autonext" => Some(PlaybackMode::AutoNext),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// 手机投屏列表中显示的设备名称（1–24 个字符，可在界面或配置文件中修改）。
    pub device_name: String,
    /// HTTP 服务起始端口；若被占用会顺序尝试后续 20 个端口。
    pub http_port: u16,
    /// SSDP alive 广播间隔（秒）。
    pub advertise_interval_secs: u64,
    /// 从点击播放到收到首帧的最长等待时间（秒），超时按失败处理。
    pub media_open_timeout_secs: u64,
    /// 播放中画面/声音时间超过该秒数没有推进即判定为卡死并尝试重连。
    pub stall_timeout_secs: u64,
    /// 断线/超时后是否自动重连。
    pub reconnect_enabled: bool,
    /// 单次故障最多连续重连次数。
    pub reconnect_max_attempts: u32,
    /// 首次重连前的等待毫秒数，后续按次数线性递增。
    pub reconnect_delay_ms: u64,
    /// VLC 网络缓冲（毫秒）。
    pub network_caching_ms: u32,
    /// 是否启用 VLC 硬件解码（失败由 VLC 回退软件解码）。
    pub hardware_decode: bool,
    /// 是否随当前用户登录自动启动。
    pub auto_start: bool,
    /// 上次使用的音量（0-100）。
    pub volume: i32,
    /// 是否静音。
    pub mute: bool,
    /// 手机把 127.0.0.1/localhost 媒体地址发给电脑时，是否改写为手机的局域网 IP。
    pub rewrite_loopback_url: bool,
    /// 播放结束后的模式（默认「仅播放当前投屏视频」，播完自动收起至托盘待机）。
    pub playback_mode: PlaybackMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device_name: DEFAULT_DEVICE_NAME.to_string(),
            http_port: 39780,
            advertise_interval_secs: 60,
            media_open_timeout_secs: 20,
            stall_timeout_secs: 12,
            reconnect_enabled: true,
            reconnect_max_attempts: 3,
            reconnect_delay_ms: 1200,
            network_caching_ms: 1200,
            hardware_decode: true,
            auto_start: true,
            volume: 80,
            mute: false,
            rewrite_loopback_url: true,
            playback_mode: PlaybackMode::Single,
        }
    }
}

impl Config {
    pub fn load_or_create(path: &Path) -> (Config, bool) {
        let mut cfg = Config::default();
        let mut created = false;
        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(v) => apply_value(&mut cfg, &v),
                Err(e) => {
                    crate::logging::warn(&format!(
                        "配置文件 JSON 无效（{}），已使用默认配置并备份原文件",
                        e
                    ));
                    let backup = path.with_extension("json.invalid");
                    let _ = fs::copy(path, backup);
                    created = true;
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                created = true;
            }
            Err(e) => {
                crate::logging::warn(&format!("读取配置失败：{}，使用默认配置", e));
            }
        }
        if created || !path.exists() {
            cfg.volume = cfg.volume.clamp(0, 100);
            if let Err(e) = cfg.save(path) {
                crate::logging::warn(&format!("写入默认配置失败：{}", e));
            }
        }
        cfg.volume = cfg.volume.clamp(0, 100);
        (cfg, created)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let v = json!({
            "device_name": self.device_name,
            "http_port": self.http_port,
            "advertise_interval_secs": self.advertise_interval_secs,
            "media_open_timeout_secs": self.media_open_timeout_secs,
            "stall_timeout_secs": self.stall_timeout_secs,
            "reconnect_enabled": self.reconnect_enabled,
            "reconnect_max_attempts": self.reconnect_max_attempts,
            "reconnect_delay_ms": self.reconnect_delay_ms,
            "network_caching_ms": self.network_caching_ms,
            "hardware_decode": self.hardware_decode,
            "auto_start": self.auto_start,
            "volume": self.volume,
            "mute": self.mute,
            "rewrite_loopback_url": self.rewrite_loopback_url,
            "playback_mode": self.playback_mode.as_str()
        });
        let text = serde_json::to_string_pretty(&v).unwrap_or_else(|_| "{}".into()) + "\n";
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text.as_bytes())?;
        fs::rename(&tmp, path)
    }
}

fn apply_value(cfg: &mut Config, v: &Value) {
    // 设备名称可自由配置：读取 device_name 并规范化；非法值记录告警并沿用默认值。
    if let Some(raw) = v.get("device_name") {
        match raw.as_str() {
            Some(s) => match normalize_device_name(s) {
                Ok(name) => cfg.device_name = name,
                Err(e) => crate::logging::warn(&format!(
                    "配置中的设备名称无效（{}），已使用默认名称「{}」",
                    e, DEFAULT_DEVICE_NAME
                )),
            },
            None => crate::logging::warn(&format!(
                "配置中的 device_name 不是字符串，已使用默认名称「{}」",
                DEFAULT_DEVICE_NAME
            )),
        }
    }
    if v.get("friendly_name").is_some() {
        crate::logging::warn("配置中的 friendly_name 为旧字段，已忽略；请改用 device_name");
    }
    if let Some(x) = v.get("http_port").and_then(Value::as_u64) {
        if (1024..=65535).contains(&x) {
            cfg.http_port = x as u16;
        }
    }
    if let Some(x) = v.get("advertise_interval_secs").and_then(Value::as_u64) {
        cfg.advertise_interval_secs = x.clamp(10, 600);
    }
    if let Some(x) = v.get("media_open_timeout_secs").and_then(Value::as_u64) {
        cfg.media_open_timeout_secs = x.clamp(5, 120);
    }
    if let Some(x) = v.get("stall_timeout_secs").and_then(Value::as_u64) {
        cfg.stall_timeout_secs = x.clamp(4, 120);
    }
    if let Some(x) = v.get("reconnect_enabled").and_then(Value::as_bool) {
        cfg.reconnect_enabled = x;
    }
    if let Some(x) = v.get("reconnect_max_attempts").and_then(Value::as_u64) {
        cfg.reconnect_max_attempts = x.clamp(0, 20) as u32;
    }
    if let Some(x) = v.get("reconnect_delay_ms").and_then(Value::as_u64) {
        cfg.reconnect_delay_ms = x.clamp(200, 10_000);
    }
    if let Some(x) = v.get("network_caching_ms").and_then(Value::as_u64) {
        cfg.network_caching_ms = x.clamp(200, 8000) as u32;
    }
    if let Some(x) = v.get("hardware_decode").and_then(Value::as_bool) {
        cfg.hardware_decode = x;
    }
    if let Some(x) = v.get("auto_start").and_then(Value::as_bool) {
        cfg.auto_start = x;
    }
    if let Some(x) = v.get("volume").and_then(Value::as_i64) {
        cfg.volume = x.clamp(0, 100) as i32;
    }
    if let Some(x) = v.get("mute").and_then(Value::as_bool) {
        cfg.mute = x;
    }
    if let Some(x) = v.get("rewrite_loopback_url").and_then(Value::as_bool) {
        cfg.rewrite_loopback_url = x;
    }
    if let Some(x) = v.get("playback_mode").and_then(Value::as_str) {
        match PlaybackMode::from_str_lossy(x) {
            Some(m) => cfg.playback_mode = m,
            None => crate::logging::warn(&format!("配置中的 playback_mode 无效（{}），已沿用原值", x)),
        }
    }
}

/// 数据目录：%APPDATA%\YCCastReceiver（可用 --config-dir 覆盖，便于测试/绿色运行）。
pub fn default_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("YCCAST_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join(APP_ID)
}

pub fn config_path_in(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

pub fn log_dir_in(dir: &Path) -> PathBuf {
    dir.join("logs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_name_is_configurable_and_normalized() {
        let mut cfg = Config::default();
        let v = json!({"device_name": "  客厅  电脑 \n", "http_port": 40000});
        apply_value(&mut cfg, &v);
        assert_eq!(cfg.device_name, "客厅 电脑");
        assert_eq!(cfg.http_port, 40000);
    }

    #[test]
    fn invalid_device_name_falls_back_and_keeps_existing() {
        let mut cfg = Config::default();
        apply_value(&mut cfg, &json!({"device_name": "   "}));
        assert_eq!(cfg.device_name, DEFAULT_DEVICE_NAME);
        let too_long = "名".repeat(crate::util::MAX_DEVICE_NAME_CHARS + 1);
        apply_value(&mut cfg, &json!({"device_name": too_long}));
        assert_eq!(cfg.device_name, DEFAULT_DEVICE_NAME);
        apply_value(&mut cfg, &json!({"device_name": "书房盒子"}));
        assert_eq!(cfg.device_name, "书房盒子");
        // 旧字段 friendly_name 不再生效
        apply_value(&mut cfg, &json!({"friendly_name": "ABC"}));
        assert_eq!(cfg.device_name, "书房盒子");
    }

    #[test]
    fn invalid_values_are_clamped() {
        let mut cfg = Config::default();
        apply_value(
            &mut cfg,
            &json!({"http_port": 80, "volume": 999, "stall_timeout_secs": 1, "reconnect_max_attempts": 999}),
        );
        assert_eq!(cfg.http_port, 39780);
        assert_eq!(cfg.volume, 100);
        assert_eq!(cfg.stall_timeout_secs, 4);
        assert_eq!(cfg.reconnect_max_attempts, 20);
    }

    #[test]
    fn defaults_are_autostart_and_single_mode() {
        let cfg = Config::default();
        assert!(cfg.auto_start, "默认应开机自启");
        assert_eq!(cfg.playback_mode, PlaybackMode::Single, "默认应仅播放当前投屏视频");
        // 旧配置缺失 playback_mode 字段时沿用默认（仅播放当前）
        let mut migrated = Config::default();
        apply_value(&mut migrated, &json!({"device_name": "旧配置"}));
        assert_eq!(migrated.playback_mode, PlaybackMode::Single);
        assert!(migrated.auto_start);
        // 显式配置值仍可覆盖
        apply_value(&mut migrated, &json!({"auto_start": false}));
        assert!(!migrated.auto_start);
        apply_value(&mut migrated, &json!({"playback_mode": "loop"}));
        assert_eq!(migrated.playback_mode, PlaybackMode::Loop);
        apply_value(&mut migrated, &json!({"playback_mode": "auto_next"}));
        assert_eq!(migrated.playback_mode, PlaybackMode::AutoNext);
        apply_value(&mut migrated, &json!({"playback_mode": "single"}));
        assert_eq!(migrated.playback_mode, PlaybackMode::Single);
        apply_value(&mut migrated, &json!({"playback_mode": "unknown"}));
        assert_eq!(migrated.playback_mode, PlaybackMode::Single);
    }
}
