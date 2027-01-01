//! 投屏状态机：UPnP 传输状态、UI 阶段、播放子进程生命周期、看门狗与自动重连。
use crate::config::{log_dir_in, Config, PlaybackMode};
use crate::events::{build_avt_event, build_rcs_event, EventManager, EventService};
use crate::license::{LicenseManager, LicenseView};
use crate::util::{
    format_upnp_time, parse_http_url, parse_upnp_time, redact_url, rewrite_loopback_url, url_filename,
    url_host, xml_escape, DEVICE_TYPE, SERVICE_CMS, SERVICE_AVT, SERVICE_RCS, SSDP_ADDR,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Write};
use std::mem::size_of;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JobObjectExtendedLimitInformation,
};

pub const WM_APP_TRAY: u32 = 0x8000 + 1;
pub const WM_APP_STATE: u32 = 0x8000 + 2;
pub const WM_APP_SHOW: u32 = 0x8000 + 3;
pub const WM_APP_ENSURE_RENDER: u32 = 0x8000 + 4;
pub const WM_APP_OPEN_CONFIG: u32 = 0x8000 + 5;
pub const WM_APP_OPEN_LOGS: u32 = 0x8000 + 6;
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// 仅播放当前视频（Single）自然播完后的“防自动连播”保护窗口：
/// 抖音等投屏 App 会在当前视频播完后 1~3 秒内自动下发下一段视频的
/// `Stop → SetAVTransportURI → Play`；窗口内拒绝控制端新一轮投屏请求，
/// 让本次投屏真正结束、主窗口保持收起在托盘（不重新全屏、不播放下一段）。
const SINGLE_END_GUARD: Duration = Duration::from_secs(8);
/// 控制端在片尾附近主动 Stop（与 libVLC 自然结束事件存在竞态）时，同样视为播完并启用保护。
const NEAR_END_MARGIN_MS: i64 = 3000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Connecting,
    Playing,
    Buffering,
    Paused,
    Reconnecting,
    Error,
    Ended,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Connecting => "connecting",
            Phase::Playing => "playing",
            Phase::Buffering => "buffering",
            Phase::Paused => "paused",
            Phase::Reconnecting => "reconnecting",
            Phase::Error => "error",
            Phase::Ended => "ended",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub phase: Phase,
    pub transport: &'static str,
    pub transport_status: &'static str,
    pub detail: String,
    pub uri: String,
    pub uri_meta: String,
    pub title: String,
    pub artist: String,
    pub next_uri: String,
    pub next_meta: String,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub volume: i32,
    pub mute: bool,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub reconnect_attempt: u32,
    pub config: Config,
    pub http_port: u16,
    pub uri_host: String,
    pub render_needed: bool,
    /// 授权/试用状态（到期或失效后 active=false，界面显示授权页并锁定投屏功能）。
    pub license: LicenseView,
}

pub struct UpnpError {
    pub code: u32,
    pub desc: &'static str,
}

impl UpnpError {
    pub fn new(code: u32, desc: &'static str) -> Self {
        Self { code, desc }
    }
}

enum Inner {
    _Unused,
}

struct State {
    cfg: Config,
    transport: &'static str,
    transport_status: &'static str,
    phase: Phase,
    detail: String,
    uri: String,
    uri_meta: String,
    next_uri: String,
    next_meta: String,
    title: String,
    artist: String,
    position_ms: i64,
    duration_ms: i64,
    volume: i32,
    mute: bool,
    error: Option<String>,
    error_code: Option<String>,
    reconnect_attempt: u32,
    reconnect_at: Option<Instant>,
    connect_deadline: Option<Instant>,
    pending_launch: bool,
    pending_resume_ms: i64,
    pending_manual: bool,
    worker_active: bool,
    worker_gen: u64,
    last_progress_at: Instant,
    last_worker_time_ms: i64,
    playing_since: Option<Instant>,
    end_handled: bool,
    /// 仅播放当前模式自然结束后的防自动连播保护截止时间（到点或用户本地操作后解除）。
    single_end_guard_until: Option<Instant>,
    play_mode: String,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    gen: u64,
}

pub struct Controller {
    state: Mutex<State>,
    worker: Mutex<Option<Worker>>,
    pub events: Arc<EventManager>,
    pub hwnd: AtomicIsize,
    pub video_hwnd: AtomicIsize,
    pub shutdown: AtomicBool,
    pub uuid: String,
    pub http_port: u16,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    pub exe_path: PathBuf,
    pub vlc_dir: PathBuf,
    /// 子进程 Job 对象：主进程退出/崩溃时由系统自动终止全部播放子进程，避免孤儿进程留下黑框或占用音频。
    job_handle: isize,
    /// 离线授权与试用管理。
    pub license: Arc<LicenseManager>,
}

/// 创建 KILL_ON_JOB_CLOSE 的匿名 Job 对象；失败返回 0（退化为仅靠显式 kill + stdin EOF 退出）。
fn create_worker_job() -> isize {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return 0;
        }
        job as isize
    }
}

