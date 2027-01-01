#![windows_subsystem = "windows"]

mod autostart;
mod config;
mod controller;
mod events;
mod identity;
mod license;
mod logging;
mod player_worker;
mod ssdp;
mod ui_paint;
mod upnp;
mod util;
mod win_ui;

use crate::config::{config_path_in, log_dir_in, Config};
use crate::controller::Controller;
use crate::events::EventManager;
use crate::ssdp::SsdpService;
use crate::util::{APP_NAME, APP_VERSION};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, MessageBoxW, PostMessageW, SetProcessDPIAware, MB_ICONERROR, MB_OK, SW_SHOW};

#[derive(Default)]
struct Args {
    show: bool,
    first_run: bool,
    no_autostart: bool,
    config_dir: Option<PathBuf>,
    http_port: Option<u16>,
    worker: bool,
    hwnd: isize,
    vlc_dir: Option<PathBuf>,
    caching_ms: u32,
    hardware_decode: bool,
    version: bool,
    license_info: bool,
    activate: Option<String>,
}

fn parse_args() -> Args {
    let mut a = Args { caching_ms: 1200, hardware_decode: true, ..Default::default() };
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--show" => a.show = true,
            "--first-run" => a.first_run = true,
            "--no-autostart" | "--autostart" => a.no_autostart = true,
            "--config-dir" => {
                if i + 1 < raw.len() {
                    a.config_dir = Some(PathBuf::from(&raw[i + 1]));
                    i += 1;
                }
            }
            "--port" | "--http-port" => {
                if i + 1 < raw.len() {
                    a.http_port = raw[i + 1].parse().ok();
                    i += 1;
                }
            }
            "--player-worker" => a.worker = true,
            "--hwnd" => {
                if i + 1 < raw.len() {
                    a.hwnd = raw[i + 1].parse().unwrap_or(0);
                    i += 1;
                }
            }
            "--vlc-dir" => {
                if i + 1 < raw.len() {
                    a.vlc_dir = Some(PathBuf::from(&raw[i + 1]));
                    i += 1;
                }
            }
            "--caching-ms" => {
                if i + 1 < raw.len() {
                    a.caching_ms = raw[i + 1].parse().unwrap_or(1200);
                    i += 1;
                }
            }
            "--hardware-decode" => {
                if i + 1 < raw.len() {
                    a.hardware_decode = raw[i + 1] != "0";
                    i += 1;
                }
            }
            "--license-info" | "--license-status" => a.license_info = true,
            "--activate" => {
                if i + 1 < raw.len() {
                    a.activate = Some(raw[i + 1].clone());
                    i += 1;
                }
            }
            "--version" => a.version = true,
            "--help" | "-h" => {}
            _ => {}
        }
        i += 1;
    }
    a
}

