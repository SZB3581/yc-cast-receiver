//! SSDP 发现服务：按网卡加入 239.255.255.250:1900，回应 M-SEARCH 并周期发送 alive / 退出时 byebye。
use crate::license::LicenseManager;
use crate::util::{
    http_date, xml_escape, DEVICE_TYPE, SERVER_HEADER, SERVICE_AVT, SERVICE_CMS, SERVICE_RCS, SSDP_ADDR,
};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const MAX_AGE: u32 = 1800;
const CONFIG_ID: u32 = 1;

struct Slot {
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

pub struct SsdpService {
    shutdown: Arc<AtomicBool>,
    watcher: Option<JoinHandle<()>>,
}

impl SsdpService {
    pub fn start(http_port: u16, uuid: String, advertise_interval_secs: u64, license: Arc<LicenseManager>) -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let boot_id = Arc::new(AtomicU64::new(1));
        let interval = Duration::from_secs(advertise_interval_secs.clamp(10, 600));
        let sd = shutdown.clone();
        let uuid = uuid.clone();
        let license_w = license.clone();
        let watcher = thread::Builder::new()
            .name("ssdp-watcher".into())
            .spawn(move || {
                let mut slots: HashMap<Ipv4Addr, Slot> = HashMap::new();
                while !sd.load(Ordering::SeqCst) {
                    let ips = local_ipv4s();
                    // 移除已失效/已启动失败的网卡线程
                    let stale: Vec<Ipv4Addr> = slots
                        .iter()
                        .filter(|(ip, s)| !ips.contains(ip) || !s.ready.load(Ordering::SeqCst))
                        .map(|(ip, _)| *ip)
                        .collect();
                    for ip in stale {
                        if let Some(mut slot) = slots.remove(&ip) {
                            slot.stop.store(true, Ordering::SeqCst);
                            if let Some(h) = slot.handle.take() {
                                let _ = h.join();
                            }
                        }
                    }
                    for ip in ips {
                        if slots.contains_key(&ip) {
                            continue;
                        }
                        let stop = Arc::new(AtomicBool::new(false));
                        let ready = Arc::new(AtomicBool::new(false));
                        let s = stop.clone();
                        let r = ready.clone();
                        let u = uuid.clone();
                        let boot = boot_id.clone();
                        let lic = license_w.clone();
                        let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP));
                        let handle = thread::Builder::new()
                            .name(format!("ssdp-{}", ip))
                            .spawn(move || ssdp_worker(ip, http_port, u, interval, s, r, sock, boot, lic))
                            .ok();
                        slots.insert(ip, Slot { stop, ready, handle });
                    }
                    // 100ms 粒度等待，保证退出/网卡变化响应及时。
                    for _ in 0..5 {
                        if sd.load(Ordering::SeqCst) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
                for (_, mut slot) in slots.drain() {
                    slot.stop.store(true, Ordering::SeqCst);
                    if let Some(h) = slot.handle.take() {
                        let _ = h.join();
                    }
                }
            })
            .ok();
        Self { shutdown, watcher }
    }

    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(h) = self.watcher.take() {
            let _ = h.join();
        }
    }
}

