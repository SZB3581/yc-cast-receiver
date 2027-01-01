//! 原生 Win32 托盘程序：启动隐藏、单实例、托盘菜单、自绘主窗口与输入处理。
use crate::autostart;
use crate::config::PlaybackMode;
use crate::controller::{
    Controller, Phase, Snapshot, WM_APP_ENSURE_RENDER, WM_APP_OPEN_CONFIG, WM_APP_OPEN_LOGS, WM_APP_SHOW, WM_APP_STATE,
    WM_APP_TRAY,
};
use crate::license::{LicenseManager, SUPPORT_EMAIL, SUPPORT_PROVIDER};
use crate::util::{one_line, APP_NAME, DEFAULT_DEVICE_NAME, MAX_DEVICE_NAME_CHARS};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetDC,
    GetDeviceCaps, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, PAINTSTRUCT, RedrawWindow, ReleaseDC,
    ScreenToClient, SelectObject, UpdateWindow, ValidateRect, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, HDC, HGDIOBJ, LOGPIXELSX, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    OUT_DEFAULT_PRECIS, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{EM_SETSEL, EM_SETLIMITTEXT, WM_MOUSELEAVE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, VK_ESCAPE, VK_F11, VK_SPACE,
    TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const MAIN_CLASS: &str = "YCCastReceiverMain";
pub const VIDEO_CLASS: &str = "YCCastVideoHost";
pub const OVERLAY_CLASS: &str = "YCCastOverlayBar";
pub const PAUSE_CLASS: &str = "YCCastPauseOverlay";

static GLOBAL: OnceLock<Arc<Runtime>> = OnceLock::new();
static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static HWND_VIDEO: AtomicIsize = AtomicIsize::new(0);
static HWND_OVERLAY: AtomicIsize = AtomicIsize::new(0);
static HWND_PAUSE: AtomicIsize = AtomicIsize::new(0);
/// 授权对话框本次是否激活成功（用于关闭后弹成功气泡）。
static LICENSE_DIALOG_ACTIVATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 全屏时鼠标停止移动多久后自动隐藏底部控制栏（毫秒）。
const FS_IDLE_HIDE_MS: u64 = 3000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HitId {
    None,
    Play,
    Stop,
    Mute,
    Full,
    Retry,
    Progress,
    Volume,
    Rename,
    ModeSingle,
    ModeLoop,
    ModeAutoNext,
    CopyInfo,
    Activate,
    /// 顶栏授权徽标（试用剩余天数 / 已授权有效期）：点击弹出「本机信息与授权」。
    LicenseBadge,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragKind {
    Progress,
    Volume,
}

pub struct Ui {
    pub fonts: HashMap<(i32, i32), usize>,
    pub hover: HitId,
    pub drag: Option<DragKind>,
    pub drag_progress_ms: Option<i64>,
    pub drag_volume: Option<i32>,
    pub tray_icon: isize,
    pub app_icon: isize,
    pub tray_added: bool,
    pub tray_tip: String,
    pub user_visible: bool,
    pub ghost: bool,
    pub fullscreen: bool,
    pub fs_controls_visible: bool,
    pub fs_last_move: Instant,
    pub fs_cursor: (i32, i32),
    pub fs_from_hidden: bool,
    pub fs_auto_done: bool,
    pub overlay_shown: bool,
    pub overlay_sig: String,
    pub saved_rect: RECT,
    pub saved_style: isize,
    pub saved_exstyle: isize,
    pub onscreen_rect: RECT,
    pub has_onscreen_pos: bool,
    pub last_sig: String,
    pub last_phase: Phase,
    pub video_shown: bool,
    pub pause_shown: bool,
    pub pause_sig: String,
    pub dpi_scale: f32,
    pub last_render_needed: bool,
    pub last_title: String,
    /// 上一轮授权是否可用：用于检测运行中到期/失效并自动切到授权页。
    pub last_license_active: bool,
    /// 「一键复制」后的反馈显示截止时间。
    pub copied_until: Option<Instant>,
    /// 到期过渡提示气泡本轮只弹一次。
    pub license_balloon_shown: bool,
    /// 顶栏授权徽标的命中矩形（由 paint_header 在绘制时写入；失效/全屏时为零矩形）。
    pub badge_hit: RECT,
}

// 仅主线程访问；Mutex 用于从全局安全取得。
unsafe impl Send for Ui {}

pub struct Runtime {
    pub ctrl: Arc<Controller>,
    pub ui: Mutex<Ui>,
    pub data_dir: PathBuf,
    pub exe_path: PathBuf,
    pub show_on_start: bool,
    pub first_run: bool,
    pub local_ip: String,
    pub taskbar_created_msg: u32,
    pub license: Arc<LicenseManager>,
}

impl Runtime {
    pub fn new(
        ctrl: Arc<Controller>,
        data_dir: PathBuf,
        show_on_start: bool,
        first_run: bool,
        local_ip: String,
        license: Arc<LicenseManager>,
    ) -> Arc<Self> {
        let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("YCCastReceiver.exe"));
        let license_active = license.is_active();
        let dpi = screen_dpi();
        let scale = (dpi as f32 / 96.0).clamp(0.85, 1.6);
        let rect = compute_initial_rect(scale);
        Arc::new(Self {
            ctrl,
            ui: Mutex::new(Ui {
                fonts: HashMap::new(),
                hover: HitId::None,
                drag: None,
                drag_progress_ms: None,
                drag_volume: None,
                tray_icon: 0,
                app_icon: 0,
                tray_added: false,
                tray_tip: String::new(),
                user_visible: false,
                ghost: false,
                fullscreen: false,
                fs_controls_visible: false,
                fs_last_move: Instant::now(),
                fs_cursor: (0, 0),
                fs_from_hidden: false,
                fs_auto_done: false,
                overlay_shown: false,
                overlay_sig: String::new(),
                saved_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                saved_style: 0,
                saved_exstyle: 0,
                onscreen_rect: rect,
                has_onscreen_pos: true,
                last_sig: String::new(),
                last_phase: Phase::Idle,
                video_shown: false,
                pause_shown: false,
                pause_sig: String::new(),
                dpi_scale: scale,
                last_render_needed: false,
                last_title: String::new(),
                last_license_active: license_active,
                copied_until: None,
                license_balloon_shown: false,
                badge_hit: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            }),
            data_dir,
            exe_path,
            show_on_start,
            first_run,
            local_ip,
            taskbar_created_msg: 0,
            license,
        })
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn copy_wide(dst: &mut [u16], s: &str) {
    for v in dst.iter_mut() {
        *v = 0;
    }
    let codes: Vec<u16> = s.encode_utf16().take(dst.len().saturating_sub(1)).collect();
    dst[..codes.len()].copy_from_slice(&codes);
}

fn screen_dpi() -> i32 {
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        let dpi = if hdc.is_null() { 96 } else { GetDeviceCaps(hdc, LOGPIXELSX as i32) };
        if !hdc.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc);
        }
        if dpi <= 0 { 96 } else { dpi }
    }
}

fn work_area() -> RECT {
    let mut r = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut c_void, 0);
    }
    r
}

