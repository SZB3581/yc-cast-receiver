//! 独立播放子进程（由主进程以 `--player-worker` 启动）。
//! 仅在投屏播放期间存在：通过 stdin/stdout 的 JSON 行协议接收命令、上报事件；
//! 停止/结束后进程退出，libVLC 及其内存全部释放，主进程空闲时不加载播放内核。
use crate::logging;
use serde_json::{json, Value};
use std::ffi::{c_char, c_int, c_void, CString};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

type LibvlcNew = unsafe extern "C" fn(c_int, *const *const c_char) -> *mut c_void;
type LibvlcRelease = unsafe extern "C" fn(*mut c_void);
type MpNew = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type MpRelease = unsafe extern "C" fn(*mut c_void);
type MediaNewLocation = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type MediaAddOption = unsafe extern "C" fn(*mut c_void, *const c_char);
type MediaRelease = unsafe extern "C" fn(*mut c_void);
type MpSetMedia = unsafe extern "C" fn(*mut c_void, *mut c_void);
type MpSetHwnd = unsafe extern "C" fn(*mut c_void, *mut c_void);
type MpPlay = unsafe extern "C" fn(*mut c_void) -> c_int;
type MpSetPause = unsafe extern "C" fn(*mut c_void, c_int);
type MpStop = unsafe extern "C" fn(*mut c_void);
type MpSetTime = unsafe extern "C" fn(*mut c_void, i64);
type AudioSetVolume = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type AudioSetMute = unsafe extern "C" fn(*mut c_void, c_int);
type MpEventManager = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type EventAttach = unsafe extern "C" fn(*mut c_void, c_int, VlcEventCb, *mut c_void) -> c_int;
type EventDetach = unsafe extern "C" fn(*mut c_void, c_int, VlcEventCb, *mut c_void);
type GetVersion = unsafe extern "C" fn() -> *const c_char;
type MpGetState = unsafe extern "C" fn(*mut c_void) -> c_int;

type VlcEventCb = unsafe extern "C" fn(*const VlcEvent, *mut c_void);

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[repr(C)]
struct VlcEvent {
    // libvlc_event_t 布局（64 位）：int type; 4 字节对齐填充; void *p_obj; union u;
    etype: c_int,
    _pad: c_int,
    _p_obj: *mut c_void,
    data: [u8; 64],
}

struct VlcApi {
    _module: HMODULE,
    new: LibvlcNew,
    release: LibvlcRelease,
    mp_new: MpNew,
    mp_release: MpRelease,
    media_new_location: MediaNewLocation,
    media_add_option: MediaAddOption,
    media_release: MediaRelease,
    mp_set_media: MpSetMedia,
    mp_set_hwnd: MpSetHwnd,
    mp_play: MpPlay,
    mp_set_pause: MpSetPause,
    mp_stop: MpStop,
    mp_set_time: MpSetTime,
    audio_set_volume: AudioSetVolume,
    audio_set_mute: AudioSetMute,
    mp_event_manager: MpEventManager,
    event_attach: EventAttach,
    event_detach: EventDetach,
    get_version: GetVersion,
    mp_get_state: MpGetState,
}

static OUT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn emit(v: Value) {
    let lock = OUT_LOCK.get_or_init(|| Mutex::new(()));
    if let Ok(_g) = lock.lock() {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "{}", v);
        let _ = out.flush();
    }
}

fn vlc_err(msg: &str) {
    emit(json!({"ev":"log","level":"warn","msg":msg}));
    logging::warn(&format!("worker: {}", msg));
}

unsafe extern "C" fn vlc_event_cb(ev: *const VlcEvent, _ud: *mut c_void) {
    if ev.is_null() {
        return;
    }
    let etype = (*ev).etype;
    let data = (*ev).data;
    match etype {
        259 => {
            let cache = f32::from_ne_bytes([data[0], data[1], data[2], data[3]]);
            emit(json!({"ev":"buffering","cache":cache}));
        }
        260 => emit(json!({"ev":"playing"})),
        261 => emit(json!({"ev":"paused"})),
        262 => emit(json!({"ev":"stopped"})),
        265 => emit(json!({"ev":"ended"})),
        266 => emit(json!({"ev":"error"})),
        267 => {
            let ms = i64::from_ne_bytes(data[0..8].try_into().unwrap_or([0; 8]));
            emit(json!({"ev":"time","ms":ms}));
        }
        273 => {
            let ms = i64::from_ne_bytes(data[0..8].try_into().unwrap_or([0; 8]));
            emit(json!({"ev":"length","ms":ms}));
        }
        _ => {}
    }
}

unsafe fn load_sym<T: Copy>(module: HMODULE, name: &[u8]) -> Result<T, String> {
    let cname = CString::new(name).map_err(|_| "符号名包含 NUL".to_string())?;
    match GetProcAddress(module, cname.as_ptr() as *const u8) {
        Some(f) => {
            let raw: isize = std::mem::transmute(f);
            Ok(std::mem::transmute_copy::<isize, T>(&raw))
        }
        None => Err(format!("缺少 libVLC 符号 {}", String::from_utf8_lossy(name))),
    }
}