impl Controller {
    pub fn new(cfg: Config, uuid: String, http_port: u16, config_dir: PathBuf, config_path: PathBuf, events: Arc<EventManager>, license: Arc<LicenseManager>) -> Arc<Self> {
        let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("YCCastReceiver.exe"));
        let vlc_dir = resolve_vlc_dir(&exe_path);
        let now = Instant::now();
        let state = State {
            volume: cfg.volume,
            mute: cfg.mute,
            cfg,
            transport: "NO_MEDIA_PRESENT",
            transport_status: "OK",
            phase: Phase::Idle,
            detail: "等待手机投屏".into(),
            uri: String::new(),
            uri_meta: String::new(),
            next_uri: String::new(),
            next_meta: String::new(),
            title: String::new(),
            artist: String::new(),
            position_ms: 0,
            duration_ms: 0,
            error: None,
            error_code: None,
            reconnect_attempt: 0,
            reconnect_at: None,
            connect_deadline: None,
            pending_launch: false,
            pending_resume_ms: 0,
            pending_manual: false,
            worker_active: false,
            worker_gen: 0,
            last_progress_at: now,
            last_worker_time_ms: 0,
            playing_since: None,
            end_handled: false,
            single_end_guard_until: None,
            play_mode: "NORMAL".into(),
        };
        Arc::new(Self {
            state: Mutex::new(state),
            worker: Mutex::new(None),
            events,
            hwnd: AtomicIsize::new(0),
            video_hwnd: AtomicIsize::new(0),
            shutdown: AtomicBool::new(false),
            uuid,
            http_port,
            config_path,
            data_dir: config_dir,
            exe_path,
            vlc_dir,
            job_handle: create_worker_job(),
            license,
        })
    }

    pub fn set_initial_hwnd(&self, hwnd: isize) {
        self.hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub fn set_video_hwnd(&self, hwnd: isize) {
        self.video_hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub fn notify_ui(&self) {
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(h as _, WM_APP_STATE, 0, 0);
            }
        }
    }

    fn request_render(&self) {
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(h as _, WM_APP_ENSURE_RENDER, 0, 0);
            }
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let g = self.state.lock().unwrap();
        let render_needed = matches!(g.phase, Phase::Connecting | Phase::Playing | Phase::Buffering | Phase::Paused | Phase::Reconnecting)
            && !g.uri.is_empty();
        Snapshot {
            phase: g.phase,
            transport: g.transport,
            transport_status: g.transport_status,
            detail: g.detail.clone(),
            uri: g.uri.clone(),
            uri_meta: g.uri_meta.clone(),
            title: g.title.clone(),
            artist: g.artist.clone(),
            next_uri: g.next_uri.clone(),
            next_meta: g.next_meta.clone(),
            position_ms: g.position_ms,
            duration_ms: g.duration_ms,
            volume: g.volume,
            mute: g.mute,
            error: g.error.clone(),
            error_code: g.error_code.clone(),
            reconnect_attempt: g.reconnect_attempt,
            config: g.cfg.clone(),
            http_port: self.http_port,
            uri_host: url_host(&g.uri),
            render_needed,
            license: self.license.view(),
        }
    }

    /// 当前是否处于可用授权状态（试用期内或已授权且未到期）。
    pub fn is_licensed(&self) -> bool {
        self.license.is_active()
    }

    pub fn config(&self) -> Config {
        self.state.lock().unwrap().cfg.clone()
    }

    /// 当前手机投屏列表中显示的设备名称。
    pub fn device_name(&self) -> String {
        self.state.lock().unwrap().cfg.device_name.clone()
    }

    /// 修改设备名称：校验并规范化 → 更新内存配置 → 写入 config.json → 通知界面/托盘立即刷新。
    /// UPnP 设备描述每次请求都读取最新配置，因此无需重启即可对新请求生效。
    pub fn set_device_name(&self, raw: &str) -> Result<String, String> {
        let name = crate::util::normalize_device_name(raw)?;
        let (old, cfg) = {
            let mut g = self.state.lock().unwrap();
            let old = g.cfg.device_name.clone();
            g.cfg.device_name = name.clone();
            (old, g.cfg.clone())
        };
        self.save_config(&cfg);
        if old != name {
            crate::logging::info(&format!("设备名称已更新：「{}」→「{}」", old, name));
        }
        self.notify_ui();
        Ok(name)
    }

    /// 切换播放模式并立即持久化；通知 UI 刷新托盘与侧栏选中态。
    pub fn set_playback_mode(&self, mode: PlaybackMode) {
        let had_guard;
        {
            let mut g = self.state.lock().unwrap();
            had_guard = g.single_end_guard_until.take().is_some();
            if g.cfg.playback_mode == mode {
                if had_guard {
                    crate::log_info!("仅播放当前视频：切换模式，解除结束保护");
                }
                return;
            }
            g.cfg.playback_mode = mode;
        }
        if had_guard {
            crate::log_info!("仅播放当前视频：切换模式，解除结束保护");
        }
        self.persist_current_config();
        crate::log_info!("播放模式已切换为 {}", mode.label());
        self.notify_ui();
    }

    /// 仅播放当前模式自然播完后，本机用户操作（打开主界面 / 点击播放、重试 / 切换模式）时解除防连播保护。
    pub fn clear_single_end_guard(&self) {
        let cleared = {
            let mut g = self.state.lock().unwrap();
            g.single_end_guard_until.take().is_some()
        };
        if cleared {
            crate::log_info!("仅播放当前视频：本机用户操作，解除结束保护");
        }
    }

    /// 当前是否处于“仅播放当前"自然播完后的防自动连播保护期。
    fn single_guard_active(g: &State, now: Instant) -> bool {
        g.cfg.playback_mode == PlaybackMode::Single
            && g.single_end_guard_until.map_or(false, |t| now < t)
    }

    /// 托盘菜单切换布尔配置并持久化；返回 None 表示未知配置键。
    pub fn toggle_config_bool(&self, key: &str) -> Option<bool> {
        let (val, cfg) = {
            let mut g = self.state.lock().unwrap();
            let new_val = match key {
                "reconnect_enabled" => {
                    g.cfg.reconnect_enabled = !g.cfg.reconnect_enabled;
                    g.cfg.reconnect_enabled
                }
                "hardware_decode" => {
                    g.cfg.hardware_decode = !g.cfg.hardware_decode;
                    g.cfg.hardware_decode
                }
                "auto_start" => {
                    g.cfg.auto_start = !g.cfg.auto_start;
                    g.cfg.auto_start
                }
                "rewrite_loopback_url" => {
                    g.cfg.rewrite_loopback_url = !g.cfg.rewrite_loopback_url;
                    g.cfg.rewrite_loopback_url
                }
                _ => return None,
            };
            (new_val, g.cfg.clone())
        };
        self.save_config(&cfg);
        self.notify_ui();
        Some(val)
    }

    fn save_config(&self, cfg: &Config) {
        if let Err(e) = cfg.save(&self.config_path) {
            crate::logging::warn(&format!("保存配置失败：{}", e));
        }
    }

    fn persist_current_config(&self) {
        let cfg = self.state.lock().unwrap().cfg.clone();
        self.save_config(&cfg);
    }

    pub fn emit_avt(&self) {
        let xml = {
            let g = self.state.lock().unwrap();
            let actions = current_actions(g.transport);
            build_avt_event(
                g.transport,
                g.transport_status,
                &g.uri,
                &g.uri_meta,
                &g.title,
                g.duration_ms,
                &g.next_uri,
                &g.next_meta,
                actions,
            )
        };
        self.events.broadcast(EventService::Avt, &xml);
    }

    pub fn emit_rcs(&self) {
        let (v, m) = {
            let g = self.state.lock().unwrap();
            (g.volume, g.mute)
        };
        let xml = build_rcs_event(v, m);
        self.events.broadcast(EventService::Rcs, &xml);
    }

    // ---------------- 播放子进程管理 ----------------

    fn take_worker(&self, graceful: bool) {
        let mut guard = self.worker.lock().unwrap();
        if let Some(w) = guard.take() {
            terminate_worker(w, graceful);
        }
    }

    fn send_cmd(&self, cmd: Value) -> Result<(), String> {
        let mut guard = self.worker.lock().unwrap();
        let w = guard.as_mut().ok_or_else(|| "播放进程不存在".to_string())?;
        let line = serde_json::to_string(&cmd).map_err(|e| e.to_string())?;
        w.stdin.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        w.stdin.write_all(b"\n").map_err(|e| e.to_string())?;
        w.stdin.flush().map_err(|e| e.to_string())
    }

    /// 主窗口线程收到 WM_APP_ENSURE_RENDER 后调用：真正启动/重启播放子进程。
    pub fn launch_pending(&self) {
        let video_hwnd = self.video_hwnd.load(Ordering::SeqCst);
        let job = {
            let mut g = self.state.lock().unwrap();
            if self.shutdown.load(Ordering::SeqCst) || !g.pending_launch {
                return;
            }
            if g.uri.is_empty() || !self.license.is_active() {
                g.pending_launch = false;
                g.phase = Phase::Idle;
                g.detail = "授权已到期，请激活后使用".into();
                return;
            }
            g.pending_launch = false;
            if g.pending_manual {
                g.reconnect_attempt = 0;
                g.pending_manual = false;
            }
            g.worker_gen = g.worker_gen.wrapping_add(1);
            let gen = g.worker_gen;
            let now = Instant::now();
            g.connect_deadline = Some(now + Duration::from_secs(g.cfg.media_open_timeout_secs.max(5)));
            g.last_progress_at = now;
            g.playing_since = None;
            g.end_handled = false;
            g.worker_active = true;
            g.error = None;
            g.error_code = None;
            g.transport_status = "OK";
            g.transport = "TRANSITIONING";
            let is_reconnect = g.reconnect_attempt > 0;
            g.phase = if is_reconnect { Phase::Reconnecting } else { Phase::Connecting };
            g.detail = if is_reconnect {
                format!("正在重新连接（{}/{}）…", g.reconnect_attempt, g.cfg.reconnect_max_attempts)
            } else {
                "正在连接视频…".into()
            };
            (
                gen,
                g.uri.clone(),
                g.pending_resume_ms.max(0),
                g.volume,
                g.mute,
                g.cfg.clone(),
            )
        };
        let (gen, uri, start_ms, volume, mute, cfg) = job;
        // 先清理旧进程（若有）。
        self.take_worker(false);
        if video_hwnd == 0 {
            crate::log_error!("视频宿主窗口尚未创建，无法启动播放");
            self.handle_failure(gen, "WORKER", "视频宿主窗口不可用".into());
            self.emit_avt();
            self.notify_ui();
            return;
        }
        let spawn_result = self.spawn_worker(video_hwnd, gen, &cfg);
        match spawn_result {
            Ok(w) => {
                {
                    let mut guard = self.worker.lock().unwrap();
                    *guard = Some(w);
                }
                crate::log_info!("启动播放进程 gen={} start_ms={} url={}", gen, start_ms, redact_url(&uri));
                let cmd = json!({"cmd":"play","url":uri,"start_ms":start_ms,"volume":volume,"mute":mute});
                if let Err(e) = self.send_cmd(cmd) {
                    crate::log_warn!("发送播放命令失败：{}", e);
                    self.handle_failure(gen, "WORKER", e);
                }
            }
            Err(e) => {
                crate::log_error!("启动播放进程失败：{}", e);
                let mut g = self.state.lock().unwrap();
                if g.worker_gen == gen {
                    g.worker_active = false;
                }
                drop(g);
                self.handle_failure(gen, "WORKER", e);
            }
        }
        self.emit_avt();
        self.notify_ui();
    }

    fn spawn_worker(&self, hwnd: isize, gen: u64, cfg: &Config) -> Result<Worker, String> {
        let mut cmd = Command::new(&self.exe_path);
        cmd.arg("--player-worker")
            .arg("--hwnd")
            .arg(hwnd.to_string())
            .arg("--vlc-dir")
            .arg(&self.vlc_dir)
            .arg("--caching-ms")
            .arg(cfg.network_caching_ms.to_string())
            .arg("--hardware-decode")
            .arg(if cfg.hardware_decode { "1" } else { "0" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd.spawn().map_err(|e| format!("无法启动播放进程：{}", e))?;
        if self.job_handle != 0 {
            let ok = unsafe {
                AssignProcessToJobObject(self.job_handle as HANDLE, child.as_raw_handle() as HANDLE)
            };
            if ok == 0 {
                crate::log_warn!("将播放进程加入 Job 对象失败（错误码 {}），将依赖显式终止", std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
            }
        }
        let stdin = child.stdin.take().ok_or_else(|| "播放进程 stdin 不可用".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "播放进程 stdout 不可用".to_string())?;
        let stderr = child.stderr.take();
        let ctrl_weak = self.self_arc();
        let ctrl = ctrl_weak.ok_or_else(|| "控制器尚未注册".to_string())?;
        thread::Builder::new()
            .name("player-out".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let line = match line {
                        Ok(l) => l,
                        Err(_) => break,
                    };
                    let v: Value = match serde_json::from_str(&line) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    ctrl.on_worker_event(gen, v);
                }
                ctrl.on_worker_eof(gen);
            })
            .map_err(|e| e.to_string())?;
        if let Some(err) = stderr {
            thread::Builder::new()
                .name("player-err".into())
                .spawn(move || {
                    for line in BufReader::new(err).lines().map_while(Result::ok) {
                        if !line.trim().is_empty() {
                            crate::log_warn!("worker: {}", line);
                        }
                    }
                })
                .ok();
        }
        Ok(Worker { child, stdin, gen })
    }

    fn on_worker_event(&self, gen: u64, ev: Value) {
        let kind = ev.get("ev").and_then(Value::as_str).unwrap_or("").to_string();
        match kind.as_str() {
            "playing" => {
                let mut emit = false;
                {
                    let mut g = self.state.lock().unwrap();
                    if gen != g.worker_gen || !g.worker_active {
                        return;
                    }
                    let now = Instant::now();
                    g.phase = Phase::Playing;
                    g.transport = "PLAYING";
                    g.transport_status = "OK";
                    g.detail = "正在投屏".into();
                    g.connect_deadline = None;
                    g.reconnect_at = None;
                    g.error = None;
                    g.error_code = None;
                    g.last_progress_at = now;
                    if g.playing_since.is_none() {
                        g.playing_since = Some(now);
                    }
                    emit = true;
                }
                if emit {
                    self.emit_avt();
                }
                self.notify_ui();
            }
            "paused" => {
                {
                    let mut g = self.state.lock().unwrap();
                    if gen != g.worker_gen {
                        return;
                    }
                    g.phase = Phase::Paused;
                    g.transport = "PAUSED_PLAYBACK";
                    g.transport_status = "OK";
                    g.detail = "已暂停".into();
                    g.playing_since = None;
                }
                self.emit_avt();
                self.notify_ui();
            }
            "buffering" => {
                let cache = ev.get("cache").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let mut g = self.state.lock().unwrap();
                if gen != g.worker_gen || !g.worker_active {
                    return;
                }
                if matches!(g.phase, Phase::Connecting | Phase::Reconnecting | Phase::Buffering | Phase::Playing) {
                    let now = Instant::now();
                    if cache >= 99.0 {
                        if g.transport == "PLAYING" || g.phase == Phase::Buffering {
                            g.phase = Phase::Playing;
                            g.detail = "正在投屏".into();
                            g.last_progress_at = now;
                            if g.playing_since.is_none() {
                                g.playing_since = Some(now);
                            }
                        }
                    } else if g.phase != Phase::Connecting && g.phase != Phase::Reconnecting {
                        g.phase = Phase::Buffering;
                        g.detail = format!("缓冲中（{}%）…", (cache.clamp(0.0, 100.0)).round() as i32);
                    }
                }
            }
            "time" => {
                let ms = ev.get("ms").and_then(Value::as_i64).unwrap_or(-1);
                if ms < 0 {
                    return;
                }
                let mut g = self.state.lock().unwrap();
                if gen != g.worker_gen || !g.worker_active || matches!(g.phase, Phase::Paused | Phase::Reconnecting | Phase::Error) {
                    return;
                }
                let now = Instant::now();
                if (ms - g.last_worker_time_ms).abs() >= 30 {
                    g.last_worker_time_ms = ms;
                    g.last_progress_at = now;
                }
                g.position_ms = ms;
                if g.phase == Phase::Buffering && g.transport == "PLAYING" {
                    g.phase = Phase::Playing;
                    g.detail = "正在投屏".into();
                }
            }
            "length" => {
                let ms = ev.get("ms").and_then(Value::as_i64).unwrap_or(0);
                if ms <= 0 {
                    return;
                }
                let mut emit = false;
                {
                    let mut g = self.state.lock().unwrap();
                    if gen != g.worker_gen {
                        return;
                    }
                    if (g.duration_ms - ms).abs() > 500 {
                        g.duration_ms = ms;
                        emit = true;
                    }
                }
                if emit {
                    self.emit_avt();
                }
            }
            "ended" => self.handle_ended(gen),
            "error" => self.handle_failure(gen, "PLAYBACK", "libVLC 播放错误事件".into()),
            "fatal" => {
                let raw = ev.get("msg").and_then(Value::as_str).unwrap_or("fatal").to_string();
                self.handle_failure(gen, "WORKER", raw);
            }
            "log" => {
                if let Some(m) = ev.get("msg").and_then(Value::as_str) {
                    crate::log_warn!("worker: {}", m);
                }
            }
            _ => {}
        }
    }

    fn on_worker_eof(&self, gen: u64) {
        let active = {
            let g = self.state.lock().unwrap();
            g.worker_gen == gen && g.worker_active
        };
        if active {
            self.handle_failure(gen, "EOF", "播放进程意外退出（stdout EOF）".into());
        }
    }

    fn handle_ended(&self, gen: u64) {
        // 先判断是否为「异常提前结束」：点播流在远离片尾处收到 EndReached，多半是
        // 网络中断/服务端提前断开（例如 VLC 的 http-reconnect 收到 503 后直接结束）。
        // 这种情况不能当作正常播完，应走断线重连并从断点续播。
        let premature = {
            let g = self.state.lock().unwrap();
            if gen != g.worker_gen || !g.worker_active || g.end_handled {
                return;
            }
            if g.duration_ms > 0 && g.position_ms + 1500 < g.duration_ms {
                Some((g.position_ms, g.duration_ms))
            } else {
                None
            }
        };
        if let Some((pos, dur)) = premature {
            self.handle_failure(gen, "STALL", format!("提前结束 pos={}ms dur={}ms", pos, dur));
            return;
        }
        let mode = self.state.lock().unwrap().cfg.playback_mode;
        let mut relaunch = false;
        let mut single_ended = false;
        {
            let mut g = self.state.lock().unwrap();
            if gen != g.worker_gen || !g.worker_active || g.end_handled {
                return;
            }
            g.end_handled = true;
            let next_available = !g.next_uri.is_empty();
            let auto_next = mode == PlaybackMode::AutoNext && next_available;
            if mode == PlaybackMode::Loop || auto_next {
                // 循环当前视频：复用当前 URI；自动下一个：消费控制端预置的 next_uri。
                if auto_next {
                    let next_uri = std::mem::take(&mut g.next_uri);
                    let next_meta = std::mem::take(&mut g.next_meta);
                    let (title, artist) = extract_title(&next_meta, &next_uri);
                    g.uri = next_uri;
                    g.uri_meta = next_meta;
                    g.title = title;
                    g.artist = artist;
                }
                g.position_ms = 0;
                g.duration_ms = 0;
                g.last_worker_time_ms = 0;
                g.reconnect_attempt = 0;
                g.pending_resume_ms = 0;
                g.pending_manual = false;
                g.pending_launch = true;
                g.phase = Phase::Connecting;
                g.transport = "TRANSITIONING";
                g.transport_status = "OK";
                g.detail = if mode == PlaybackMode::Loop { "循环播放当前视频…".into() } else { "正在播放下一项…".into() };
                g.connect_deadline = None;
                relaunch = true;
            } else {
                // 仅播放当前视频，或自动下一个模式下没有下一项：正常结束，UI 自动收起至托盘。
                g.phase = Phase::Ended;
                g.transport = "STOPPED";
                g.transport_status = "OK";
                g.detail = "播放结束".into();
                g.position_ms = g.duration_ms;
                g.playing_since = None;
                g.reconnect_at = None;
                g.connect_deadline = None;
                g.worker_active = false;
                g.pending_launch = false;
                if mode == PlaybackMode::Single {
                    // 防自动连播：抖音等 App 会在播完后立刻自动下发下一段视频的
                    // Stop → SetAVTransportURI → Play；窗口内拒绝并保持收起至托盘。
                    g.single_end_guard_until = Some(Instant::now() + SINGLE_END_GUARD);
                    g.next_uri.clear();
                    g.next_meta.clear();
                    single_ended = true;
                }
            }
        }
        let _ = gen;
        self.take_worker(true);
        self.emit_avt();
        self.notify_ui();
        if single_ended {
            crate::log_info!(
                "仅播放当前视频：当前视频已播完，关闭播放页并收起至托盘；{} 秒内忽略控制端自动连播请求",
                SINGLE_END_GUARD.as_secs()
            );
        }
        if relaunch {
            self.request_render();
        }
    }

    fn handle_failure(&self, gen: u64, kind: &'static str, raw: String) {
        let mut terminate = false;
        let mut emit = false;
        {
            let mut g = self.state.lock().unwrap();
            if gen != g.worker_gen || !g.worker_active {
                return;
            }
            crate::log_warn!("播放失败 kind={} gen={} raw={}", kind, gen, raw);
            g.worker_active = false;
            g.playing_since = None;
            g.connect_deadline = None;
            g.reconnect_at = None;
            g.pending_launch = false;
            terminate = true;
            let can_retry = g.cfg.reconnect_enabled
                && g.reconnect_attempt < g.cfg.reconnect_max_attempts
                && !g.uri.is_empty();
            if can_retry {
                let max = g.cfg.reconnect_max_attempts;
                g.reconnect_attempt += 1;
                let n = g.reconnect_attempt;
                g.phase = Phase::Reconnecting;
                g.transport = "TRANSITIONING";
                g.transport_status = "ERROR_OCCURRED";
                let reason = match kind {
                    "TIMEOUT" => "打开视频超时",
                    "STALL" => "连接中断",
                    "EOF" | "WORKER" => "播放进程中断",
                    _ => "播放异常",
                };
                g.detail = format!("{}，正在重连（{}/{}）…", reason, n, max);
                g.error = None;
                g.error_code = Some(kind.into());
                let resume = if g.duration_ms > 0 {
                    g.position_ms.clamp(0, g.duration_ms.saturating_sub(500))
                } else {
                    0
                };
                g.pending_resume_ms = resume;
                let delay = g.cfg.reconnect_delay_ms.saturating_mul(n as u64);
                g.reconnect_at = Some(Instant::now() + Duration::from_millis(delay.clamp(300, 15_000)));
                emit = true;
            } else {
                let (msg, code) = failure_message(kind, g.reconnect_attempt, g.cfg.reconnect_max_attempts, &g.cfg.device_name);
                g.phase = Phase::Error;
                g.transport = "STOPPED";
                g.transport_status = "ERROR_OCCURRED";
                g.detail = "播放失败".into();
                g.error = Some(msg);
                g.error_code = Some(code.into());
                g.pending_resume_ms = if g.duration_ms > 0 {
                    g.position_ms.clamp(0, g.duration_ms.saturating_sub(500))
                } else {
                    0
                };
                emit = true;
            }
        }
        if terminate {
            self.take_worker(false);
        }
        if emit {
            self.emit_avt();
            self.notify_ui();
        }
    }

    pub fn watchdog_tick(&self) {
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }
        // 授权巡检：跨天/试用到期/授权到期时刷新状态；一旦不可用立即停止播放并通知界面切换到授权页。
        let license_changed = self.license.refresh();
        if !self.license.is_active() {
            let busy = {
                let g = self.state.lock().unwrap();
                g.worker_active
                    || g.pending_launch
                    || matches!(
                        g.phase,
                        Phase::Connecting | Phase::Playing | Phase::Buffering | Phase::Paused | Phase::Reconnecting
                    )
            };
            if busy {
                crate::log_warn!("授权已到期或失效，停止当前播放并锁定投屏功能");
                let _ = self.stop();
            }
        }
        if license_changed {
            self.notify_ui();
        }
        let now = Instant::now();
        let mut failure: Option<(u64, &'static str)> = None;
        let mut wake_launch = false;
        let mut emit = false;
        {
            let mut g = self.state.lock().unwrap();
            let gen = g.worker_gen;
            match g.phase {
                Phase::Reconnecting => {
                    if let Some(at) = g.reconnect_at {
                        if now >= at {
                            g.reconnect_at = None;
                            g.pending_launch = true;
                            g.connect_deadline = None;
                            g.last_progress_at = now;
                            g.detail = format!(
                                "正在重新连接（{}/{}）…",
                                g.reconnect_attempt, g.cfg.reconnect_max_attempts
                            );
                            wake_launch = true;
                            emit = true;
                        }
                    } else if g.worker_active && !g.pending_launch {
                        if let Some(dl) = g.connect_deadline {
                            if now >= dl {
                                failure = Some((gen, "TIMEOUT"));
                            }
                        }
                    }
                }
                Phase::Connecting => {
                    if g.worker_active && !g.pending_launch {
                        if let Some(dl) = g.connect_deadline {
                            if now >= dl {
                                failure = Some((gen, "TIMEOUT"));
                            }
                        }
                    }
                }
                Phase::Playing | Phase::Buffering => {
                    if g.worker_active {
                        if g.phase == Phase::Playing {
                            if let Some(ps) = g.playing_since {
                                if now.duration_since(ps) >= Duration::from_secs(4) && g.reconnect_attempt > 0 {
                                    g.reconnect_attempt = 0;
                                }
                            }
                        }
                        let stall = Duration::from_secs(g.cfg.stall_timeout_secs.max(4));
                        if now.duration_since(g.last_progress_at) >= stall {
                            failure = Some((gen, "STALL"));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some((gen, kind)) = failure {
            self.handle_failure(gen, kind, "watchdog 超时".into());
        }
        if wake_launch {
            if emit {
                self.emit_avt();
            }
            self.notify_ui();
            self.request_render();
        }
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.take_worker(false);
        let mut g = self.state.lock().unwrap();
        g.worker_active = false;
        g.pending_launch = false;
        g.worker_gen = g.worker_gen.wrapping_add(1);
    }

    // ---------------- UPnP AVTransport 动作 ----------------

    pub fn set_uri(&self, uri: &str, meta: &str, client_ip: &str) -> Result<(), UpnpError> {
        let raw = uri.trim();
        if raw.is_empty() {
            return Err(UpnpError::new(716, "Resource not found"));
        }
        {
            let g = self.state.lock().unwrap();
            let now = Instant::now();
            if Self::single_guard_active(&g, now) {
                let left = g
                    .single_end_guard_until
                    .map(|t| t.saturating_duration_since(now).as_secs() + 1)
                    .unwrap_or(0);
                drop(g);
                crate::log_info!(
                    "仅播放当前视频：本次投屏已结束，忽略控制端自动连播请求 host={}（结束保护剩余约 {} 秒）",
                    url_host(raw),
                    left
                );
                return Err(UpnpError::new(701, "Transition not available"));
            }
        }
        let mut final_uri = raw.to_string();
        let mut rewritten = false;
        {
            let g = self.state.lock().unwrap();
            if g.cfg.rewrite_loopback_url {
                if let Some(u) = rewrite_loopback_url(raw, client_ip) {
                    final_uri = u;
                    rewritten = true;
                }
            }
        }
        if parse_http_url(&final_uri).is_none() {
            return Err(UpnpError::new(714, "Illegal MIME-Type"));
        }
        let (title, artist) = extract_title(meta, &final_uri);
        {
            let mut g = self.state.lock().unwrap();
            g.worker_gen = g.worker_gen.wrapping_add(1);
            g.worker_active = false;
            g.phase = Phase::Idle;
            g.transport = "STOPPED";
            g.transport_status = "OK";
            g.detail = "已收到视频，等待播放".into();
            g.uri = final_uri.clone();
            g.uri_meta = meta.to_string();
            g.next_uri.clear();
            g.next_meta.clear();
            g.title = title;
            g.artist = artist;
            g.position_ms = 0;
            g.duration_ms = 0;
            g.error = None;
            g.error_code = None;
            g.reconnect_attempt = 0;
            g.reconnect_at = None;
            g.connect_deadline = None;
            g.pending_launch = false;
            g.pending_resume_ms = 0;
            g.pending_manual = false;
            g.last_worker_time_ms = 0;
            g.last_progress_at = Instant::now();
            g.playing_since = None;
            g.end_handled = false;
        }
        self.take_worker(false);
        crate::log_info!(
            "SetAVTransportURI host={} title={} loopback_rewritten={}",
            url_host(&final_uri),
            crate::util::one_line(&extract_title(meta, &final_uri).0, 60),
            rewritten
        );
        self.emit_avt();
        self.notify_ui();
        Ok(())
    }

    pub fn set_next_uri(&self, uri: &str, meta: &str, client_ip: &str) -> Result<(), UpnpError> {
        let raw = uri.trim();
        {
            let mut g = self.state.lock().unwrap();
            if Self::single_guard_active(&g, Instant::now()) {
                // 保护期内不接收预置下一项，防止控制端借此绕过单次结束。
                g.next_uri.clear();
                g.next_meta.clear();
                drop(g);
                self.emit_avt();
                return Ok(());
            }
        }
        if raw.is_empty() {
            let mut g = self.state.lock().unwrap();
            g.next_uri.clear();
            g.next_meta.clear();
            drop(g);
            self.emit_avt();
            return Ok(());
        }
        let mut final_uri = raw.to_string();
        {
            let g = self.state.lock().unwrap();
            if g.cfg.rewrite_loopback_url {
                if let Some(u) = rewrite_loopback_url(raw, client_ip) {
                    final_uri = u;
                }
            }
        }
        if parse_http_url(&final_uri).is_none() {
            return Err(UpnpError::new(714, "Illegal MIME-Type"));
        }
        {
            let mut g = self.state.lock().unwrap();
            g.next_uri = final_uri;
            g.next_meta = meta.to_string();
        }
        self.emit_avt();
        self.notify_ui();
        Ok(())
    }

    pub fn play(&self) -> Result<(), UpnpError> {
        if !self.license.is_active() {
            return Err(UpnpError::new(705, "Transport is locked"));
        }
        let mut send_resume = false;
        let mut need_launch = false;
        let gen;
        {
            let mut g = self.state.lock().unwrap();
            if g.uri.is_empty() {
                return Err(UpnpError::new(701, "Transition not available"));
            }
            if Self::single_guard_active(&g, Instant::now()) {
                drop(g);
                crate::log_info!("仅播放当前视频：本次投屏已结束，忽略控制端自动播放请求");
                return Err(UpnpError::new(701, "Transition not available"));
            }
            gen = g.worker_gen;
            match g.phase {
                Phase::Playing | Phase::Buffering | Phase::Connecting | Phase::Reconnecting => {
                    return Ok(());
                }
                Phase::Paused if g.transport == "PAUSED_PLAYBACK" => {
                    let now = Instant::now();
                    g.phase = Phase::Playing;
                    g.transport = "PLAYING";
                    g.transport_status = "OK";
                    g.detail = "正在投屏".into();
                    g.last_progress_at = now;
                    g.last_worker_time_ms = g.position_ms;
                    g.playing_since = Some(now);
                    g.reconnect_attempt = 0;
                    send_resume = true;
                }
                Phase::Idle | Phase::Error | Phase::Ended | Phase::Paused => {
                    let is_retry = matches!(g.phase, Phase::Error) || matches!(g.phase, Phase::Paused);
                    g.reconnect_attempt = 0;
                    g.pending_manual = true;
                    g.pending_resume_ms = if is_retry { g.pending_resume_ms.max(0) } else { 0 };
                    g.pending_launch = true;
                    g.phase = Phase::Connecting;
                    g.transport = "TRANSITIONING";
                    g.transport_status = "OK";
                    g.detail = if is_retry { "正在重新播放…".into() } else { "正在连接视频…".into() };
                    g.error = None;
                    g.error_code = None;
                    g.connect_deadline = None;
                    need_launch = true;
                }
            }
        }
        if send_resume {
            if let Err(e) = self.send_cmd(json!({"cmd":"resume"})) {
                self.handle_failure(gen, "WORKER", e);
            }
        }
        if need_launch {
            self.emit_avt();
            self.notify_ui();
            self.request_render();
        } else {
            self.notify_ui();
        }
        Ok(())
    }

    pub fn pause(&self) -> Result<(), UpnpError> {
        let gen;
        {
            let mut g = self.state.lock().unwrap();
            if g.transport == "PAUSED_PLAYBACK" {
                return Ok(());
            }
            if !matches!(g.phase, Phase::Playing | Phase::Buffering) || g.transport != "PLAYING" {
                return Err(UpnpError::new(701, "Transition not available"));
            }
            g.phase = Phase::Paused;
            g.transport = "PAUSED_PLAYBACK";
            g.transport_status = "OK";
            g.detail = "已暂停".into();
            g.playing_since = None;
            g.connect_deadline = None;
            g.reconnect_at = None;
            gen = g.worker_gen;
        }
        if let Err(e) = self.send_cmd(json!({"cmd":"pause"})) {
            self.handle_failure(gen, "WORKER", e);
        }
        self.emit_avt();
        self.notify_ui();
        Ok(())
    }

    pub fn stop(&self) -> Result<(), UpnpError> {
        self.stop_inner(false)
    }

    /// UPnP 控制端（手机投屏 App）发起的 Stop。
    pub fn stop_from_client(&self) -> Result<(), UpnpError> {
        self.stop_inner(true)
    }

    fn stop_inner(&self, from_client: bool) -> Result<(), UpnpError> {
        let mut near_end_armed = false;
        {
            let mut g = self.state.lock().unwrap();
            // 片尾竞态：控制端在视频即将播完时先发 Stop（早于 libVLC 结束事件），
            // 也要按“自然播完”处理，启用防自动连播保护，避免紧接着的自动连播绕过结束逻辑。
            if from_client
                && g.cfg.playback_mode == PlaybackMode::Single
                && matches!(g.phase, Phase::Playing | Phase::Buffering)
                && g.duration_ms > 0
                && g.position_ms + NEAR_END_MARGIN_MS >= g.duration_ms
            {
                g.single_end_guard_until = Some(Instant::now() + SINGLE_END_GUARD);
                g.next_uri.clear();
                g.next_meta.clear();
                near_end_armed = true;
            }
            g.worker_gen = g.worker_gen.wrapping_add(1);
            g.worker_active = false;
            g.phase = Phase::Idle;
            g.transport = if g.uri.is_empty() { "NO_MEDIA_PRESENT" } else { "STOPPED" };
            g.transport_status = "OK";
            g.detail = if g.uri.is_empty() { "等待手机投屏".into() } else { "已停止，可重新播放".into() };
            g.error = None;
            g.error_code = None;
            g.reconnect_attempt = 0;
            g.reconnect_at = None;
            g.connect_deadline = None;
            g.pending_launch = false;
            g.pending_resume_ms = 0;
            g.pending_manual = false;
            g.position_ms = 0;
            g.duration_ms = 0;
            g.last_worker_time_ms = 0;
            g.playing_since = None;
            g.end_handled = false;
        }
        self.take_worker(true);
        crate::log_info!("Stop");
        if near_end_armed {
            crate::log_info!(
                "仅播放当前视频：控制端在片尾停止（视为播完），关闭播放页并收起至托盘；{} 秒内忽略控制端自动连播请求",
                SINGLE_END_GUARD.as_secs()
            );
        }
        self.emit_avt();
        self.notify_ui();
        Ok(())
    }

    pub fn seek(&self, unit: &str, target: &str) -> Result<(), UpnpError> {
        let unit_up = unit.trim().to_ascii_uppercase();
        if unit_up != "REL_TIME" && unit_up != "ABS_TIME" {
            return Err(UpnpError::new(710, "Seek mode not supported"));
        }
        let target_ms = parse_upnp_time(target).ok_or_else(|| UpnpError::new(711, "Illegal seek target"))?;
        let gen;
        let clamped;
        {
            let mut g = self.state.lock().unwrap();
            if g.duration_ms <= 0 || !matches!(g.phase, Phase::Playing | Phase::Paused | Phase::Buffering) {
                return Err(UpnpError::new(701, "Transition not available"));
            }
            if !g.worker_active {
                return Err(UpnpError::new(701, "Transition not available"));
            }
            clamped = target_ms.clamp(0, (g.duration_ms - 250).max(0));
            g.position_ms = clamped;
            g.last_worker_time_ms = clamped;
            g.last_progress_at = Instant::now();
            gen = g.worker_gen;
        }
        if let Err(e) = self.send_cmd(json!({"cmd":"seek","ms":clamped})) {
            self.handle_failure(gen, "WORKER", e);
        }
        self.notify_ui();
        Ok(())
    }

    pub fn next_track(&self) -> Result<(), UpnpError> {
        {
            let mut g = self.state.lock().unwrap();
            if Self::single_guard_active(&g, Instant::now()) {
                return Err(UpnpError::new(701, "Transition not available"));
            }
            if g.next_uri.is_empty() {
                return Err(UpnpError::new(711, "Illegal seek target"));
            }
            let next_uri = std::mem::take(&mut g.next_uri);
            let next_meta = std::mem::take(&mut g.next_meta);
            let (title, artist) = extract_title(&next_meta, &next_uri);
            g.worker_gen = g.worker_gen.wrapping_add(1);
            g.uri = next_uri;
            g.uri_meta = next_meta;
            g.title = title;
            g.artist = artist;
            g.position_ms = 0;
            g.duration_ms = 0;
            g.last_worker_time_ms = 0;
            g.reconnect_attempt = 0;
            g.pending_manual = true;
            g.pending_resume_ms = 0;
            g.pending_launch = true;
            g.phase = Phase::Connecting;
            g.transport = "TRANSITIONING";
            g.transport_status = "OK";
            g.detail = "正在播放下一项…".into();
            g.error = None;
            g.connect_deadline = None;
            g.playing_since = None;
            g.end_handled = false;
        }
        self.emit_avt();
        self.notify_ui();
        self.request_render();
        Ok(())
    }

    pub fn set_play_mode(&self, mode: &str) -> Result<(), UpnpError> {
        let m = mode.trim().to_ascii_uppercase();
        if m != "NORMAL" {
            return Err(UpnpError::new(712, "Play mode not supported"));
        }
        self.state.lock().unwrap().play_mode = m;
        self.emit_avt();
        Ok(())
    }

    // ---------------- RenderingControl / UI 动作 ----------------

    pub fn set_volume(&self, volume: i32, persist: bool) {
        let v = volume.clamp(0, 100);
        {
            let mut g = self.state.lock().unwrap();
            g.volume = v;
            g.cfg.volume = v;
            if v > 0 && g.mute {
                // 调大音量时保持静音状态不变；仅记录数值。
            }
        }
        if self.worker.lock().unwrap().is_some() {
            let _ = self.send_cmd(json!({"cmd":"volume","volume":v}));
        }
        if persist {
            self.persist_current_config();
        }
        self.emit_rcs();
        self.notify_ui();
    }

    pub fn set_mute(&self, mute: bool, persist: bool) {
        {
            let mut g = self.state.lock().unwrap();
            g.mute = mute;
            g.cfg.mute = mute;
        }
        if self.worker.lock().unwrap().is_some() {
            let _ = self.send_cmd(json!({"cmd":"mute","mute":mute}));
        }
        if persist {
            self.persist_current_config();
        }
        self.emit_rcs();
        self.notify_ui();
    }

    pub fn toggle_mute(&self) {
        let m = !self.state.lock().unwrap().mute;
        self.set_mute(m, true);
    }

    /// 界面主按钮：播放/暂停切换；停止/错误/结束后再次点击会从头或断点重试。
    pub fn ui_play_pause(&self) {
        let phase = self.state.lock().unwrap().phase;
        match phase {
            Phase::Playing | Phase::Buffering => {
                let _ = self.pause();
            }
            _ => {
                if self.state.lock().unwrap().uri.is_empty() {
                    return;
                }
                // 本机界面主动重播：解除单次结束保护。
                self.clear_single_end_guard();
                let _ = self.play();
            }
        }
    }

    pub fn ui_stop(&self) {
        let _ = self.stop();
    }

    pub fn ui_retry(&self) {
        if self.state.lock().unwrap().uri.is_empty() {
            return;
        }
        self.clear_single_end_guard();
        let _ = self.play();
    }

    pub fn ui_set_volume_preview(&self, volume: i32) {
        self.set_volume(volume, false);
    }

    pub fn ui_commit_volume(&self) {
        self.persist_current_config();
    }

    pub fn ui_seek_to(&self, ms: i64) {
        let _ = self.seek("REL_TIME", &format!("{:.3}", ms.max(0) as f64 / 1000.0));
    }

    /// 托盘"打开配置文件夹/日志"由主窗口调用；这里仅暴露路径辅助。
    pub fn log_dir(&self) -> PathBuf {
        log_dir_in(&self.data_dir)
    }
}

// 用一个全局弱引用让子进程读取线程能回调控制器；在 main 中注册。
static SELF_REF: std::sync::OnceLock<std::sync::Weak<Controller>> = std::sync::OnceLock::new();

pub fn register_controller(ctrl: &Arc<Controller>) {
    let _ = SELF_REF.set(Arc::downgrade(ctrl));
}

impl Controller {
    fn self_arc(&self) -> Option<Arc<Controller>> {
        SELF_REF.get().and_then(|w| w.upgrade())
    }
}

fn terminate_worker(mut w: Worker, graceful: bool) {
    if graceful {
        let _ = w.stdin.write_all(b"{\"cmd\":\"quit\"}\n");
        let _ = w.stdin.flush();
        for _ in 0..18 {
            match w.child.try_wait() {
                Ok(Some(_)) => {
                    let _ = w.gen;
                    return;
                }
                _ => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
    let _ = w.child.kill();
    let _ = w.child.wait();
    let _ = w.gen;
}

fn current_actions(transport: &str) -> &'static str {
    match transport {
        "PLAYING" => "Pause,Stop,Seek,Next,SetAVTransportURI",
        "PAUSED_PLAYBACK" => "Play,Stop,Seek,Next",
        "TRANSITIONING" => "Stop,SetAVTransportURI",
        "STOPPED" => "Play,Stop,Seek,Next",
        _ => "SetAVTransportURI",
    }
}

fn failure_message(kind: &str, attempts: u32, max: u32, device_name: &str) -> (String, &'static str) {
    match kind {
        "TIMEOUT" => (
            format!(
                "打开视频超时{}。请确认手机与电脑在同一 Wi-Fi，且该视频能在手机上正常播放，然后点击“重试”。",
                if max > 0 && attempts > 0 { format!("（已自动重试 {} 次）", attempts) } else { String::new() }
            ),
            "TIMEOUT",
        ),
        "STALL" => (
            format!(
                "视频加载中断，自动重连未成功。请检查网络后点击“重试”，或在手机上重新选择“{}”投屏。",
                device_name
            ),
            "STALL",
        ),
        "EOF" | "WORKER" => (
            "播放进程异常退出。请点击“重试”；若仍失败，请重新安装本软件或查看日志。".into(),
            "WORKER",
        ),
        _ => (
            format!(
                "无法播放这个视频。可能是视频链接已失效、需要会员登录，或格式/DRM 保护不受支持。请在手机上重新选择“{}”；若仍失败，可切换清晰度或更换视频。",
                device_name
            ),
            "PLAYBACK",
        ),
    }
}

fn extract_title(meta: &str, uri: &str) -> (String, String) {
    let mut title = String::new();
    let mut artist = String::new();
    if !meta.trim().is_empty() {
        if let Ok(doc) = roxmltree::Document::parse(meta) {
            for n in doc.descendants() {
                if !n.is_element() {
                    continue;
                }
                let name = n.tag_name().name().to_ascii_lowercase();
                let text = n.text().unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                if title.is_empty() && name == "title" {
                    title = text.to_string();
                } else if artist.is_empty() && (name == "artist" || name == "creator") {
                    artist = text.to_string();
                }
            }
        }
    }
    if title.is_empty() {
        let fname = url_filename(uri);
        if !fname.is_empty() && fname != "/" && fname.len() <= 120 {
            title = fname;
        }
    }
    if title.is_empty() {
        title = "手机投屏视频".into();
    }
    (crate::util::truncate_chars(&title, 120), crate::util::truncate_chars(&artist, 80))
}

/// 查找随包 VLC 目录：优先环境变量 YCCAST_VLC_DIR，其次 exe 同级 vlc、开发目录 vendor/vlc、缓存目录。
pub fn resolve_vlc_dir(exe: &Path) -> PathBuf {
    if let Ok(dir) = std::env::var("YCCAST_VLC_DIR") {
        let p = PathBuf::from(dir);
        if p.join("libvlc.dll").is_file() {
            return p;
        }
    }
    let exe_dir = exe.parent().unwrap_or(Path::new("."));
    let mut candidates = vec![
        exe_dir.join("vlc"),
        exe_dir.join("vendor").join("vlc"),
        exe_dir.join("..").join("vendor").join("vlc"),
        exe_dir.join("..").join("..").join("vendor").join("vlc"),
    ];
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("vendor").join("vlc"));
    }
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        candidates.push(PathBuf::from(manifest).join("vendor").join("vlc"));
    }
    for c in &candidates {
        if c.join("libvlc.dll").is_file() {
            // 不做 canonicalize：Windows 会返回 \\?\ 扩展长度前缀，
            // 该前缀传给 VLC_PLUGIN_PATH / SetDllDirectoryW 会导致插件扫描失败。
            return c.clone();
        }
    }
    exe_dir.join("vlc")
}

// 屏蔽未使用告警/结构占位。
#[allow(dead_code)]
fn _keep(_: Inner, _: HashMap<String, String>, _: &str, _: &str, _: &str, _: &str) {
    let _ = (format_upnp_time(0), xml_escape(""), DEVICE_TYPE, SERVICE_AVT, SERVICE_RCS, SERVICE_CMS, SSDP_ADDR);
}