fn main() {
    let args = parse_args();
    if args.version {
        // 付费上架/发布核对用：输出完整应用名与版本号（GUI 子系统程序在控制台重定向时可见）。
        println!("{} {}", APP_NAME, APP_VERSION);
        return;
    }
    // 授权命令行（脚本、运维与自动化测试使用，不创建窗口）：
    //   --license-info                 输出本机机器码、授权状态与到期日（JSON 一行）
    //   --activate <授权码>            校验并写入授权码，成功退出码 0，失败 2
    if args.license_info || args.activate.is_some() {
        let data_dir = args.config_dir.clone().unwrap_or_else(config::default_data_dir);
        let _ = fs::create_dir_all(&data_dir);
        logging::init(&log_dir_in(&data_dir));
        let mgr = license::LicenseManager::init(&data_dir, args.config_dir.is_none());
        if let Some(code) = &args.activate {
            let res = mgr.activate(code);
            let v = mgr.view();
            let out = match &res {
                Ok(_) => license_json(&v, true, None),
                Err(e) => license_json(&v, false, Some(e)),
            };
            println!("{}", out);
            if res.is_err() {
                std::process::exit(2);
            }
            return;
        }
        println!("{}", license_json(&mgr.view(), true, None));
        return;
    }
    if args.worker {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("YCCastReceiver.exe"));
        let vlc_dir = args
            .vlc_dir
            .unwrap_or_else(|| controller::resolve_vlc_dir(&exe));
        let code = player_worker::worker_main(player_worker::WorkerOptions {
            hwnd: args.hwnd,
            vlc_dir,
            caching_ms: args.caching_ms,
            hardware_decode: args.hardware_decode,
        });
        std::process::exit(code);
    }
    unsafe {
        let _ = SetProcessDPIAware();
    }
    if let Err(e) = run_app(args) {
        crate::logging::error(&format!("启动失败：{}", e));
        let text = win_ui::wide(&format!("{} 启动失败：\n{}\n\n可查看日志或重新安装本软件。", APP_NAME, e));
        let cap = win_ui::wide(APP_NAME);
        unsafe {
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}

fn license_json(v: &license::LicenseView, ok: bool, error: Option<&str>) -> String {
    let mut obj = serde_json::json!({
        "ok": ok,
        "machine_code": v.machine_code,
        "state": v.state.as_str(),
        "active": v.active,
        "days_left": v.days_left,
        "trial_days": v.trial_days,
        "expire": v.expire_date(),
        "trial_end": v.trial_end_date(),
        "licensed_expire": v.licensed_expire_date(),
        "reason": v.reason,
        "version": APP_VERSION,
    });
    if let Some(e) = error {
        obj["error"] = serde_json::Value::String(e.to_string());
    }
    obj.to_string()
}

fn run_app(args: Args) -> Result<(), String> {
    let data_dir = args.config_dir.clone().unwrap_or_else(config::default_data_dir);
    fs::create_dir_all(&data_dir).map_err(|e| format!("无法创建数据目录 {}：{}", data_dir.display(), e))?;
    logging::init(&log_dir_in(&data_dir));

    // 单实例：重复启动时唤起已运行实例的主界面（开机自启参数下静默退出）。
    let mutex_name = win_ui::wide("Local\\YCCastReceiver_SingleInstance_v1");
    let mutex = unsafe { CreateMutexW(std::ptr::null_mut(), 1, mutex_name.as_ptr()) };
    if !mutex.is_null() {
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already {
            if !args.no_autostart {
                let cls = win_ui::wide(win_ui::MAIN_CLASS);
                let hwnd = unsafe { FindWindowW(cls.as_ptr(), std::ptr::null()) };
                if !hwnd.is_null() {
                    unsafe {
                        PostMessageW(hwnd, crate::controller::WM_APP_SHOW, 0, 0);
                    }
                }
            }
            return Ok(());
        }
    }

    let config_path = config_path_in(&data_dir);
    let (mut cfg, created) = Config::load_or_create(&config_path);
    if let Some(p) = args.http_port {
        if p >= 1024 {
            cfg.http_port = p;
        }
    }
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("YCCastReceiver.exe"));

    // 自启同步：仅操作当前用户 HKCU Run；测试可用 --no-autostart 隔离。
    if !args.no_autostart {
        if let Err(e) = autostart::apply(cfg.auto_start, &exe_path) {
            crate::log_warn!("同步开机自启注册表项失败：{}", e);
        }
    }

    // 离线授权 / 7 天免费试用（与 config.json 分离存放于 license.dat，DPAPI 加密）。
    let license = license::LicenseManager::init(&data_dir, args.config_dir.is_none());
    if !license.is_active() {
        crate::log_warn!("当前授权不可用：{}；投屏服务将锁定直至重新授权", license.view().short_status());
    }
    let uuid = identity::load_or_create_uuid(&data_dir.join("identity.txt"));
    let (listener, actual_port) = upnp::bind_http(cfg.http_port)
        .map_err(|e| format!("HTTP 端口绑定失败（起始端口 {}）：{}", cfg.http_port, e))?;
    if actual_port != cfg.http_port {
        crate::log_warn!("端口 {} 不可用，已改用 {}；请在防火墙中放行本程序", cfg.http_port, actual_port);
    }
    let events = Arc::new(EventManager::new());
    let ctrl = Controller::new(
        cfg.clone(),
        uuid.clone(),
        actual_port,
        data_dir.clone(),
        config_path.clone(),
        events,
        license.clone(),
    );
    controller::register_controller(&ctrl);
    let local_ip = ssdp::primary_ipv4().map(|ip| ip.to_string()).unwrap_or_default();
    // 仅 --first-run（安装完成后首次启动）或旧配置损坏重建时显示一次性就绪气泡。
    let first_run = args.first_run || created;
    let rt = win_ui::Runtime::new(ctrl.clone(), data_dir.clone(), args.show, first_run, local_ip, license.clone());

    crate::log_info!(
        "{} v{} 启动；设备名称=「{}」；数据目录={}；端口={}；参数 show={} first_run={} no_autostart={}",
        APP_NAME,
        APP_VERSION,
        cfg.device_name,
        data_dir.display(),
        actual_port,
        args.show,
        args.first_run,
        args.no_autostart
    );
    crate::log_info!(
        "配置：自动重连={} 最大次数={} 首帧超时={}s 卡顿超时={}s 缓存={}ms 硬解={} 自启={}",
        cfg.reconnect_enabled,
        cfg.reconnect_max_attempts,
        cfg.media_open_timeout_secs,
        cfg.stall_timeout_secs,
        cfg.network_caching_ms,
        cfg.hardware_decode,
        cfg.auto_start
    );

    let ssdp_holder: Arc<Mutex<Option<SsdpService>>> = Arc::new(Mutex::new(None));
    let holder = ssdp_holder.clone();
    let ctrl_hook = ctrl.clone();
    let uuid_hook = uuid.clone();
    let license_hook = license.clone();
    let advertise = cfg.advertise_interval_secs;
    let on_ready = move || {
        // HTTP 服务
        let http_ctrl = ctrl_hook.clone();
        thread::Builder::new()
            .name("upnp-http-accept".into())
            .spawn(move || upnp::serve(listener, http_ctrl))
            .ok();
        // SSDP 发现
        let s = SsdpService::start(actual_port, uuid_hook.clone(), advertise, license_hook.clone());
        *holder.lock().unwrap() = Some(s);
        // 看门狗：每 250ms 检查首帧超时/播放卡死/待执行重连
        let wd = ctrl_hook.clone();
        thread::Builder::new()
            .name("watchdog".into())
            .spawn(move || {
                while !wd.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
                    wd.watchdog_tick();
                    thread::sleep(Duration::from_millis(250));
                }
            })
            .ok();
        crate::log_info!(
            "服务已启动，等待手机发现设备「{}」（授权状态：{}）",
            ctrl_hook.device_name(),
            license_hook.view().short_status()
        );
    };

    let result = win_ui::run(rt.clone(), on_ready);
    // 退出清理：停播、发送 SSDP byebye、释放托盘。
    ctrl.shutdown();
    if let Some(s) = ssdp_holder.lock().unwrap().take() {
        drop(s);
    }
    crate::log_info!("程序退出");
    let _ = exe_path;
    result
}