impl Drop for SsdpService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn ssdp_worker(
    ip: Ipv4Addr,
    http_port: u16,
    uuid: String,
    interval: Duration,
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    sock_res: std::io::Result<Socket>,
    boot_id: Arc<AtomicU64>,
    license: Arc<LicenseManager>,
) {
    let sock = match sock_res {
        Ok(s) => s,
        Err(e) => {
            crate::log_warn!("SSDP {} 创建套接字失败：{}", ip, e);
            return;
        }
    };
    if let Err(e) = sock.set_reuse_address(true) {
        crate::log_warn!("SSDP {} 设置 SO_REUSEADDR 失败：{}", ip, e);
    }
    let bind_addr: SocketAddr = SocketAddr::from((ip, 1900));
    if let Err(e) = sock.bind(&bind_addr.into()) {
        crate::log_warn!("SSDP {} 绑定 1900/UDP 失败：{}（稍后重试）", ip, e);
        return;
    }
    if let Err(e) = sock.join_multicast_v4(&MULTICAST_GROUP, &ip) {
        crate::log_warn!("SSDP {} 加入组播失败：{}（稍后重试）", ip, e);
        return;
    }
    let _ = sock.set_multicast_if_v4(&ip);
    let _ = sock.set_multicast_ttl_v4(4);
    // Windows 上该选项同时影响本机回环投递：必须开启，否则同一台电脑上发出的
    // M-SEARCH（包括测试客户端与部分手机热点的回环路径）无法被本套接字收到。
    let _ = sock.set_multicast_loop_v4(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(150)));
    let udp: UdpSocket = sock.into();
    ready.store(true, Ordering::SeqCst);
    let boot = boot_id.fetch_add(1, Ordering::SeqCst) as u32;
    crate::log_info!("SSDP 已就绪：{}:1900 -> http://{}:{}/description.xml", ip, ip, http_port);

    // 仅在授权可用（试用期内或已授权）时对外通告与回应 M-SEARCH；
    // 到期/失效立即发送 byebye 并保持静默，激活成功后自动恢复通告。
    let entries = advertised_entries(&uuid);
    let mut was_licensed = false;
    let mut last_alive = Instant::now();
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        let lic = license.is_active();
        if lic && !was_licensed {
            // 两轮 alive 提高首次被发现概率。
            for round in 0..2 {
                for (nt, usn) in &entries {
                    send_alive(&udp, ip, http_port, nt, usn, boot);
                }
                if round == 0 {
                    thread::sleep(Duration::from_millis(60));
                }
            }
            last_alive = Instant::now();
            crate::log_info!("SSDP 授权可用，已开始通告：{}", ip);
        } else if !lic && was_licensed {
            for (nt, usn) in &entries {
                send_byebye(&udp, ip, nt, usn, boot);
            }
            crate::log_info!("SSDP 授权不可用，已停止通告：{}", ip);
        }
        was_licensed = lic;
        match udp.recv_from(&mut buf) {
            Ok((n, src)) => {
                if lic {
                    if let Some(text) = std::str::from_utf8(&buf[..n]).ok() {
                        handle_msearch(&udp, text, src, ip, http_port, &uuid, boot);
                    }
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => thread::sleep(Duration::from_millis(40)),
        }
        if lic && last_alive.elapsed() >= interval {
            for (nt, usn) in &entries {
                send_alive(&udp, ip, http_port, nt, usn, boot);
            }
            last_alive = Instant::now();
        }
    }
    for (nt, usn) in &entries {
        send_byebye(&udp, ip, nt, usn, boot);
    }
    crate::log_info!("SSDP 已停止：{}", ip);
}

/// 返回 (NT/ST, USN) 列表。
fn advertised_entries(uuid: &str) -> Vec<(String, String)> {
    let base = format!("uuid:{}", uuid);
    vec![
        ("upnp:rootdevice".to_string(), format!("{}::upnp:rootdevice", base)),
        (base.clone(), base.clone()),
        (DEVICE_TYPE.to_string(), format!("{}::{}", base, DEVICE_TYPE)),
        (SERVICE_AVT.to_string(), format!("{}::{}", base, SERVICE_AVT)),
        (SERVICE_RCS.to_string(), format!("{}::{}", base, SERVICE_RCS)),
        (SERVICE_CMS.to_string(), format!("{}::{}", base, SERVICE_CMS)),
    ]
}

fn matching_entries(uuid: &str, st: &str) -> Vec<(String, String)> {
    let all = advertised_entries(uuid);
    if st.eq_ignore_ascii_case("ssdp:all") {
        return all;
    }
    let st_l = st.to_ascii_lowercase();
    all.into_iter()
        .filter(|(nt, _)| nt.to_ascii_lowercase() == st_l)
        .collect()
}

fn parse_headers(datagram: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in datagram.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            out.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    out
}