fn load_api(vlc_dir: &Path) -> Result<VlcApi, String> {
    let dll = vlc_dir.join("libvlc.dll");
    if !dll.is_file() {
        return Err(format!("找不到播放内核：{}", dll.display()));
    }
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![vlc_dir.to_path_buf()];
    paths.extend(std::env::split_paths(&old_path));
    if let Ok(joined) = std::env::join_paths(paths) {
        std::env::set_var("PATH", joined);
    }
    std::env::set_var("VLC_PLUGIN_PATH", vlc_dir.join("plugins"));
    // 让 libvlccore 的依赖优先从随包目录加载。
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW;
        let wide: Vec<u16> = vlc_dir.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            SetDllDirectoryW(wide.as_ptr());
        }
    }
    let dll_w: Vec<u16> = dll.as_os_str().encode_wide().chain(Some(0)).collect();
    let module = unsafe { LoadLibraryW(dll_w.as_ptr()) };
    if module.is_null() {
        return Err(format!("加载 libvlc.dll 失败（错误码 {}）：{}", std::io::Error::last_os_error().raw_os_error().unwrap_or(0), dll.display()));
    }
    unsafe {
        Ok(VlcApi {
            new: load_sym(module, b"libvlc_new")?,
            release: load_sym(module, b"libvlc_release")?,
            mp_new: load_sym(module, b"libvlc_media_player_new")?,
            mp_release: load_sym(module, b"libvlc_media_player_release")?,
            media_new_location: load_sym(module, b"libvlc_media_new_location")?,
            media_add_option: load_sym(module, b"libvlc_media_add_option")?,
            media_release: load_sym(module, b"libvlc_media_release")?,
            mp_set_media: load_sym(module, b"libvlc_media_player_set_media")?,
            mp_set_hwnd: load_sym(module, b"libvlc_media_player_set_hwnd")?,
            mp_play: load_sym(module, b"libvlc_media_player_play")?,
            mp_set_pause: load_sym(module, b"libvlc_media_player_set_pause")?,
            mp_stop: load_sym(module, b"libvlc_media_player_stop")?,
            mp_set_time: load_sym(module, b"libvlc_media_player_set_time")?,
            audio_set_volume: load_sym(module, b"libvlc_audio_set_volume")?,
            audio_set_mute: load_sym(module, b"libvlc_audio_set_mute")?,
            mp_event_manager: load_sym(module, b"libvlc_media_player_event_manager")?,
            event_attach: load_sym(module, b"libvlc_event_attach")?,
            event_detach: load_sym(module, b"libvlc_event_detach")?,
            get_version: load_sym(module, b"libvlc_get_version")?,
            mp_get_state: load_sym(module, b"libvlc_media_player_get_state")?,
            _module: module,
        })
    }
}

use std::os::windows::ffi::OsStrExt;

pub struct WorkerOptions {
    pub hwnd: isize,
    pub vlc_dir: std::path::PathBuf,
    pub caching_ms: u32,
    pub hardware_decode: bool,
}

