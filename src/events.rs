//! GENA 事件订阅：SUBSCRIBE / 续订 / 取消，以及向手机控制端回送 LastChange NOTIFY。
use crate::util::{http_date, parse_http_url, xml_escape, SERVER_HEADER};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventService {
    Avt,
    Rcs,
}

#[derive(Clone)]
struct Sub {
    service: EventService,
    callbacks: Vec<String>,
    expires_at: Instant,
    seq: u32,
}

struct EventJob {
    callbacks: Vec<String>,
    sid: String,
    seq: u32,
    body: String,
}

pub struct EventManager {
    subs: Mutex<HashMap<String, Sub>>,
    tx: Sender<EventJob>,
    counter: AtomicU64,
}

impl EventManager {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<EventJob>();
        thread::Builder::new()
            .name("gena-notify".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    for cb in &job.callbacks {
                        send_notify(cb, &job.sid, job.seq, &job.body);
                    }
                }
            })
            .ok();
        Self {
            subs: Mutex::new(HashMap::new()),
            tx,
            counter: AtomicU64::new(1),
        }
    }

    pub fn subscribe(&self, service: EventService, callbacks: Vec<String>, timeout_secs: u64) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
        let sid = format!(
            "uuid:yc-{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
            (now >> 16) as u32,
            (now & 0xffff) as u16,
            n & 0xfff,
            (n.wrapping_mul(2654435761) >> 8) & 0xfff,
            n & 0xffffffffffff
        );
        if let Ok(mut map) = self.subs.lock() {
            map.retain(|_, s| s.expires_at > Instant::now());
            map.insert(
                sid.clone(),
                Sub {
                    service,
                    callbacks,
                    expires_at: Instant::now() + Duration::from_secs(timeout_secs),
                    seq: 0,
                },
            );
        }
        sid
    }

    pub fn renew(&self, sid: &str, timeout_secs: u64) -> bool {
        if let Ok(mut map) = self.subs.lock() {
            if let Some(s) = map.get_mut(sid) {
                s.expires_at = Instant::now() + Duration::from_secs(timeout_secs);
                return true;
            }
        }
        false
    }

    pub fn unsubscribe(&self, sid: &str) -> bool {
        if let Ok(mut map) = self.subs.lock() {
            return map.remove(sid).is_some();
        }
        false
    }

    pub fn broadcast(&self, service: EventService, event_xml: &str) {
        let body = build_propertyset(event_xml);
        let now = Instant::now();
        if let Ok(mut map) = self.subs.lock() {
            map.retain(|_, s| s.expires_at > now);
            for (sid, sub) in map.iter_mut() {
                if sub.service != service {
                    continue;
                }
                sub.seq = sub.seq.wrapping_add(1);
                let _ = self.tx.send(EventJob {
                    callbacks: sub.callbacks.clone(),
                    sid: sid.clone(),
                    seq: sub.seq,
                    body: body.clone(),
                });
            }
        }
    }
}

fn build_propertyset(event_xml: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\"><e:property><LastChange>{}</LastChange></e:property></e:propertyset>",
        xml_escape(event_xml)
    )
}

pub fn build_avt_event(
    transport_state: &str,
    status: &str,
    uri: &str,
    meta: &str,
    title: &str,
    duration_ms: i64,
    next_uri: &str,
    next_meta: &str,
    actions: &str,
) -> String {
    format!(
        "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/AVT/\"><InstanceID val=\"0\"><TransportState val=\"{}\"/><TransportStatus val=\"{}\"/><AVTransportURI val=\"{}\"/><AVTransportURIMetaData val=\"{}\"/><CurrentTrackURI val=\"{}\"/><CurrentTrackMetaData val=\"{}\"/><CurrentTrackDuration val=\"{}\"/><CurrentMediaDuration val=\"{}\"/><NextAVTransportURI val=\"{}\"/><NextAVTransportURIMetaData val=\"{}\"/><CurrentTransportActions val=\"{}\"/><CurrentPlayMode val=\"NORMAL\"/></InstanceID></Event>",
        xml_escape(transport_state),
        xml_escape(status),
        xml_escape(uri),
        xml_escape(meta),
        xml_escape(uri),
        xml_escape(if title.is_empty() { uri } else { title }),
        crate::util::format_upnp_time(duration_ms),
        crate::util::format_upnp_time(duration_ms),
        xml_escape(next_uri),
        xml_escape(next_meta),
        xml_escape(actions),
    )
}