fn handle_msearch(
    udp: &UdpSocket,
    datagram: &str,
    src: SocketAddr,
    ip: Ipv4Addr,
    http_port: u16,
    uuid: &str,
    boot: u32,
) {
    let first = datagram.lines().next().unwrap_or("").trim();
    if !first.to_ascii_uppercase().starts_with("M-SEARCH ") {
        return;
    }
    let headers = parse_headers(datagram);
    let man = headers.get("man").map(String::as_str).unwrap_or("");
    if !man.to_ascii_lowercase().contains("ssdp:discover") {
        return;
    }
    let st = match headers.get("st") {
        Some(s) => s.trim().to_string(),
        None => return,
    };
    let matches = matching_entries(uuid, &st);
    if matches.is_empty() {
        return;
    }
    let location = format!("http://{}:{}/description.xml", ip, http_port);
    for (nt, usn) in matches {
        let resp = format!(
            "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age={}\r\nDATE: {}\r\nEXT:\r\nLOCATION: {}\r\nSERVER: {}\r\nST: {}\r\nUSN: {}\r\nBOOTID.UPNP.ORG: {}\r\nCONFIGID.UPNP.ORG: {}\r\n\r\n",
            MAX_AGE,
            http_date(),
            location,
            SERVER_HEADER,
            nt,
            usn,
            boot,
            CONFIG_ID
        );
        if let Err(e) = udp.send_to(resp.as_bytes(), src) {
            crate::log_warn!("SSDP {} 回复 {} 失败：{}", ip, src, e);
        }
    }
}

fn send_alive(udp: &UdpSocket, ip: Ipv4Addr, http_port: u16, nt: &str, usn: &str, boot: u32) {
    let location = format!("http://{}:{}/description.xml", ip, http_port);
    let msg = format!(
        "NOTIFY * HTTP/1.1\r\nHOST: {}\r\nCACHE-CONTROL: max-age={}\r\nLOCATION: {}\r\nNT: {}\r\nNTS: ssdp:alive\r\nSERVER: {}\r\nUSN: {}\r\nBOOTID.UPNP.ORG: {}\r\nCONFIGID.UPNP.ORG: {}\r\n\r\n",
        SSDP_ADDR, MAX_AGE, location, nt, SERVER_HEADER, usn, boot, CONFIG_ID
    );
    let _ = udp.send_to(msg.as_bytes(), SSDP_ADDR);
}

fn send_byebye(udp: &UdpSocket, _ip: Ipv4Addr, nt: &str, usn: &str, boot: u32) {
    let msg = format!(
        "NOTIFY * HTTP/1.1\r\nHOST: {}\r\nNT: {}\r\nNTS: ssdp:byebye\r\nUSN: {}\r\nBOOTID.UPNP.ORG: {}\r\nCONFIGID.UPNP.ORG: {}\r\n\r\n",
        SSDP_ADDR, nt, usn, boot, CONFIG_ID
    );
    let _ = udp.send_to(msg.as_bytes(), SSDP_ADDR);
}

/// 当前可用 IPv4 地址（排除回环与 169.254 链路本地地址）。
pub fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    if let Ok(list) = if_addrs::get_if_addrs() {
        for iface in list {
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                if v4.ip.is_loopback() || v4.ip.is_link_local() || v4.ip.is_unspecified() {
                    continue;
                }
                if !ips.contains(&v4.ip) {
                    ips.push(v4.ip);
                }
            }
        }
    }
    ips.sort();
    ips
}

pub fn primary_ipv4() -> Option<Ipv4Addr> {
    // 通过一次不发包的 UDP connect 让系统选出默认出口地址。
    if let Ok(s) = UdpSocket::bind(("0.0.0.0", 0)) {
        if s.connect("223.5.5.5:80").is_ok() {
            if let Ok(addr) = s.local_addr() {
                if let std::net::IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        return Some(v4);
                    }
                }
            }
        }
    }
    local_ipv4s().into_iter().next()
}

#[allow(dead_code)]
fn _unused(s: &str) -> String {
    xml_escape(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_matching() {
        let uuid = "11111111-2222-4333-8444-555555555555";
        assert_eq!(matching_entries(uuid, "ssdp:all").len(), 6);
        assert_eq!(matching_entries(uuid, DEVICE_TYPE).len(), 1);
        assert_eq!(matching_entries(uuid, &format!("uuid:{}", uuid)).len(), 1);
        assert_eq!(matching_entries(uuid, SERVICE_AVT)[0].1, format!("uuid:{}::{}", uuid, SERVICE_AVT));
        assert!(matching_entries(uuid, "urn:unknown").is_empty());
    }
}