pub fn worker_main(opt: WorkerOptions) -> i32 {
    logging::init(&std::env::temp_dir().join("YCCastWorker"));
    let api = match load_api(&opt.vlc_dir) {
        Ok(a) => a,
        Err(e) => {
            vlc_err(&e);
            emit(json!({"ev":"fatal","msg":e}));
            return 2;
        }
    };
    unsafe {
        let ver = (api.get_version)();
        if !ver.is_null() {
            let s = std::ffi::CStr::from_ptr(ver).to_string_lossy().to_string();
            logging::info(&format!("worker: libVLC {}", s));
        }
    }

    let mut args: Vec<String> = vec![
        "--intf=dummy".into(),
        "--no-video-title-show".into(),
        "--no-snapshot-preview".into(),
        "--no-osd".into(),
        "--quiet".into(),
        "--no-plugins-cache".into(),
        "--drop-late-frames".into(),
        "--skip-frames".into(),
        format!("--network-caching={}", opt.caching_ms.clamp(200, 8000)),
        "--file-caching=1000".into(),
        if opt.hardware_decode {
            "--avcodec-hw=any".into()
        } else {
            "--avcodec-hw=none".into()
        },
    ];
    // 低配机器上关闭视频输出滤镜链中不必要的文字渲染开销。
    args.push("--no-video-title-show".into());
    let c_args: Vec<CString> = args
        .iter()
        .filter_map(|a| CString::new(a.as_str()).ok())
        .collect();
    let c_ptrs: Vec<*const c_char> = c_args.iter().map(|c| c.as_ptr()).collect();
    let inst = unsafe { (api.new)(c_ptrs.len() as c_int, c_ptrs.as_ptr()) };
    if inst.is_null() {
        vlc_err("libvlc_new 返回空，播放内核初始化失败");
        emit(json!({"ev":"fatal","msg":"libvlc_new failed"}));
        return 3;
    }
    let mp = unsafe { (api.mp_new)(inst) };
    if mp.is_null() {
        vlc_err("libvlc_media_player_new 返回空");
        unsafe { (api.release)(inst) };
        emit(json!({"ev":"fatal","msg":"media player alloc failed"}));
        return 4;
    }
    unsafe {
        (api.mp_set_hwnd)(mp, opt.hwnd as *mut c_void);
        let em = (api.mp_event_manager)(mp);
        if !em.is_null() {
            for t in [259, 260, 261, 262, 265, 266, 267, 273] {
                (api.event_attach)(em, t, vlc_event_cb, std::ptr::null_mut());
            }
        }
        (api.audio_set_mute)(mp, 0);
    }
    emit(json!({"ev":"ready"}));

    let mut current_volume = 80i32;
    let mut current_mute = false;
    let mut requested_quit = false;
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            // 主进程已退出（stdin 管道断开）：立即结束进程，避免留下孤儿 libVLC 窗口/音频占用。
            Err(_) => break,
        };
        let cmd: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match cmd.get("cmd").and_then(Value::as_str).unwrap_or("") {
            "play" => {
                let url = cmd.get("url").and_then(Value::as_str).unwrap_or("");
                let start_ms = cmd.get("start_ms").and_then(Value::as_i64).unwrap_or(0).max(0);
                if let Some(v) = cmd.get("volume").and_then(Value::as_i64) {
                    current_volume = v.clamp(0, 100) as i32;
                }
                if let Some(m) = cmd.get("mute").and_then(Value::as_bool) {
                    current_mute = m;
                }
                let c_url = match CString::new(url) {
                    Ok(c) => c,
                    Err(_) => {
                        emit(json!({"ev":"error"}));
                        continue;
                    }
                };
                unsafe {
                    (api.mp_stop)(mp);
                    let media = (api.media_new_location)(inst, c_url.as_ptr());
                    if media.is_null() {
                        emit(json!({"ev":"error"}));
                        continue;
                    }
                    let mut options: Vec<String> = vec![
                        format!(":network-caching={}", opt.caching_ms.clamp(200, 8000)),
                        ":http-reconnect=true".into(),
                    ];
                    if start_ms > 0 {
                        options.push(format!(":start-time={:.3}", start_ms as f64 / 1000.0));
                    }
                    for o in &options {
                        if let Ok(c) = CString::new(o.as_str()) {
                            (api.media_add_option)(media, c.as_ptr());
                        }
                    }
                    (api.mp_set_media)(mp, media);
                    (api.media_release)(media);
                    (api.audio_set_volume)(mp, current_volume);
                    (api.audio_set_mute)(mp, if current_mute { 1 } else { 0 });
                    let rc = (api.mp_play)(mp);
                    if rc != 0 {
                        emit(json!({"ev":"error"}));
                    } else {
                        emit(json!({"ev":"opening"}));
                    }
                }
            }
            "pause" => unsafe {
                (api.mp_set_pause)(mp, 1);
            },
            "resume" => unsafe {
                (api.mp_set_pause)(mp, 0);
            },
            "stop" => unsafe {
                (api.mp_stop)(mp);
            },
            "seek" => {
                let ms = cmd.get("ms").and_then(Value::as_i64).unwrap_or(0).max(0);
                unsafe {
                    (api.mp_set_time)(mp, ms);
                }
            }
            "volume" => {
                current_volume = cmd.get("volume").and_then(Value::as_i64).unwrap_or(80).clamp(0, 100) as i32;
                unsafe {
                    (api.audio_set_volume)(mp, current_volume);
                }
            }
            "mute" => {
                current_mute = cmd.get("mute").and_then(Value::as_bool).unwrap_or(false);
                unsafe {
                    (api.audio_set_mute)(mp, if current_mute { 1 } else { 0 });
                }
            }
            "quit" => {
                requested_quit = true;
                break;
            }
            _ => {}
        }
    }
    if !requested_quit {
        // 未收到优雅退出命令（主进程消失/管道断开）：不做可能阻塞的 libVLC 清理，直接退出由系统回收。
        std::process::exit(0);
    }
    // 退出前尽量优雅释放，避免残留音频设备句柄；超时由主进程兜底终止。
    unsafe {
        (api.mp_stop)(mp);
        let em = (api.mp_event_manager)(mp);
        if !em.is_null() {
            for t in [259, 260, 261, 262, 265, 266, 267, 273] {
                (api.event_detach)(em, t, vlc_event_cb, std::ptr::null_mut());
            }
        }
        (api.mp_release)(mp);
        (api.release)(inst);
    }
    let _ = api.mp_get_state;
    0
}