fn compute_initial_rect(scale: f32) -> RECT {
    let work = work_area();
    let ww = work.right - work.left;
    let wh = work.bottom - work.top;
    let w = ((1120.0 * scale) as i32).min(ww - 16).max(820);
    let h = ((690.0 * scale) as i32).min(wh - 16).max(560);
    let x = work.left + (ww - w) / 2;
    let y = work.top + (wh - h) / 2;
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

fn asset_path(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mut candidates = vec![
        dir.join("assets").join(name),
        dir.join("..").join("assets").join(name),
        dir.join("..").join("..").join("assets").join(name),
    ];
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        candidates.push(PathBuf::from(manifest).join("assets").join(name));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn load_icon_file(size: i32) -> isize {
    if let Some(p) = asset_path("app.ico") {
        let w = wide(&p.to_string_lossy());
        unsafe {
            let h = LoadImageW(std::ptr::null_mut(), w.as_ptr(), IMAGE_ICON, size, size, LR_LOADFROMFILE);
            if !h.is_null() {
                return h as isize;
            }
        }
    }
    0
}

pub fn global_runtime() -> Option<Arc<Runtime>> {
    GLOBAL.get().cloned()
}

pub fn run<F>(rt: Arc<Runtime>, on_ready: F) -> Result<(), String>
where
    F: FnOnce() + 'static,
{
    let _ = GLOBAL.set(rt.clone());
    unsafe {
        create_windows(&rt)?;
    }
    let hwnd = main_hwnd();
    if hwnd.is_null() {
        return Err("主窗口创建失败".into());
    }
    rt.ctrl.set_initial_hwnd(hwnd as isize);
    rt.ctrl.set_video_hwnd(video_hwnd() as isize);
    {
        let mut ui = rt.ui.lock().unwrap();
        unsafe {
            add_tray(hwnd, &rt, &mut ui);
            SetTimer(hwnd, 1, 200, None);
        }
    }
    // 窗口句柄、托盘已就绪，再启动 HTTP/SSDP 服务，避免首条投屏请求早于 HWND 初始化。
    on_ready();
    {
        let mut ui = rt.ui.lock().unwrap();
        unsafe {
            // 授权不可用（试用到期/授权到期/授权失效）时启动即显示授权提示页；正常时按 --show 决定是否显示。
            if rt.show_on_start || !rt.license.is_active() {
                show_ui_locked(hwnd, &mut ui, &rt);
            }
            if rt.first_run && rt.license.is_active() {
                let info = format!("已后台运行。手机投屏列表中选择「{}」", rt.ctrl.device_name());
                balloon_locked(hwnd, &mut ui, &format!("{} 已就绪", APP_NAME), &info, true);
            }
        }
    }
    unsafe {
        tick(hwnd, &rt);
    }
    crate::log_info!("窗口与托盘已初始化：hidden={}", !rt.show_on_start);
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

unsafe fn create_windows(rt: &Arc<Runtime>) -> Result<(), String> {
    let hinst = GetModuleHandleW(std::ptr::null());
    let app_icon = load_icon_file(48);
    let small_icon = load_icon_file(16);
    let cursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
    let cls_name = wide(MAIN_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: app_icon as HICON,
        hCursor: cursor,
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: cls_name.as_ptr(),
        hIconSm: small_icon as HICON,
    };
    let atom = RegisterClassExW(&wc);
    if atom == 0 {
        let err = GetLastError();
        if err != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!("RegisterClassExW 失败：{}", err));
        }
    }
    // 视频宿主子窗口类（背景纯黑）。
    let vcls = wide(VIDEO_CLASS);
    let black = CreateSolidBrush(0);
    let vwc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(DefWindowProcW),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: cursor,
        hbrBackground: black,
        lpszMenuName: std::ptr::null(),
        lpszClassName: vcls.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let _ = RegisterClassExW(&vwc);

    // 全屏底部控制栏覆盖层：作为子窗口叠在视频宿主之上，仅在鼠标活动时显示。
    let ocls = wide(OVERLAY_CLASS);
    let owc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(overlay_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: cursor,
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: ocls.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let _ = RegisterClassExW(&owc);

    // 暂停中央虚化播放按钮覆盖层：分层子窗口，仅在暂停态显示，位于视频与控制栏覆盖层之上。
    let pcls = wide(PAUSE_CLASS);
    let pwc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(pause_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: cursor,
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: pcls.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    if RegisterClassExW(&pwc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        crate::log_warn!("暂停覆盖层窗口类注册失败：{}", GetLastError());
    }

    let rect = compute_initial_rect(rt.ui.lock().unwrap().dpi_scale);
    let title_text = format!("{} — {}", APP_NAME, rt.ctrl.device_name());
    let title = wide(&title_text);
    let hwnd = CreateWindowExW(
        WS_EX_APPWINDOW,
        cls_name.as_ptr(),
        title.as_ptr(),
        WS_OVERLAPPEDWINDOW,
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return Err(format!("CreateWindowExW 失败：{}", GetLastError()));
    }
    HWND_MAIN.store(hwnd as isize, Ordering::SeqCst);
    if small_icon != 0 {
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small_icon as LPARAM);
    }
    if app_icon != 0 {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, app_icon as LPARAM);
    }
    let vhost = CreateWindowExW(
        0,
        vcls.as_ptr(),
        wide("video").as_ptr(),
        WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
        0,
        0,
        16,
        16,
        hwnd,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if vhost.is_null() {
        return Err(format!("视频宿主窗口创建失败：{}", GetLastError()));
    }
    HWND_VIDEO.store(vhost as isize, Ordering::SeqCst);
    // 覆盖层在视频宿主之后创建，初始隐藏，保证 z 序在视频之上。
    let overlay = CreateWindowExW(
        0,
        ocls.as_ptr(),
        wide("overlay").as_ptr(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        16,
        16,
        hwnd,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if !overlay.is_null() {
        HWND_OVERLAY.store(overlay as isize, Ordering::SeqCst);
    }
    // 注意：Windows 10 1607 等旧版本不支持 WS_EX_LAYERED 子窗口（CreateWindowEx 返回 0），
    // 因此暂停覆盖层采用「归属主窗口的顶层分层弹窗」：始终浮于主窗口之上、不进任务栏、不抢焦点。
    let pause = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        pcls.as_ptr(),
        wide("pause").as_ptr(),
        WS_POPUP,
        0,
        0,
        16,
        16,
        hwnd,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if !pause.is_null() {
        HWND_PAUSE.store(pause as isize, Ordering::SeqCst);
    } else {
        crate::log_warn!("暂停覆盖层窗口创建失败：{}", GetLastError());
    }
    {
        let mut ui = rt.ui.lock().unwrap();
        ui.app_icon = app_icon;
        ui.tray_icon = load_icon_file(32);
        ui.last_title = title_text;
    }
    Ok(())
}

pub fn main_hwnd() -> HWND {
    HWND_MAIN.load(Ordering::SeqCst) as HWND
}

pub fn video_hwnd() -> HWND {
    HWND_VIDEO.load(Ordering::SeqCst) as HWND
}

pub fn overlay_hwnd() -> HWND {
    HWND_OVERLAY.load(Ordering::SeqCst) as HWND
}

pub fn pause_hwnd() -> HWND {
    HWND_PAUSE.load(Ordering::SeqCst) as HWND
}

unsafe fn add_tray(hwnd: HWND, rt: &Arc<Runtime>, ui: &mut Ui) {
    ui.tray_tip = make_tray_tip(&rt.ctrl.snapshot());
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = if ui.tray_icon != 0 { ui.tray_icon as HICON } else { ui.app_icon as HICON };
    copy_wide(&mut nid.szTip, &ui.tray_tip);
    if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
        ui.tray_added = true;
    } else {
        ui.tray_added = false;
        crate::log_warn!("Shell_NotifyIconW(NIM_ADD) 失败：{}", GetLastError());
    }
}

unsafe fn update_tray_tip(hwnd: HWND, ui: &mut Ui, tip: &str) {
    if !ui.tray_added || ui.tray_tip == tip {
        return;
    }
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_TIP;
    copy_wide(&mut nid.szTip, tip);
    if Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 {
        ui.tray_tip = tip.to_string();
    }
}

unsafe fn balloon_locked(hwnd: HWND, ui: &mut Ui, title: &str, info: &str, respect_quiet: bool) {
    if !ui.tray_added {
        return;
    }
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    copy_wide(&mut nid.szInfoTitle, title);
    copy_wide(&mut nid.szInfo, info);
    nid.dwInfoFlags = NIIF_INFO | if respect_quiet { NIIF_RESPECT_QUIET_TIME } else { 0 };
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray(hwnd: HWND, ui: &mut Ui) {
    if ui.tray_added {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        ui.tray_added = false;
    }
}

pub fn make_tray_tip(s: &Snapshot) -> String {
    let dn = s.config.device_name.as_str();
    if !s.license.active {
        return one_line(&format!("{} · {}，点击激活", dn, s.license.badge_text()), 120);
    }
    let base = match s.phase {
        Phase::Idle => {
            if s.uri.is_empty() {
                format!("{} · 等待手机投屏", dn)
            } else {
                format!("{} · 已停止，等待播放", dn)
            }
        }
        Phase::Connecting => format!("{} · {}", dn, s.detail),
        Phase::Playing => format!("{} · 正在投屏：{}", dn, s.title),
        Phase::Buffering => format!("{} · {}", dn, s.detail),
        Phase::Paused => format!("{} · 已暂停：{}", dn, s.title),
        Phase::Reconnecting => format!("{} · {}", dn, s.detail),
        Phase::Error => format!("{} · 播放遇到问题，点击托盘图标查看", dn),
        Phase::Ended => format!("{} · 播放结束", dn),
    };
    one_line(&base, 120)
}

fn phase_label(s: &Snapshot) -> &'static str {
    match s.phase {
        Phase::Idle => {
            if s.uri.is_empty() { "等待连接" } else { "已停止" }
        }
        Phase::Connecting => "正在连接",
        Phase::Playing => "正在投屏",
        Phase::Buffering => "缓冲中",
        Phase::Paused => "已暂停",
        Phase::Reconnecting => "重连中",
        Phase::Error => "播放失败",
        Phase::Ended => "播放结束",
    }
}

fn snapshot_sig(s: &Snapshot, ui: &Ui) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        s.phase.as_str(),
        s.transport,
        s.detail,
        s.position_ms / 1000,
        s.duration_ms / 1000,
        s.title,
        s.error.as_deref().unwrap_or(""),
        s.volume,
        s.mute as u8,
        s.config.device_name,
        s.config.reconnect_enabled as u8,
        s.config.hardware_decode as u8,
        s.config.playback_mode.as_str(),
        ui.fullscreen as u8,
        ui.fs_controls_visible as u8,
        ui.hover as u8,
        ui.drag.is_some() as u8,
        ui.pause_shown as u8,
        s.license.active as u8,
        s.license.state.as_str(),
        s.license.days_left,
        s.license.reason,
        s.license.machine_code,
        ui.copied_until.is_some() as u8
    )
}

pub fn seekable(s: &Snapshot) -> bool {
    s.duration_ms > 0 && matches!(s.phase, Phase::Playing | Phase::Paused | Phase::Buffering)
}

// ---------------- 显示/托盘/全屏 ----------------

unsafe fn ghost_show_locked(hwnd: HWND, ui: &mut Ui) {
    if ui.user_visible {
        return;
    }
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let new_ex = (ex & !(WS_EX_APPWINDOW as isize)) | (WS_EX_TOOLWINDOW as isize);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
    let r = ui.onscreen_rect;
    SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        -32000,
        -32000,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
    );
    ui.ghost = true;
}

unsafe fn show_ui_locked(hwnd: HWND, ui: &mut Ui, rt: &Arc<Runtime>) {
    // 用户主动打开主界面：解除「仅播放当前视频」播完后的防自动连播保护，允许随后重新投屏。
    rt.ctrl.clear_single_end_guard();
    if ui.user_visible {
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        return;
    }
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let new_ex = (ex & !(WS_EX_TOOLWINDOW as isize)) | (WS_EX_APPWINDOW as isize);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
    let r = ui.onscreen_rect;
    ui.user_visible = true;
    ui.ghost = false;
    SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
    );
    ShowWindow(hwnd, SW_SHOWNORMAL);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    ui.last_sig.clear();
    InvalidateRect(hwnd, std::ptr::null(), 0);
    let _ = rt;
}

unsafe fn current_cursor_pos() -> (i32, i32) {
    let mut pt: POINT = std::mem::zeroed();
    let _ = GetCursorPos(&mut pt);
    (pt.x, pt.y)
}

unsafe fn invalidate_overlay() {
    let ov = overlay_hwnd();
    if !ov.is_null() {
        InvalidateRect(ov, std::ptr::null(), 0);
    }
}

fn show_fs_controls_locked(ui: &mut Ui) {
    if !ui.fs_controls_visible {
        ui.fs_controls_visible = true;
        ui.hover = HitId::None;
        ui.overlay_sig.clear();
        ui.last_sig.clear();
    }
    ui.fs_last_move = Instant::now();
}