pub fn build_rcs_event(volume: i32, mute: bool) -> String {
    format!(
        "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/RCS/\"><InstanceID val=\"0\"><PresetNameList val=\"FactoryDefaults\"/><Volume channel=\"Master\" val=\"{}\"/><Mute channel=\"Master\" val=\"{}\"/></InstanceID></Event>",
        volume.clamp(0, 100),
        if mute { 1 } else { 0 }
    )
}

fn send_notify(callback: &str, sid: &str, seq: u32, body: &str) {
    let parsed = match parse_http_url(callback) {
        Some(p) => p,
        None => return,
    };
    if parsed.scheme != "http" {
        return;
    }
    let host = parsed.host.trim_start_matches('[').trim_end_matches(']');
    let addr: Option<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        Some(SocketAddr::new(ip, parsed.port))
    } else {
        (host, parsed.port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut it| it.next())
    };
    let addr = match addr {
        Some(a) => a,
        None => return,
    };
    let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(1200)) {
        Ok(s) => s,
        Err(_) => return,
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let host_header = if parsed.port == 80 {
        host.to_string()
    } else {
        format!("{}:{}", host, parsed.port)
    };
    let body_bytes = body.as_bytes();
    let req = format!(
        "NOTIFY {} HTTP/1.1\r\nHOST: {}\r\nDATE: {}\r\nCONTENT-TYPE: text/xml; charset=\"utf-8\"\r\nCONTENT-LENGTH: {}\r\nNT: upnp:event\r\nNTS: upnp:propchange\r\nSID: {}\r\nSEQ: {}\r\nSERVER: {}\r\nCONNECTION: close\r\n\r\n",
        parsed.path,
        host_header,
        http_date(),
        body_bytes.len(),
        sid,
        seq,
        SERVER_HEADER
    );
    if stream.write_all(req.as_bytes()).is_err() || stream.write_all(body_bytes).is_err() {
        return;
    }
    let _ = stream.flush();
    let mut buf = [0u8; 64];
    let _ = stream.read(&mut buf);
}

pub fn parse_callbacks(header: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = header;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        if let Some(end) = rest.find('>') {
            let url = rest[..end].trim();
            if url.to_ascii_lowercase().starts_with("http://") {
                out.push(url.to_string());
            }
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    out
}

pub fn parse_timeout(header: Option<&str>) -> u64 {
    match header {
        Some(h) => {
            let h = h.trim();
            if let Some(secs) = h.strip_prefix("Second-").or_else(|| h.strip_prefix("second-")) {
                if secs.eq_ignore_ascii_case("infinite") {
                    return 1800;
                }
                if let Ok(v) = secs.parse::<u64>() {
                    return v.clamp(300, 86400);
                }
            }
            1800
        }
        None => 1800,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_parser_handles_multiple_urls() {
        let cbs = parse_callbacks("<http://192.168.1.5:1234/evt><http://192.168.1.5:1234/evt2>");
        assert_eq!(cbs.len(), 2);
        assert_eq!(cbs[0], "http://192.168.1.5:1234/evt");
    }

    #[test]
    fn timeout_clamped() {
        assert_eq!(parse_timeout(Some("Second-1800")), 1800);
        assert_eq!(parse_timeout(Some("Second-10")), 300);
        assert_eq!(parse_timeout(Some("Second-infinite")), 1800);
        assert_eq!(parse_timeout(None), 1800);
    }
}