/// 全屏态：仅在窗口内检测到鼠标移动时显示底部控制栏，停止移动一段时间后自动隐藏。
unsafe fn update_fs_controls_locked(hwnd: HWND, ui: &mut Ui) {
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut wr);
    let inside = pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
    let moved = pt.x != ui.fs_cursor.0 || pt.y != ui.fs_cursor.1;
    if moved {
        ui.fs_cursor = (pt.x, pt.y);
        if inside && ui.drag.is_none() && !ui.fs_controls_visible {
            show_fs_controls_locked(ui);
        }
    }
    if inside && (moved || ui.drag.is_some()) {
        ui.fs_last_move = Instant::now();
    }
    if ui.fs_controls_visible && ui.drag.is_none() && ui.fs_last_move.elapsed() >= Duration::from_millis(FS_IDLE_HIDE_MS) {
        ui.fs_controls_visible = false;
        ui.hover = HitId::None;
        ui.overlay_sig.clear();
        ui.last_sig.clear();
    }
}

/// 清空拖动状态。调用方仍持有 UI 锁时，释放鼠标捕获会同步触发 WM_CAPTURECHANGED，
/// 因此必须先清字段再 ReleaseCapture，且 WM_CAPTURECHANGED 自身只能用 try_lock。
fn cancel_drag_locked(ui: &mut Ui) {
    ui.drag = None;
    ui.drag_progress_ms = None;
    ui.drag_volume = None;
}

/// 进入真全屏：画面窗口占满整个显示器；默认隐藏底部控制栏，仅显示播放画面。
unsafe fn enter_fullscreen_locked(hwnd: HWND, ui: &mut Ui, allow_hidden: bool) {
    if ui.fullscreen || (!allow_hidden && !ui.user_visible) {
        return;
    }
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut wr);
    if wr.left <= -30000 || wr.right <= wr.left || wr.bottom <= wr.top {
        wr = compute_initial_rect(ui.dpi_scale);
    }
    ui.saved_rect = wr;
    ui.saved_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    ui.saved_exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    ui.fs_from_hidden = !ui.user_visible;
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return;
    }
    let m = mi.rcMonitor;
    let new_ex = (ui.saved_exstyle & !(WS_EX_TOOLWINDOW as isize)) | (WS_EX_APPWINDOW as isize);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
    SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE) as isize);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        m.left,
        m.top,
        m.right - m.left,
        m.bottom - m.top,
        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
    );
    if ui.drag.is_some() {
        cancel_drag_locked(ui);
        ReleaseCapture();
    }
    ui.fullscreen = true;
    ui.user_visible = true;
    ui.ghost = false;
    ui.fs_controls_visible = false;
    ui.hover = HitId::None;
    ui.fs_last_move = Instant::now();
    ui.fs_cursor = current_cursor_pos();
    ui.overlay_sig.clear();
    ui.last_sig.clear();
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// 恢复进入全屏前的窗口样式与位置（不改变可见性标志）。
unsafe fn leave_fullscreen_state_locked(hwnd: HWND, ui: &mut Ui) {
    if !ui.fullscreen {
        return;
    }
    ui.fullscreen = false;
    ui.fs_controls_visible = false;
    ui.fs_from_hidden = false;
    ui.hover = HitId::None;
    if ui.drag.is_some() {
        cancel_drag_locked(ui);
        ReleaseCapture();
    }
    let ov = overlay_hwnd();
    if !ov.is_null() && ui.overlay_shown {
        ShowWindow(ov, SW_HIDE);
        ui.overlay_shown = false;
    }
    hide_pause_overlay_locked(ui);
    let sr = ui.saved_rect;
    if ui.saved_style != 0 {
        SetWindowLongPtrW(hwnd, GWL_STYLE, ui.saved_style);
    }
    if ui.saved_exstyle != 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ui.saved_exstyle);
    }
    SetWindowPos(
        hwnd,
        HWND_NOTOPMOST,
        sr.left,
        sr.top,
        (sr.right - sr.left).max(320),
        (sr.bottom - sr.top).max(240),
        SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
    ui.last_sig.clear();
    ui.overlay_sig.clear();
}

/// 退出全屏并回到普通可见窗口。
unsafe fn exit_fullscreen_locked(hwnd: HWND, ui: &mut Ui) {
    if !ui.fullscreen {
        return;
    }
    leave_fullscreen_state_locked(hwnd, ui);
    ui.user_visible = true;
    ui.ghost = false;
    ShowWindow(hwnd, SW_SHOWNORMAL);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

unsafe fn hide_pause_overlay_locked(ui: &mut Ui) {
    let p = pause_hwnd();
    if !p.is_null() && ui.pause_shown {
        ShowWindow(p, SW_HIDE);
        ui.pause_shown = false;
        ui.pause_sig.clear();
    }
}

/// 退出全屏并回到后台隐藏态（原先隐藏运行，或播放结束/停止后自动收起时使用）。
unsafe fn exit_fullscreen_hidden_locked(hwnd: HWND, ui: &mut Ui) {
    if !ui.fullscreen {
        return;
    }
    leave_fullscreen_state_locked(hwnd, ui);
    hide_pause_overlay_locked(ui);
    ui.user_visible = false;
    ui.ghost = false;
    ShowWindow(hwnd, SW_HIDE);
    ui.last_sig.clear();
}

/// 播放结束/关闭播放后自动收起：退出全屏与置顶、隐藏控制栏与视频宿主窗口，
/// 把主窗口完全隐藏回托盘待机，不保留黑色画面或空窗口，也不抢占其它程序焦点。
unsafe fn collapse_to_tray_locked(hwnd: HWND, ui: &mut Ui) {
    if ui.fullscreen {
        leave_fullscreen_state_locked(hwnd, ui);
    }
    cancel_drag_locked(ui);
    ui.user_visible = false;
    ui.ghost = false;
    ui.fs_controls_visible = false;
    ui.hover = HitId::None;
    let ov = overlay_hwnd();
    if !ov.is_null() && ui.overlay_shown {
        ShowWindow(ov, SW_HIDE);
        ui.overlay_shown = false;
    }
    let host = video_hwnd();
    if !host.is_null() && ui.video_shown {
        ShowWindow(host, SW_HIDE);
        ui.video_shown = false;
    }
    hide_pause_overlay_locked(ui);
    ShowWindow(hwnd, SW_HIDE);
    ui.last_sig.clear();
    ui.overlay_sig.clear();
}

unsafe fn toggle_fullscreen_locked(hwnd: HWND, ui: &mut Ui) {
    if !ui.fullscreen {
        if !ui.user_visible {
            return;
        }
        enter_fullscreen_locked(hwnd, ui, false);
    } else {
        exit_fullscreen_locked(hwnd, ui);
    }
}

unsafe fn hide_ui_to_tray_locked(hwnd: HWND, ui: &mut Ui, rt: &Arc<Runtime>) {
    // 关闭按钮静默最小化到后台托盘：不弹任何气泡/提示框、不显示空白中间窗口、不抢焦点。
    // 若正全屏，直接恢复普通窗口样式/位置后转入离屏待命，避免闪烁与黑框。
    if ui.fullscreen {
        leave_fullscreen_state_locked(hwnd, ui);
    }
    cancel_drag_locked(ui);
    ui.user_visible = false;
    hide_pause_overlay_locked(ui);
    let snap = rt.ctrl.snapshot();
    if snap.render_needed {
        ghost_show_locked(hwnd, ui);
    } else {
        let ov = overlay_hwnd();
        if !ov.is_null() && ui.overlay_shown {
            ShowWindow(ov, SW_HIDE);
            ui.overlay_shown = false;
        }
        let host = video_hwnd();
        if !host.is_null() && ui.video_shown {
            ShowWindow(host, SW_HIDE);
            ui.video_shown = false;
        }
        ShowWindow(hwnd, SW_HIDE);
        ui.ghost = false;
        ui.last_sig.clear();
        ui.overlay_sig.clear();
    }
}

unsafe fn sync_visibility_locked(hwnd: HWND, ui: &mut Ui, snap: &Snapshot) {
    if ui.user_visible {
        return;
    }
    if snap.render_needed {
        if !ui.ghost {
            ghost_show_locked(hwnd, ui);
        }
    } else if ui.ghost {
        ShowWindow(hwnd, SW_HIDE);
        ui.ghost = false;
    }
}

/// 全屏底部控制栏覆盖层：仅在真全屏且控制栏可见时显示，叠在视频画面之上，不占画面空间。
unsafe fn update_overlay_locked(_hwnd: HWND, ui: &mut Ui, snap: &Snapshot, l: &crate::ui_paint::Layout) {
    let ov = overlay_hwnd();
    if ov.is_null() {
        return;
    }
    let bar = l.bar;
    let w = bar.right - bar.left;
    let h = bar.bottom - bar.top;
    if l.fullscreen && ui.fs_controls_visible && w > 0 && h > 0 {
        if !ui.overlay_shown {
            SetWindowPos(ov, HWND_TOP, bar.left, bar.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            ui.overlay_shown = true;
            ui.overlay_sig.clear();
        } else {
            SetWindowPos(ov, HWND_TOP, bar.left, bar.top, w, h, SWP_NOACTIVATE);
        }
        let sig = snapshot_sig(snap, ui);
        if sig != ui.overlay_sig {
            ui.overlay_sig = sig;
            InvalidateRect(ov, std::ptr::null(), 0);
        }
    } else if ui.overlay_shown {
        ShowWindow(ov, SW_HIDE);
        ui.overlay_shown = false;
        ui.overlay_sig.clear();
    }
}

/// 根据最新状态显示/隐藏视频宿主窗口并调整其位置。
pub unsafe fn update_video_host(hwnd: HWND, ui: &mut Ui, snap: &Snapshot) {
    let host = video_hwnd();
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let l = crate::ui_paint::compute_layout(rc.right - rc.left, rc.bottom - rc.top, snap, ui.fullscreen, ui.dpi_scale);
    if !host.is_null() {
        let show = snap.render_needed && snap.license.active && (ui.user_visible || ui.ghost);
        if show {
            SetWindowPos(
                host,
                std::ptr::null_mut(),
                l.video.left,
                l.video.top,
                (l.video.right - l.video.left).max(1),
                (l.video.bottom - l.video.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if !ui.video_shown {
                ShowWindow(host, SW_SHOWNA);
                ui.video_shown = true;
            }
        } else if ui.video_shown {
            ShowWindow(host, SW_HIDE);
            ui.video_shown = false;
        }
    }
    update_overlay_locked(hwnd, ui, snap, &l);
    update_pause_overlay_locked(hwnd, ui, snap, &l);
}

/// 暂停态中央虚化播放按钮：仅当画面可见且处于暂停时显示，位于视频与控制栏覆盖层之上。
unsafe fn update_pause_overlay_locked(hwnd: HWND, ui: &mut Ui, snap: &Snapshot, l: &crate::ui_paint::Layout) {
    let p = pause_hwnd();
    if p.is_null() {
        return;
    }
    let show = snap.phase == Phase::Paused && ui.user_visible && ui.video_shown;
    if !show {
        hide_pause_overlay_locked(ui);
        return;
    }
    let v = l.video;
    let vw = v.right - v.left;
    let vh = v.bottom - v.top;
    if vw <= 0 || vh <= 0 {
        hide_pause_overlay_locked(ui);
        return;
    }
    let side = (crate::ui_paint::px(172.0, l.s)).max(120).min((vw.min(vh) * 3 / 4).max(120));
    let cx = (v.left + v.right) / 2;
    let cy = (v.top + v.bottom) / 2;
    let r = RECT { left: cx - side / 2, top: cy - side / 2, right: cx + side / 2, bottom: cy + side / 2 };
    let sig = format!(
        "{}|{}|{}|{}|{}|{}",
        r.left,
        r.top,
        r.right,
        r.bottom,
        snap.title,
        ui.fullscreen as u8
    );
    // 顶层弹窗使用屏幕坐标定位：把主窗口客户区矩形换算为屏幕矩形。
    let mut origin = POINT { x: 0, y: 0 };
    ClientToScreen(hwnd, &mut origin);
    let sx = origin.x + r.left;
    let sy = origin.y + r.top;
    // 全屏主窗口是置顶（TOPMOST）窗口，覆盖层必须同为置顶才能浮在画面之上；普通窗口时置于普通层。
    let z = if ui.fullscreen { HWND_TOPMOST } else { HWND_TOP };
    if !ui.pause_shown {
        SetWindowPos(p, z, sx, sy, side, side, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        ui.pause_shown = true;
        ui.pause_sig.clear();
    } else {
        SetWindowPos(p, z, sx, sy, side, side, SWP_NOACTIVATE);
    }
    if sig != ui.pause_sig {
        ui.pause_sig = sig;
        crate::ui_paint::paint_pause_overlay(p, hwnd, &r, snap);
    }
}

// ---------------- 托盘菜单 ----------------

unsafe fn append_item(menu: HMENU, flags: u32, id: usize, label: &str) {
    let w = wide(label);
    AppendMenuW(menu, flags as MENU_ITEM_FLAGS, id, w.as_ptr());
}

unsafe fn show_tray_menu(hwnd: HWND, rt: &Arc<Runtime>) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let s = rt.ctrl.snapshot();
    let locked = !s.license.active;
    append_item(menu, MF_STRING, 100, if locked { "打开授权页面" } else { "打开主界面" });
    if locked {
        append_item(menu, MF_STRING | MF_GRAYED, 101, &format!("授权：{}", s.license.badge_text()));
    } else {
        append_item(menu, MF_STRING | MF_GRAYED, 101, &format!("状态：{}", phase_label(&s)));
    }
    let can_toggle = matches!(s.phase, Phase::Playing | Phase::Buffering | Phase::Paused);
    let toggle_label = match s.phase {
        Phase::Playing | Phase::Buffering => "暂停投屏",
        Phase::Paused => "继续播放",
        _ => "暂停投屏",
    };
    append_item(menu, MF_STRING | if can_toggle { 0 } else { MF_GRAYED }, 102, toggle_label);
    let can_stop = !s.uri.is_empty();
    append_item(menu, MF_STRING | if can_stop { 0 } else { MF_GRAYED }, 103, "停止投屏");
    append_item(menu, MF_SEPARATOR, 0, "");
    let mode_menu = CreatePopupMenu();
    if !mode_menu.is_null() {
        for (id, mode) in [
            (140usize, PlaybackMode::Single),
            (141usize, PlaybackMode::Loop),
            (142usize, PlaybackMode::AutoNext),
        ] {
            append_item(
                mode_menu,
                MF_STRING | if s.config.playback_mode == mode { MF_CHECKED } else { 0 },
                id,
                mode.label(),
            );
        }
        let caption = wide("播放模式");
        AppendMenuW(menu, MF_POPUP | MF_STRING, mode_menu as usize, caption.as_ptr());
    }
    append_item(menu, MF_STRING | if s.config.reconnect_enabled { MF_CHECKED } else { 0 }, 110, "断线自动重连");
    append_item(menu, MF_STRING | if s.config.auto_start { MF_CHECKED } else { 0 }, 111, "开机自动启动");
    append_item(menu, MF_STRING | if s.config.hardware_decode { MF_CHECKED } else { 0 }, 112, "硬件解码加速");
    append_item(menu, MF_SEPARATOR, 0, "");
    append_item(menu, MF_STRING, 113, "修改投屏显示名称…");
    append_item(menu, MF_STRING, 114, if locked { "输入授权码激活…" } else { "授权信息 / 输入授权码…" });
    append_item(menu, MF_STRING | MF_GRAYED, 115, &format!("授权：{}", s.license.short_status()));
    append_item(menu, MF_SEPARATOR, 0, "");
    append_item(menu, MF_STRING, 120, "打开配置文件夹");
    append_item(menu, MF_STRING, 121, "查看运行日志");
    append_item(menu, MF_SEPARATOR, 0, "");
    append_item(menu, MF_STRING, 130, "退出（停止投屏服务）");
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    let _ = DestroyMenu(menu);
    if !mode_menu.is_null() {
        let _ = DestroyMenu(mode_menu);
    }
    PostMessageW(hwnd, WM_NULL, 0, 0);
    if cmd != 0 {
        apply_command(hwnd, rt, cmd as u32);
    }
}

unsafe fn open_path(path: &Path) {
    let op = wide("open");
    let target = wide(&path.to_string_lossy());
    let res = ShellExecuteW(
        std::ptr::null_mut(),
        op.as_ptr(),
        target.as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
    if (res as isize) <= 32 {
        crate::log_warn!("ShellExecuteW 打开失败：{}", path.display());
    }
}

pub unsafe fn apply_command(hwnd: HWND, rt: &Arc<Runtime>, cmd: u32) {
    match cmd {
        100 => {
            {
                let mut ui = rt.ui.lock().unwrap();
                show_ui_locked(hwnd, &mut ui, rt);
            }
            // 必须在上面的 UI 锁释放后再 tick，避免同线程重复加锁死锁。
            tick(hwnd, rt);
        }
        102 => {
            rt.ctrl.ui_play_pause();
            tick(hwnd, rt);
        }
        103 => {
            rt.ctrl.ui_stop();
            tick(hwnd, rt);
        }
        140 | 141 | 142 => {
            let mode = match cmd {
                140 => PlaybackMode::Single,
                141 => PlaybackMode::Loop,
                _ => PlaybackMode::AutoNext,
            };
            rt.ctrl.set_playback_mode(mode);
            tick(hwnd, rt);
        }
        110 | 112 => {
            let key = if cmd == 110 { "reconnect_enabled" } else { "hardware_decode" };
            if let Some(v) = rt.ctrl.toggle_config_bool(key) {
                crate::log_info!("托盘切换配置 {} = {}", key, v);
                let mut ui = rt.ui.lock().unwrap();
                let title = if cmd == 110 { "断线自动重连" } else { "硬件解码加速" };
                balloon_locked(hwnd, &mut ui, title, if v { "已开启" } else { "已关闭" }, true);
            }
            tick(hwnd, rt);
        }
        111 => {
            let mut changed = false;
            if let Some(v) = rt.ctrl.toggle_config_bool("auto_start") {
                if let Err(e) = autostart::apply(v, &rt.exe_path) {
                    crate::log_error!("更新开机自启失败：{}", e);
                    // 回滚配置，保持界面与实际注册表一致。
                    let _ = rt.ctrl.toggle_config_bool("auto_start");
                    let mut ui = rt.ui.lock().unwrap();
                    balloon_locked(hwnd, &mut ui, "开机自启设置失败", &format!("无法写入当前用户启动项：{}", e), false);
                } else {
                    crate::log_info!("开机自动启动 = {}", v);
                    changed = true;
                    let mut ui = rt.ui.lock().unwrap();
                    balloon_locked(hwnd, &mut ui, "开机自动启动", if v { "已开启，下次登录自动在托盘运行" } else { "已关闭" }, true);
                }
            }
            let _ = changed;
            tick(hwnd, rt);
        }
        113 => {
            open_rename_dialog(hwnd, rt);
        }
        114 => {
            open_license_dialog(hwnd, rt);
        }
        120 => {
            let _ = std::fs::create_dir_all(&rt.data_dir);
            open_path(&rt.data_dir);
        }
        121 => {
            let log_file = crate::config::log_dir_in(&rt.data_dir).join("receiver.log");
            if log_file.is_file() {
                open_path(&log_file);
            } else {
                let _ = std::fs::create_dir_all(&rt.data_dir);
                open_path(&rt.data_dir);
            }
        }
        130 => {
            crate::log_info!("用户选择退出");
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

// ---------------- 修改投屏显示名称对话框 ----------------

const RENAME_CLASS: &str = "YCCastRenameDlg";
const ID_RENAME_EDIT: i32 = 2101;
const ID_RENAME_ERR: i32 = 2102;
const ID_RENAME_RESET: usize = 2103;
const ID_RENAME_SAVE: usize = 1;
const ID_RENAME_CANCEL: usize = 2;

struct RenameCtx {
    edit: HWND,
    err: HWND,
    font: *mut c_void,
}

unsafe fn set_ctl_text(hwnd: HWND, text: &str) {
    let w = wide(text);
    SetWindowTextW(hwnd, w.as_ptr());
}

unsafe fn get_ctl_text(hwnd: HWND) -> String {
    let n = GetWindowTextLengthW(hwnd).max(0) as usize;
    let mut buf = vec![0u16; n + 2];
    let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..got.max(0) as usize])
}

/// 打开「修改投屏显示名称」模态对话框。保存后立即写入配置并刷新界面/托盘/窗口标题，
/// UPnP 设备描述（friendlyName）对新请求同步返回新名称，无需重启。
unsafe fn open_rename_dialog(owner: HWND, rt: &Arc<Runtime>) {
    let sc = rt.ui.lock().map(|u| u.dpi_scale).unwrap_or(1.0).clamp(0.8, 2.0);
    let px = |v: f32| -> i32 { (v * sc).round() as i32 };
    let hinst = GetModuleHandleW(std::ptr::null());
    let cls = wide(RENAME_CLASS);
    let bg = CreateSolidBrush(0x00FAF6F4);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(rename_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: bg,
        lpszMenuName: std::ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let atom = RegisterClassExW(&wc);
    if atom == 0 {
        DeleteObject(bg as HGDIOBJ);
        if GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return;
        }
    }
    let w = px(484.0);
    let h = px(300.0);
    let mut orc: RECT = std::mem::zeroed();
    if GetWindowRect(owner, &mut orc) == 0 {
        return;
    }
    let x = orc.left + ((orc.right - orc.left) - w) / 2;
    let y = orc.top + ((orc.bottom - orc.top) - h) / 2;
    let title = wide("修改投屏显示名称");
    let dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        cls.as_ptr(),
        title.as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
        x.max(0),
        y.max(0),
        w,
        h,
        owner,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if dlg.is_null() {
        return;
    }
    EnableWindow(owner, 0);
    ShowWindow(dlg, SW_SHOW);
    SetForegroundWindow(dlg);
    let edit = GetDlgItem(dlg, ID_RENAME_EDIT);
    if !edit.is_null() {
        SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, 0, -1);
    }
    // 模态消息循环：让界面线程继续响应定时器/绘制/状态刷新，同时只允许操作本对话框。
    let mut msg: MSG = std::mem::zeroed();
    while IsWindow(dlg) != 0 {
        let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
        if r <= 0 {
            if r == 0 {
                PostQuitMessage(msg.wParam as i32);
            }
            break;
        }
        if IsDialogMessageW(dlg, &msg) == 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    EnableWindow(owner, 1);
    SetForegroundWindow(owner);
    InvalidateRect(owner, std::ptr::null(), 0);
    tick(owner, rt);
}

unsafe extern "system" fn rename_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(rt) = GLOBAL.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_CREATE => {
            let sc = rt.ui.lock().map(|u| u.dpi_scale).unwrap_or(1.0).clamp(0.8, 2.0);
            let px = |v: f32| -> i32 { (v * sc).round() as i32 };
            let hinst = GetModuleHandleW(std::ptr::null());
            let mut crc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut crc);
            let cw = (crc.right - crc.left).max(px(300.0));
            let ch = (crc.bottom - crc.top).max(px(180.0));
            let pad = px(22.0);
            let inner_w = (cw - 2 * pad).max(px(200.0));

            let face = wide("Microsoft YaHei UI");
            let font = CreateFontW(
                -px(15.0),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH as u32) | (FF_DONTCARE as u32),
                face.as_ptr(),
            );
            let st_static = WS_CHILD | WS_VISIBLE;
            let st_edit = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ((ES_AUTOHSCROLL | ES_LEFT) as u32);
            let st_btn = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
            let mut mk = |class: &str, text: &str, style: u32, x: i32, y: i32, ww: i32, hh: i32, id: i32| -> HWND {
                let c = wide(class);
                let t = wide(text);
                let h = CreateWindowExW(
                    0,
                    c.as_ptr(),
                    t.as_ptr(),
                    style,
                    x,
                    y,
                    ww,
                    hh,
                    hwnd,
                    id as usize as *mut c_void,
                    hinst,
                    std::ptr::null(),
                );
                if !h.is_null() {
                    SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
                }
                h
            };
            mk("STATIC", "手机投屏列表中显示的设备名称：", st_static, pad, px(16.0), inner_w, px(22.0), 0);
            let cur = rt.ctrl.device_name();
            let edit = mk("EDIT", &cur, st_edit, pad, px(42.0), inner_w, px(30.0), ID_RENAME_EDIT);
            let hint = format!(
                "支持 1–{} 个字符，保存后立即生效；手机刷新或重新搜索投屏列表即可看到新名称。",
                MAX_DEVICE_NAME_CHARS
            );
            mk("STATIC", &hint, st_static, pad, px(80.0), inner_w, px(38.0), 0);
            let err = mk("STATIC", "", st_static, pad, px(120.0), inner_w, px(20.0), ID_RENAME_ERR);
            let by = ch - px(46.0);
            let bw = px(96.0);
            let bh = px(30.0);
            mk("BUTTON", "恢复默认", st_btn | (BS_PUSHBUTTON as u32), pad, by, bw, bh, ID_RENAME_RESET as i32);
            let save_x = cw - pad - bw;
            let cancel_x = save_x - px(10.0) - bw;
            mk("BUTTON", "取消", st_btn | (BS_PUSHBUTTON as u32), cancel_x, by, bw, bh, ID_RENAME_CANCEL as i32);
            mk("BUTTON", "保存", st_btn | (BS_DEFPUSHBUTTON as u32), save_x, by, bw, bh, ID_RENAME_SAVE as i32);
            if !edit.is_null() {
                SendMessageW(edit, EM_SETLIMITTEXT, MAX_DEVICE_NAME_CHARS, 0);
            }
            let ctx = Box::new(RenameCtx { edit, err, font });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameCtx;
            let ctx = if ptr.is_null() { None } else { Some(&*ptr) };
            match id {
                ID_RENAME_SAVE => {
                    if let Some(c) = ctx {
                        let text = get_ctl_text(c.edit);
                        match rt.ctrl.set_device_name(&text) {
                            Ok(_) => {
                                DestroyWindow(hwnd);
                            }
                            Err(e) => {
                                set_ctl_text(c.err, &format!("无法保存：{}", e));
                                SetFocus(c.edit);
                                SendMessageW(c.edit, EM_SETSEL, 0, -1);
                            }
                        }
                    }
                    0
                }
                ID_RENAME_CANCEL => {
                    DestroyWindow(hwnd);
                    0
                }
                ID_RENAME_RESET => {
                    if let Some(c) = ctx {
                        set_ctl_text(c.edit, DEFAULT_DEVICE_NAME);
                        set_ctl_text(c.err, "");
                        SetFocus(c.edit);
                        SendMessageW(c.edit, EM_SETSEL, 0, -1);
                    }
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameCtx;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let ctx = Box::from_raw(ptr);
                DeleteObject(ctx.font as HGDIOBJ);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------- 输入授权码激活对话框 ----------------

/// 授权对话框背景色（COLORREF：BGR，与主界面浅暖灰一致）。
const LICENSE_DLG_BG: u32 = 0x00FAF6F4;
const LICENSE_CLASS: &str = "YCCastLicenseDlg";
const ID_LICENSE_EDIT: i32 = 2201;
const ID_LICENSE_ERR: i32 = 2202;
const ID_LICENSE_MC: i32 = 2203;
const ID_LICENSE_STATUS: i32 = 2204;
const ID_LICENSE_DEVICE: i32 = 2205;
const ID_LICENSE_NOTE: i32 = 2206;
const ID_LICENSE_OK: usize = 1;
const ID_LICENSE_CANCEL: usize = 2;
/// 「一键复制本页信息」按钮（WM_COMMAND 控件 ID）。
const ID_LICENSE_COPY: usize = 3;
/// 复制成功后恢复按钮文字的定时器 ID。
const TIMER_LICENSE_COPY: usize = 0x4C01;
const LICENSE_COPY_LABEL: &str = "一键复制本页信息";
const LICENSE_COPY_DONE_LABEL: &str = "已复制本页信息";

struct LicenseDlgCtx {
    edit: HWND,
    err: HWND,
    copy_btn: HWND,
    font: *mut c_void,
}

/// 打开「本机信息与授权」模态对话框：展示本机机器码/授权状态/设备名称+版本，可
/// 「一键复制本页信息」（发送到 358167337@qq.com 申请授权码）并输入授权码激活。
/// 成功激活后立即刷新界面与托盘并弹出成功气泡；失败时在对话框内显示中文原因，原有授权状态保持不变。
/// 可从授权页次按钮、托盘菜单 114 或顶栏授权徽标点击打开。
pub unsafe fn open_license_dialog(owner: HWND, rt: &Arc<Runtime>) {
    let sc = rt.ui.lock().map(|u| u.dpi_scale).unwrap_or(1.0).clamp(0.8, 2.0);
    let px = |v: f32| -> i32 { (v * sc).round() as i32 };
    let hinst = GetModuleHandleW(std::ptr::null());
    let cls = wide(LICENSE_CLASS);
    let bg = CreateSolidBrush(LICENSE_DLG_BG);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(license_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: bg,
        lpszMenuName: std::ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let atom = RegisterClassExW(&wc);
    if atom == 0 {
        // 必须先取错误码再释放画刷：DeleteObject 成功会把 LastError 清零，导致第二次打开误判失败。
        let err = GetLastError();
        DeleteObject(bg as HGDIOBJ);
        if err != ERROR_CLASS_ALREADY_EXISTS {
            return;
        }
    }
    let w = px(600.0);
    let h = px(374.0);
    LICENSE_DIALOG_ACTIVATED.store(false, Ordering::SeqCst);
    let mut orc: RECT = std::mem::zeroed();
    if GetWindowRect(owner, &mut orc) == 0 {
        return;
    }
    let x = orc.left + ((orc.right - orc.left) - w) / 2;
    let y = orc.top + ((orc.bottom - orc.top) - h) / 2;
    let title = wide("本机信息与授权");
    // 先以隐藏状态创建，等 WM_CREATE 建好全部子控件后再统一显示并同步强制重绘，
    // 避免个别 DPI 环境下首次显示出现空白/黑底未绘制。
    let dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        cls.as_ptr(),
        title.as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        x.max(0),
        y.max(0),
        w,
        h,
        owner,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if dlg.is_null() {
        return;
    }
    EnableWindow(owner, 0);
    ShowWindow(dlg, SW_SHOW);
    UpdateWindow(dlg);
    RedrawWindow(
        dlg,
        std::ptr::null(),
        std::ptr::null_mut(),
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW | RDW_FRAME,
    );
    SetForegroundWindow(dlg);
    SetFocus(dlg);
    let edit = GetDlgItem(dlg, ID_LICENSE_EDIT);
    if !edit.is_null() {
        SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, 0, -1);
    }
    let mut msg: MSG = std::mem::zeroed();
    while IsWindow(dlg) != 0 {
        let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
        if r <= 0 {
            if r == 0 {
                PostQuitMessage(msg.wParam as i32);
            }
            break;
        }
        if IsDialogMessageW(dlg, &msg) == 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let activated = LICENSE_DIALOG_ACTIVATED.load(Ordering::SeqCst);
    EnableWindow(owner, 1);
    SetForegroundWindow(owner);
    InvalidateRect(owner, std::ptr::null(), 0);
    tick(owner, rt);
    if activated {
        let vr = rt.license.view();
        let mut ui = rt.ui.lock().unwrap();
        let info = format!("授权已生效：{}", vr.short_status());
        balloon_locked(owner, &mut ui, "授权激活成功", &one_line(&info, 180), true);
    }
}

unsafe extern "system" fn license_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(rt) = GLOBAL.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_CREATE => {
            let sc = rt.ui.lock().map(|u| u.dpi_scale).unwrap_or(1.0).clamp(0.8, 2.0);
            let px = |v: f32| -> i32 { (v * sc).round() as i32 };
            let hinst = GetModuleHandleW(std::ptr::null());
            let mut crc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut crc);
            let cw = (crc.right - crc.left).max(px(360.0));
            let ch = (crc.bottom - crc.top).max(px(220.0));
            let pad = px(22.0);
            let inner_w = (cw - 2 * pad).max(px(260.0));

            let face = wide("Microsoft YaHei UI");
            let font = CreateFontW(
                -px(15.0),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH as u32) | (FF_DONTCARE as u32),
                face.as_ptr(),
            );
            let st_static = WS_CHILD | WS_VISIBLE;
            let st_edit = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ((ES_AUTOHSCROLL | ES_LEFT) as u32);
            let st_btn = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
            let mut mk = |class: &str, text: &str, style: u32, x: i32, y: i32, ww: i32, hh: i32, id: i32| -> HWND {
                let c = wide(class);
                let t = wide(text);
                let h = CreateWindowExW(
                    0,
                    c.as_ptr(),
                    t.as_ptr(),
                    style,
                    x,
                    y,
                    ww,
                    hh,
                    hwnd,
                    id as usize as *mut c_void,
                    hinst,
                    std::ptr::null(),
                );
                if !h.is_null() {
                    SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
                }
                h
            };
            let view = rt.license.view();
            let mc_line = format!("本机机器码：{}", view.machine_code);
            mk("STATIC", &mc_line, st_static, pad, px(14.0), inner_w, px(24.0), ID_LICENSE_MC);
            let status_line = format!("当前授权状态：{}", view.short_status());
            mk("STATIC", &status_line, st_static, pad, px(40.0), inner_w, px(22.0), ID_LICENSE_STATUS);
            let device_line = format!(
                "设备名称：{}　　软件版本：v{}",
                one_line(&rt.ctrl.device_name(), 24),
                crate::util::APP_VERSION
            );
            mk("STATIC", &device_line, st_static, pad, px(64.0), inner_w, px(22.0), ID_LICENSE_DEVICE);
            mk("STATIC", "输入授权码（以 ACPA1 开头）：", st_static, pad, px(100.0), inner_w, px(22.0), 0);
            let edit = mk("EDIT", "", st_edit, pad, px(126.0), inner_w, px(32.0), ID_LICENSE_EDIT);
            let err = mk("STATIC", "", st_static, pad, px(166.0), inner_w, px(22.0), ID_LICENSE_ERR);
            let note = format!(
                "申请授权码：点击「{}」，复制内容发送到邮箱 {}；授权码由 {} 通过该邮箱发送。",
                LICENSE_COPY_LABEL, SUPPORT_EMAIL, SUPPORT_PROVIDER
            );
            mk("STATIC", &note, st_static, pad, px(192.0), inner_w, px(44.0), ID_LICENSE_NOTE);
            let by = ch - px(48.0);
            let bw = px(104.0);
            let bh = px(32.0);
            let ok_x = cw - pad - bw;
            let cancel_x = ok_x - px(10.0) - bw;
            // 左下角「一键复制本页信息」：复制本机机器码、授权状态、设备名称、版本与收件邮箱。
            let copy_w = px(168.0);
            let copy_btn = mk(
                "BUTTON",
                LICENSE_COPY_LABEL,
                st_btn | (BS_PUSHBUTTON as u32),
                pad,
                by,
                copy_w,
                bh,
                ID_LICENSE_COPY as i32,
            );
            mk("BUTTON", "取消", st_btn | (BS_PUSHBUTTON as u32), cancel_x, by, bw, bh, ID_LICENSE_CANCEL as i32);
            mk(
                "BUTTON",
                "激活",
                st_btn | (BS_DEFPUSHBUTTON as u32),
                ok_x,
                by,
                bw,
                bh,
                ID_LICENSE_OK as i32,
            );
            let ctx = Box::new(LicenseDlgCtx { edit, err, copy_btn, font });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
            0
        }
        WM_ERASEBKGND => {
            let hdc = wparam as HDC;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let br = CreateSolidBrush(LICENSE_DLG_BG);
            if !br.is_null() {
                FillRect(hdc, &rc, br);
                DeleteObject(br as HGDIOBJ);
            }
            1
        }
        WM_PAINT => {
            // 显式自绘背景：不依赖 DefWindowProc 使用类画刷擦除，保证首次显示即完整绘制。
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let br = CreateSolidBrush(LICENSE_DLG_BG);
            if !br.is_null() {
                FillRect(hdc, &rc, br);
                DeleteObject(br as HGDIOBJ);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_LICENSE_COPY {
                KillTimer(hwnd, TIMER_LICENSE_COPY);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LicenseDlgCtx;
                if !ptr.is_null() {
                    let c = &*ptr;
                    if !c.copy_btn.is_null() {
                        set_ctl_text(c.copy_btn, LICENSE_COPY_LABEL);
                    }
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LicenseDlgCtx;
            match id {
                ID_LICENSE_COPY => {
                    // 复制本页显示的机器码/授权状态/设备名称/软件版本/收件邮箱（与「授权申请」模板一致）。
                    let view = rt.license.view();
                    let device = rt.ctrl.device_name();
                    let text = view.request_text(&device);
                    let ok = crate::license::set_clipboard_text(&text);
                    crate::log_info!(
                        "对话框一键复制本页信息：{}（机器码={}）",
                        if ok { "成功" } else { "失败" },
                        view.machine_code
                    );
                    if !ptr.is_null() {
                        let c = &*ptr;
                        if !c.copy_btn.is_null() {
                            set_ctl_text(
                                c.copy_btn,
                                if ok { LICENSE_COPY_DONE_LABEL } else { "复制失败，请重试" },
                            );
                            SetTimer(hwnd, TIMER_LICENSE_COPY, 1600, None);
                        }
                    }
                    0
                }
                ID_LICENSE_OK => {
                    if !ptr.is_null() {
                        let c = &mut *ptr;
                        let text = get_ctl_text(c.edit);
                        match rt.license.activate(&text) {
                            Ok(view) => {
                                LICENSE_DIALOG_ACTIVATED.store(true, Ordering::SeqCst);
                                crate::log_info!("对话框激活授权成功：{}", view.short_status());
                                rt.ctrl.notify_ui();
                                DestroyWindow(hwnd);
                            }
                            Err(e) => {
                                let msg = if e.trim().is_empty() {
                                    "激活失败：授权码无效".to_string()
                                } else {
                                    format!("激活失败：{}", e)
                                };
                                set_ctl_text(c.err, &msg);
                                SetFocus(c.edit);
                                SendMessageW(c.edit, EM_SETSEL, 0, -1);
                            }
                        }
                    }
                    0
                }
                ID_LICENSE_CANCEL => {
                    DestroyWindow(hwnd);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            KillTimer(hwnd, TIMER_LICENSE_COPY);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LicenseDlgCtx;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let ctx = Box::from_raw(ptr);
                DeleteObject(ctx.font as HGDIOBJ);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------- 定时刷新与输入事件 ----------------

pub unsafe fn tick(hwnd: HWND, rt: &Arc<Runtime>) {
    let ctrl = &rt.ctrl;
    let snap = ctrl.snapshot();
    let mut ui = rt.ui.lock().unwrap();
    let locked = !snap.license.active;
    // 运行中授权到期/失效：立即退出全屏、强制显示授权页并提示一次。
    if ui.last_license_active && locked {
        crate::log_warn!("授权状态变为不可用（{}），切换至授权页", snap.license.short_status());
        if ui.fullscreen {
            leave_fullscreen_state_locked(hwnd, &mut ui);
        }
        show_ui_locked(hwnd, &mut ui, rt);
        if !ui.license_balloon_shown {
            ui.license_balloon_shown = true;
            let info = format!("{}，点击托盘图标或主界面完成激活", snap.license.short_status());
            balloon_locked(hwnd, &mut ui, "投屏软件授权已到期", &one_line(&info, 180), false);
        }
    }
    if !locked {
        ui.license_balloon_shown = false;
    }
    ui.last_license_active = !locked;
    if let Some(t) = ui.copied_until {
        if Instant::now() >= t {
            ui.copied_until = None;
            ui.last_sig.clear();
        }
    }
    let was_render = ui.last_render_needed;
    ui.last_render_needed = snap.render_needed;
    // 收到播放任务并开始播放（进入渲染阶段）时自动进入真全屏；用户手动退出后本次播放不再自动进入。
    if !snap.render_needed || locked {
        ui.fs_auto_done = false;
    } else if !ui.fs_auto_done {
        ui.fs_auto_done = true;
        if !ui.fullscreen {
            enter_fullscreen_locked(hwnd, &mut ui, true);
        }
    }
    // 播放结束或用户停止/关闭播放：无论之前是隐藏运行还是开着窗口，都直接收起回托盘待机，
    // 不留下全屏黑屏、普通窗口黑框或离屏幽灵窗口。
    let auto_ended = was_render && !snap.render_needed && matches!(snap.phase, Phase::Idle | Phase::Ended);
    if ui.fullscreen && !snap.render_needed {
        if auto_ended || ui.fs_from_hidden {
            exit_fullscreen_hidden_locked(hwnd, &mut ui);
        } else {
            // 仅“播放失败”且用户原本开着窗口时保留错误提示页。
            exit_fullscreen_locked(hwnd, &mut ui);
        }
    }
    if auto_ended && !ui.fullscreen && !locked {
        if ui.user_visible || ui.ghost || ui.video_shown || ui.overlay_shown || IsWindowVisible(hwnd) != 0 {
            collapse_to_tray_locked(hwnd, &mut ui);
        }
    }
    if ui.fullscreen {
        update_fs_controls_locked(hwnd, &mut ui);
    }
    sync_visibility_locked(hwnd, &mut ui, &snap);
    let title_text = format!("{} — {}", APP_NAME, snap.config.device_name);
    if ui.last_title != title_text {
        ui.last_title = title_text.clone();
        let tw = wide(&title_text);
        SetWindowTextW(hwnd, tw.as_ptr());
    }
    let tip = make_tray_tip(&snap);
    update_tray_tip(hwnd, &mut ui, &tip);
    if snap.phase == Phase::Error && ui.last_phase != Phase::Error && !ui.user_visible {
        let info = snap.error.clone().unwrap_or_else(|| "播放遇到问题".into());
        balloon_locked(hwnd, &mut ui, &format!("{}：播放遇到问题", APP_NAME), &one_line(&info, 180), false);
    }
    ui.last_phase = snap.phase;
    update_video_host(hwnd, &mut ui, &snap);
    if ui.user_visible {
        let sig = snapshot_sig(&snap, &ui);
        if sig != ui.last_sig {
            ui.last_sig = sig;
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}

fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe fn cursor_for_hit(hit: HitId) {
    let cur = if hit != HitId::None {
        LoadCursorW(std::ptr::null_mut(), IDC_HAND)
    } else {
        LoadCursorW(std::ptr::null_mut(), IDC_ARROW)
    };
    SetCursor(cur);
}

fn ratio_in(rect: &RECT, x: i32) -> f32 {
    let w = (rect.right - rect.left).max(1) as f32;
    ((x - rect.left) as f32 / w).clamp(0.0, 1.0)
}

unsafe fn on_mouse_move(hwnd: HWND, rt: &Arc<Runtime>, lparam: LPARAM) {
    let (x, y) = lparam_xy(lparam);
    handle_mouse_move(hwnd, rt, x, y);
}

unsafe fn handle_mouse_move(hwnd: HWND, rt: &Arc<Runtime>, x: i32, y: i32) {
    let snap = rt.ctrl.snapshot();
    let mut ui = rt.ui.lock().unwrap();
    if ui.fullscreen {
        show_fs_controls_locked(&mut ui);
    }
    if !ui.user_visible {
        return;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let l = crate::ui_paint::compute_layout(rc.right - rc.left, rc.bottom - rc.top, &snap, ui.fullscreen, ui.dpi_scale);
    if let Some(kind) = ui.drag {
        match kind {
            DragKind::Progress => {
                if seekable(&snap) {
                    let ratio = ratio_in(&l.progress_track, x);
                    let ms = (ratio as f64 * snap.duration_ms as f64) as i64;
                    ui.drag_progress_ms = Some(ms);
                    ui.fs_last_move = Instant::now();
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    invalidate_overlay();
                }
            }
            DragKind::Volume => {
                let ratio = ratio_in(&l.volume_track, x);
                let v = (ratio * 100.0).round() as i32;
                ui.drag_volume = Some(v);
                ui.fs_last_move = Instant::now();
                drop(ui);
                rt.ctrl.ui_set_volume_preview(v);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                invalidate_overlay();
            }
        }
        cursor_for_hit(HitId::Progress);
        return;
    }
    let mut hit = crate::ui_paint::hit_test(&l, &snap, x, y);
    if hit == HitId::None && !l.locked && pt_inside(&ui.badge_hit, x, y) {
        hit = HitId::LicenseBadge;
    }
    if hit != ui.hover {
        ui.hover = hit;
        InvalidateRect(hwnd, std::ptr::null(), 0);
        invalidate_overlay();
    }
    cursor_for_hit(hit);
}

fn pt_inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn on_lbutton_down(hwnd: HWND, rt: &Arc<Runtime>, lparam: LPARAM) {
    let (x, y) = lparam_xy(lparam);
    handle_lbutton_down(hwnd, rt, x, y);
}

unsafe fn handle_lbutton_down(hwnd: HWND, rt: &Arc<Runtime>, x: i32, y: i32) {
    let snap = rt.ctrl.snapshot();
    let mut ui = rt.ui.lock().unwrap();
    if !ui.user_visible {
        return;
    }
    if ui.fullscreen {
        let was_visible = ui.fs_controls_visible;
        show_fs_controls_locked(&mut ui);
        if !was_visible {
            // 控制栏隐藏时的首次点击只负责唤出控制栏，避免误触按钮。
            InvalidateRect(hwnd, std::ptr::null(), 0);
            return;
        }
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let l = crate::ui_paint::compute_layout(rc.right - rc.left, rc.bottom - rc.top, &snap, ui.fullscreen, ui.dpi_scale);
    let mut hit = crate::ui_paint::hit_test(&l, &snap, x, y);
    if hit == HitId::None && !l.locked && pt_inside(&ui.badge_hit, x, y) {
        hit = HitId::LicenseBadge;
    }
    match hit {
        HitId::Play => {
            drop(ui);
            rt.ctrl.ui_play_pause();
        }
        HitId::Stop => {
            drop(ui);
            rt.ctrl.ui_stop();
        }
        HitId::Mute => {
            drop(ui);
            rt.ctrl.toggle_mute();
        }
        HitId::Retry => {
            drop(ui);
            rt.ctrl.ui_retry();
        }
        HitId::Full => {
            toggle_fullscreen_locked(hwnd, &mut ui);
        }
        HitId::Rename => {
            drop(ui);
            open_rename_dialog(hwnd, rt);
            return;
        }
        HitId::CopyInfo => {
            let text = snap.license.request_text(&snap.config.device_name);
            let ok = crate::license::set_clipboard_text(&text);
            ui.copied_until = if ok { Some(Instant::now() + Duration::from_millis(2500)) } else { None };
            crate::log_info!("一键复制授权申请信息：{}", if ok { "成功" } else { "失败" });
            if !ok {
                crate::log_warn!("写入剪贴板失败");
            }
            ui.last_sig.clear();
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        HitId::Activate => {
            drop(ui);
            open_license_dialog(hwnd, rt);
            return;
        }
        HitId::LicenseBadge => {
            // 普通界面顶栏的授权徽标：点击弹出「本机信息与授权」（查看机器码 / 输入授权码）。
            drop(ui);
            open_license_dialog(hwnd, rt);
            return;
        }
        HitId::ModeSingle | HitId::ModeLoop | HitId::ModeAutoNext => {
            let mode = match hit {
                HitId::ModeSingle => PlaybackMode::Single,
                HitId::ModeLoop => PlaybackMode::Loop,
                _ => PlaybackMode::AutoNext,
            };
            drop(ui);
            rt.ctrl.set_playback_mode(mode);
            tick(hwnd, rt);
        }
        HitId::Progress => {
            if seekable(&snap) {
                let ratio = ratio_in(&l.progress_track, x);
                ui.drag_progress_ms = Some((ratio as f64 * snap.duration_ms as f64) as i64);
                ui.drag = Some(DragKind::Progress);
                ui.fs_last_move = Instant::now();
                SetCapture(hwnd);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                invalidate_overlay();
            }
        }
        HitId::Volume => {
            let ratio = ratio_in(&l.volume_track, x);
            let v = (ratio * 100.0).round() as i32;
            ui.drag_volume = Some(v);
            ui.drag = Some(DragKind::Volume);
            ui.fs_last_move = Instant::now();
            SetCapture(hwnd);
            drop(ui);
            rt.ctrl.ui_set_volume_preview(v);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            invalidate_overlay();
        }
        HitId::None => {}
    }
}

unsafe fn on_lbutton_up(hwnd: HWND, rt: &Arc<Runtime>) {
    // 先在锁内取出拖动结果，释放 UI 锁后再 ReleaseCapture：
    // ReleaseCapture 会同步派发 WM_CAPTURECHANGED，持锁调用会自锁死界面。
    let finished = {
        let mut ui = rt.ui.lock().unwrap();
        match ui.drag.take() {
            Some(DragKind::Progress) => {
                let ms = ui.drag_progress_ms.take();
                let _ = ui.drag_volume.take();
                Some((DragKind::Progress, ms))
            }
            Some(DragKind::Volume) => {
                let _ = ui.drag_progress_ms.take();
                let _ = ui.drag_volume.take();
                Some((DragKind::Volume, None))
            }
            None => None,
        }
    };
    if let Some((kind, ms)) = finished {
        ReleaseCapture();
        match kind {
            DragKind::Progress => {
                if let Some(ms) = ms {
                    rt.ctrl.ui_seek_to(ms);
                }
            }
            DragKind::Volume => {
                rt.ctrl.ui_commit_volume();
            }
        }
        InvalidateRect(hwnd, std::ptr::null(), 0);
        invalidate_overlay();
    }
}

/// 当前键盘焦点是否落在可编辑控件（输入框/组合框）内：用于避免空格键被误当作播放/暂停快捷键。
unsafe fn focus_is_editable() -> bool {
    let focus = GetFocus();
    if focus.is_null() {
        return false;
    }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(focus, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..n as usize]);
    let c = cls.to_ascii_lowercase();
    c == "edit" || c == "richedit20w" || c == "richedit50w" || c == "combobox" || c == "comboboxex32"
}

/// 空格键切换播放/暂停：仅在视频会话进行中生效；按住不放的自动重复、以及焦点位于可编辑区域时一律忽略。
/// 重命名对话框打开时主窗口被禁用且拥有独立的模态消息循环，空格输入天然只进入其编辑框。
unsafe fn space_toggle_playback(rt: &Arc<Runtime>, lparam: LPARAM) {
    if (lparam >> 30) & 1 != 0 {
        return;
    }
    if focus_is_editable() {
        return;
    }
    let snap = rt.ctrl.snapshot();
    if !matches!(snap.phase, Phase::Playing | Phase::Buffering | Phase::Paused) {
        return;
    }
    rt.ctrl.ui_play_pause();
}

unsafe fn on_keydown(hwnd: HWND, rt: &Arc<Runtime>, vk: usize, lparam: LPARAM) {
    let key = vk as u16;
    if !rt.license.is_active() && (key == VK_F11 || key == VK_SPACE) {
        return;
    }
    if key == VK_F11 {
        let mut ui = rt.ui.lock().unwrap();
        toggle_fullscreen_locked(hwnd, &mut ui);
    } else if key == VK_ESCAPE {
        let mut ui = rt.ui.lock().unwrap();
        if ui.fullscreen {
            exit_fullscreen_locked(hwnd, &mut ui);
        }
    } else if key == VK_SPACE {
        space_toggle_playback(rt, lparam);
    }
}

// ---------------- 窗口过程 ----------------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(rt) = GLOBAL.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    if rt.taskbar_created_msg != 0 && msg == rt.taskbar_created_msg {
        let mut ui = rt.ui.lock().unwrap();
        ui.tray_added = false;
        add_tray(hwnd, rt, &mut ui);
        return 0;
    }
    match msg {
        WM_NCCREATE => {
            HWND_MAIN.store(hwnd as isize, Ordering::SeqCst);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CREATE => 0,
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            // ShowWindow/SetWindowPos 会同步派发 WM_SIZE，而调用方（show_ui_locked 等）
            // 可能正持有 UI 锁；这里改为异步刷新，避免同一线程重复加锁死锁。
            PostMessageW(hwnd, WM_APP_STATE, 0, 0);
            0
        }
        WM_PAINT => {
            if rt.ui.try_lock().is_err() {
                // 持有 UI 锁的同步调用路径触发的重入绘制：跳过本次，稍后重绘。
                ValidateRect(hwnd, std::ptr::null());
                return 0;
            }
            crate::ui_paint::paint_main(hwnd);
            0
        }
        WM_TIMER => {
            if rt.ui.try_lock().is_ok() {
                tick(hwnd, rt);
            }
            0
        }
        WM_MOUSEMOVE => {
            on_mouse_move(hwnd, rt, lparam);
            0
        }
        WM_LBUTTONDOWN => {
            on_lbutton_down(hwnd, rt, lparam);
            0
        }
        WM_LBUTTONUP => {
            on_lbutton_up(hwnd, rt);
            0
        }
        WM_CAPTURECHANGED => {
            // ReleaseCapture 可能在持锁路径中被同步触发；此时本线程已持有 UI 锁，
            // 用 try_lock 跳过即可（调用方在释放捕获前已清空拖动字段）。
            if let Ok(mut ui) = rt.ui.try_lock() {
                cancel_drag_locked(&mut ui);
            }
            0
        }
        WM_KEYDOWN => {
            on_keydown(hwnd, rt, wparam, lparam);
            0
        }
        WM_GETMINMAXINFO => {
            let scale = rt.ui.try_lock().map(|u| u.dpi_scale).unwrap_or(1.0);
            let s = scale.min(1.25);
            let mm = &mut *(lparam as *mut MINMAXINFO);
            mm.ptMinTrackSize.x = (860.0 * s) as i32;
            mm.ptMinTrackSize.y = (590.0 * s) as i32;
            0
        }
        WM_CLOSE => {
            let mut ui = rt.ui.lock().unwrap();
            hide_ui_to_tray_locked(hwnd, &mut ui, rt);
            0
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if wparam != 0 {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            let mut ui = rt.ui.lock().unwrap();
            remove_tray(hwnd, &mut ui);
            drop(ui);
            rt.ctrl.shutdown();
            PostQuitMessage(0);
            0
        }
        WM_COMMAND => {
            let cmd = (wparam & 0xFFFF) as u32;
            apply_command(hwnd, rt, cmd);
            0
        }
        WM_APP_TRAY => {
            let ev = (lparam as usize) & 0xFFFF;
            if ev == WM_LBUTTONUP as usize || ev == WM_LBUTTONDBLCLK as usize {
                let mut ui = rt.ui.lock().unwrap();
                show_ui_locked(hwnd, &mut ui, rt);
                drop(ui);
                tick(hwnd, rt);
            } else if ev == WM_RBUTTONUP as usize || ev == WM_CONTEXTMENU as usize {
                show_tray_menu(hwnd, rt);
            }
            0
        }
        WM_APP_SHOW => {
            {
                let mut ui = rt.ui.lock().unwrap();
                show_ui_locked(hwnd, &mut ui, rt);
            }
            tick(hwnd, rt);
            0
        }
        WM_APP_STATE => {
            tick(hwnd, rt);
            0
        }
        WM_APP_ENSURE_RENDER => {
            {
                let mut ui = rt.ui.lock().unwrap();
                let snap = rt.ctrl.snapshot();
                if snap.render_needed {
                    ui.last_render_needed = true;
                }
                if snap.render_needed && !ui.fs_auto_done {
                    ui.fs_auto_done = true;
                    if !ui.fullscreen {
                        // 收到投屏播放任务并开始播放：自动进入真全屏，无需手动点击全屏。
                        enter_fullscreen_locked(hwnd, &mut ui, true);
                    }
                }
                if !ui.user_visible && !ui.ghost {
                    ghost_show_locked(hwnd, &mut ui);
                }
                update_video_host(hwnd, &mut ui, &snap);
            }
            rt.ctrl.launch_pending();
            0
        }
        WM_APP_OPEN_CONFIG => {
            let _ = std::fs::create_dir_all(&rt.data_dir);
            open_path(&rt.data_dir);
            0
        }
        WM_APP_OPEN_LOGS => {
            let log_file = crate::config::log_dir_in(&rt.data_dir).join("receiver.log");
            if log_file.is_file() {
                open_path(&log_file);
            } else {
                let _ = std::fs::create_dir_all(&rt.data_dir);
                open_path(&rt.data_dir);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 全屏底部控制栏覆盖层的窗口过程：独立绘制在视频画面之上，并把鼠标事件转回主窗口逻辑。
unsafe extern "system" fn overlay_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(rt) = GLOBAL.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let main = main_hwnd();
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            if rt.ui.try_lock().is_err() {
                // 主线程正持有 UI 锁（如 SetWindowPos 同步派发）：先跳过本次并保留无效区域，
                // 锁释放后由系统重新派发 WM_PAINT。
                ValidateRect(hwnd, std::ptr::null());
                InvalidateRect(hwnd, std::ptr::null(), 0);
                if !main.is_null() {
                    PostMessageW(main, WM_APP_STATE, 0, 0);
                }
                return 0;
            }
            crate::ui_paint::paint_overlay(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            if !main.is_null() {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(main, &mut pt);
                let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
                tme.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
                tme.dwFlags = TME_LEAVE;
                tme.hwndTrack = hwnd;
                let _ = TrackMouseEvent(&mut tme);
                handle_mouse_move(main, rt, pt.x, pt.y);
            }
            0
        }
        WM_MOUSELEAVE => {
            if let Ok(mut ui) = rt.ui.try_lock() {
                if ui.hover != HitId::None {
                    ui.hover = HitId::None;
                    if ui.overlay_shown {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            if !main.is_null() {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(main, &mut pt);
                handle_lbutton_down(main, rt, pt.x, pt.y);
            }
            0
        }
        WM_LBUTTONUP => {
            if !main.is_null() {
                on_lbutton_up(main, rt);
            }
            0
        }
        WM_SETCURSOR => {
            let hand = rt.ui.try_lock().map(|u| u.hover != HitId::None).unwrap_or(false);
            let cur = LoadCursorW(std::ptr::null_mut(), if hand { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            1
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 暂停态中央按钮覆盖层：把鼠标移动/点击转回主窗口，点击中央圆形按钮即恢复播放。
unsafe extern "system" fn pause_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(rt) = GLOBAL.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let main = main_hwnd();
    let hit_at = |x: i32, y: i32| -> bool {
        let mut cr: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut cr);
        crate::ui_paint::pause_in_button(cr.right - cr.left, cr.bottom - cr.top, x, y)
    };
    let forward_to_main = |x: i32, y: i32, down: bool| {
        if main.is_null() {
            return;
        }
        let mut pt = POINT { x, y };
        ClientToScreen(hwnd, &mut pt);
        ScreenToClient(main, &mut pt);
        if down {
            handle_lbutton_down(main, rt, pt.x, pt.y);
        } else {
            handle_mouse_move(main, rt, pt.x, pt.y);
        }
    };
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            // 分层窗口内容由 UpdateLayeredWindow 直接提交；必须校验更新区，否则会反复收到 WM_PAINT 空转。
            let _ = ValidateRect(hwnd, std::ptr::null());
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            cursor_for_hit(if hit_at(x, y) { HitId::Play } else { HitId::None });
            forward_to_main(x, y, false);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            if hit_at(x, y) {
                cursor_for_hit(HitId::None);
                rt.ctrl.ui_play_pause();
            } else {
                forward_to_main(x, y, true);
            }
            0
        }
        WM_LBUTTONUP => 0,
        WM_SETCURSOR => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            cursor_for_hit(if hit_at(pt.x, pt.y) { HitId::Play } else { HitId::None });
            1
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 供 main 获取第二实例/退出辅助。
pub fn log_startup_info(rt: &Arc<Runtime>) {
    let ctrl = &rt.ctrl;
    let s = ctrl.snapshot();
    crate::log_info!(
        "服务端口={} 设备名={} 自动重连={} 硬解={} 缓存={}ms",
        s.http_port,
        s.config.device_name,
        s.config.reconnect_enabled,
        s.config.hardware_decode,
        s.config.network_caching_ms
    );
    let _ = Duration::from_millis(0);
}
