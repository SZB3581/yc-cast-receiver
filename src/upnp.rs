//! 内嵌 UPnP HTTP 服务：设备描述、SCPD、SOAP 控制与 GENA 订阅。
//! 仅监听局域网网卡（0.0.0.0），提供投屏所需的描述与控制端点。
use crate::controller::{Controller, UpnpError};
use crate::events::{parse_callbacks, parse_timeout, EventService};
use crate::util::{
    format_upnp_time, http_date, xml_escape, APP_VERSION, DEVICE_TYPE, SERVER_HEADER, SERVICE_AVT, SERVICE_CMS,
    SERVICE_RCS,
};
use roxmltree::Document;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const SCPD_AVT: &str = include_str!("scpd/AVTransport.xml");
const SCPD_RCS: &str = include_str!("scpd/RenderingControl.xml");
const SCPD_CMS: &str = include_str!("scpd/ConnectionManager.xml");
const ICON_PNG: &[u8] = include_bytes!("../assets/app.png");

const SINK_PROTOCOLS: &str = "http-get:*:video/mp4:*,http-get:*:video/x-matroska:*,http-get:*:video/webm:*,http-get:*:video/mpeg:*,http-get:*:video/mp2t:*,http-get:*:video/vnd.dlna.mpeg-tts:*,http-get:*:application/vnd.apple.mpegurl:*,http-get:*:application/x-mpegurl:*,http-get:*:video/x-flv:*,http-get:*:video/quicktime:*,http-get:*:video/x-ms-wmv:*,http-get:*:video/x-msvideo:*,http-get:*:video/avi:*,http-get:*:video/3gpp:*,http-get:*:audio/mpeg:*,http-get:*:audio/mp4:*,http-get:*:audio/aac:*,http-get:*:audio/flac:*,http-get:*:audio/wav:*,http-get:*:audio/x-ms-wma:*,http-get:*:*:*";

pub fn bind_http(preferred: u16) -> std::io::Result<(TcpListener, u16)> {
    let mut last_err = None;
    for offset in 0..20u16 {
        let port = preferred.saturating_add(offset);
        if port < 1024 {
            continue;
        }
        match TcpListener::bind(("0.0.0.0", port)) {
            Ok(l) => return Ok((l, port)),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::AddrInUse, "没有可用端口")))
}

pub fn build_description(uuid: &str, device_name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root xmlns="urn:schemas-upnp-org:device-1-0" xmlns:dlna="urn:schemas-dlna-org:device-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <device>
    <deviceType>{device_type}</deviceType>
    <friendlyName>{friendly}</friendlyName>
    <manufacturer>PC Cast Tool</manufacturer>
    <manufacturerURL>https://github.com/SZB3581/yc-cast-receiver</manufacturerURL>
    <modelDescription>PC Cast Tool - DLNA/UPnP MediaRenderer (Rust)</modelDescription>
    <modelName>PC Cast Tool (Rust)</modelName>
    <modelNumber>{model_version}</modelNumber>
    <serialNumber>{serial}</serialNumber>
    <UDN>uuid:{uuid}</UDN>
    <dlna:X_DLNADOC>DMR-1.50</dlna:X_DLNADOC>
    <iconList>
      <icon><mimetype>image/png</mimetype><width>256</width><height>256</height><depth>32</depth><url>/icon.png</url></icon>
    </iconList>
    <serviceList>
      <service>
        <serviceType>{service_avt}</serviceType>
        <serviceId>urn:upnp-org:serviceId:AVTransport</serviceId>
        <controlURL>/upnp/control/AVTransport</controlURL>
        <eventSubURL>/upnp/event/AVTransport</eventSubURL>
        <SCPDURL>/upnp/AVTransport.xml</SCPDURL>
      </service>
      <service>
        <serviceType>{service_rcs}</serviceType>
        <serviceId>urn:upnp-org:serviceId:RenderingControl</serviceId>
        <controlURL>/upnp/control/RenderingControl</controlURL>
        <eventSubURL>/upnp/event/RenderingControl</eventSubURL>
        <SCPDURL>/upnp/RenderingControl.xml</SCPDURL>
      </service>
      <service>
        <serviceType>{service_cms}</serviceType>
        <serviceId>urn:upnp-org:serviceId:ConnectionManager</serviceId>
        <controlURL>/upnp/control/ConnectionManager</controlURL>
        <eventSubURL>/upnp/event/ConnectionManager</eventSubURL>
        <SCPDURL>/upnp/ConnectionManager.xml</SCPDURL>
      </service>
    </serviceList>
  </device>
</root>
"#,
        device_type = DEVICE_TYPE,
        friendly = xml_escape(device_name),
        model_version = APP_VERSION,
        serial = xml_escape(uuid),
        uuid = xml_escape(uuid),
        service_avt = SERVICE_AVT,
        service_rcs = SERVICE_RCS,
        service_cms = SERVICE_CMS,
    )
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn serve(listener: TcpListener, ctrl: Arc<Controller>) {
    let _ = listener.set_nonblocking(true);
    let active = Arc::new(AtomicUsize::new(0));
    while !ctrl.shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if active.load(Ordering::SeqCst) >= 48 {
                    drop(stream);
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let guard = ConnGuard(active.clone());
                let ctrl = ctrl.clone();
                thread::Builder::new()
                    .name("upnp-http".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream, peer.ip().to_string(), &ctrl);
                    })
                    .ok();
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(40));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next()?.to_string();
    let path = target.split('?').next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > 256 * 1024 {
        return None;
    }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Some(Request { method, path, headers, body })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn handle_connection(mut stream: TcpStream, client_ip: String, ctrl: &Arc<Controller>) {
    // 监听套接字为非阻塞；Windows 上 accept 出的连接会继承该属性，若不切回阻塞模式，
    // 请求数据尚未到达时 read 会立即返回 WouldBlock 并直接断连（客户端表现为 10053）。
    let _ = stream.set_nonblocking(false);
    let req = match read_request(&mut stream) {
        Some(r) => r,
        None => return,
    };
    let is_head = req.method == "HEAD";
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/description.xml") | ("HEAD", "/description.xml") => {
            // 每次请求都按当前配置生成设备描述，修改设备名称后立即对新请求生效。
            let xml = build_description(&ctrl.uuid, &ctrl.device_name());
            write_response(
                &mut stream,
                200,
                &[("CONTENT-TYPE", "text/xml; charset=\"utf-8\"")],
                if is_head { &[] } else { xml.as_bytes() },
            );
        }
        ("GET", "/icon.png") | ("HEAD", "/icon.png") => {
            write_response(&mut stream, 200, &[("CONTENT-TYPE", "image/png"), ("CACHE-CONTROL", "max-age=86400")], if is_head { &[] } else { ICON_PNG });
        }
        ("GET", "/upnp/AVTransport.xml") | ("HEAD", "/upnp/AVTransport.xml") => {
            write_xml(&mut stream, SCPD_AVT, is_head);
        }
        ("GET", "/upnp/RenderingControl.xml") | ("HEAD", "/upnp/RenderingControl.xml") => {
            write_xml(&mut stream, SCPD_RCS, is_head);
        }
        ("GET", "/upnp/ConnectionManager.xml") | ("HEAD", "/upnp/ConnectionManager.xml") => {
            write_xml(&mut stream, SCPD_CMS, is_head);
        }
        ("GET", "/") | ("HEAD", "/") => {
            write_response(&mut stream, 200, &[("CONTENT-TYPE", "text/plain; charset=utf-8")], if is_head { &[] } else { b"PC Cast Tool (DLNA MediaRenderer)" });
        }
        ("POST", "/upnp/control/AVTransport") => handle_soap(&mut stream, ctrl, Service::Avt, &req, &client_ip),
        ("POST", "/upnp/control/RenderingControl") => handle_soap(&mut stream, ctrl, Service::Rcs, &req, &client_ip),
        ("POST", "/upnp/control/ConnectionManager") => handle_soap(&mut stream, ctrl, Service::Cms, &req, &client_ip),
        ("SUBSCRIBE", "/upnp/event/AVTransport") => handle_subscribe(&mut stream, ctrl, EventService::Avt, &req),
        ("SUBSCRIBE", "/upnp/event/RenderingControl") => handle_subscribe(&mut stream, ctrl, EventService::Rcs, &req),
        ("UNSUBSCRIBE", "/upnp/event/AVTransport") => handle_unsubscribe(&mut stream, ctrl, EventService::Avt, &req),
        ("UNSUBSCRIBE", "/upnp/event/RenderingControl") => handle_unsubscribe(&mut stream, ctrl, EventService::Rcs, &req),
        _ => {
            write_response(&mut stream, 404, &[("CONTENT-TYPE", "text/plain; charset=utf-8")], b"Not Found");
        }
    }
}

fn write_xml(stream: &mut TcpStream, xml: &str, is_head: bool) {
    write_response(stream, 200, &[("CONTENT-TYPE", "text/xml; charset=\"utf-8\"")], if is_head { &[] } else { xml.as_bytes() });
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        412 => "Precondition Failed",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn write_response(stream: &mut TcpStream, code: u16, headers: &[(&str, &str)], body: &[u8]) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nDATE: {}\r\nSERVER: {}\r\nCONTENT-LENGTH: {}\r\nCONNECTION: close\r\n",
        code,
        reason(code),
        http_date(),
        SERVER_HEADER,
        body.len()
    );
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

// ---------------- GENA ----------------

fn handle_subscribe(stream: &mut TcpStream, ctrl: &Arc<Controller>, service: EventService, req: &Request) {
    let timeout = parse_timeout(req.headers.get("timeout").map(String::as_str));
    let sid = req.headers.get("sid");
    let callback = req.headers.get("callback");
    if let Some(sid) = sid {
        // 续订：不携带 CALLBACK / NT。
        if ctrl.events.renew(sid, timeout) {
            let timeout_val = format!("Second-{}", timeout);
            write_response(
                stream,
                200,
                &[("SID", sid), ("TIMEOUT", timeout_val.as_str()), ("SERVER", SERVER_HEADER)],
                &[],
            );
        } else {
            write_response(stream, 412, &[], &[]);
        }
        return;
    }
    let nt_ok = req
        .headers
        .get("nt")
        .map(|v| v.eq_ignore_ascii_case("upnp:event"))
        .unwrap_or(false);
    let cbs = callback.map(|c| parse_callbacks(c)).unwrap_or_default();
    if !nt_ok || cbs.is_empty() {
        write_response(stream, 412, &[], &[]);
        return;
    }
    let new_sid = ctrl.events.subscribe(service, cbs, timeout);
    let timeout_val = format!("Second-{}", timeout);
    write_response(
        stream,
        200,
        &[("SID", new_sid.as_str()), ("TIMEOUT", timeout_val.as_str()), ("SERVER", SERVER_HEADER)],
        &[],
    );
    // 订阅成功后立即推送一次当前状态（GENA 初始事件）。
    match service {
        EventService::Avt => ctrl.emit_avt(),
        EventService::Rcs => ctrl.emit_rcs(),
    }
}

fn handle_unsubscribe(stream: &mut TcpStream, ctrl: &Arc<Controller>, _service: EventService, req: &Request) {
    let sid = req.headers.get("sid").map(String::as_str).unwrap_or("");
    if !sid.is_empty() && ctrl.events.unsubscribe(sid) {
        write_response(stream, 200, &[], &[]);
    } else {
        write_response(stream, 412, &[], &[]);
    }
}

// ---------------- SOAP ----------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    Avt,
    Rcs,
    Cms,
}

impl Service {
    fn urn(self) -> &'static str {
        match self {
            Service::Avt => SERVICE_AVT,
            Service::Rcs => SERVICE_RCS,
            Service::Cms => SERVICE_CMS,
        }
    }
}

fn handle_soap(stream: &mut TcpStream, ctrl: &Arc<Controller>, service: Service, req: &Request, client_ip: &str) {
    let body = String::from_utf8_lossy(&req.body).to_string();
    match dispatch_soap(ctrl, service, &body, client_ip) {
        Ok(xml) => {
            crate::log_info!("SOAP {}", first_line_summary(&body));
            write_response(
                stream,
                200,
                &[("CONTENT-TYPE", "text/xml; charset=\"utf-8\""), ("EXT", "")],
                xml.as_bytes(),
            );
        }
        Err(e) => {
            crate::log_warn!("SOAP error {} {} ({})", e.code, e.desc, first_line_summary(&body));
            let xml = soap_fault(e.code, e.desc);
            write_response(
                stream,
                500,
                &[("CONTENT-TYPE", "text/xml; charset=\"utf-8\""), ("EXT", "")],
                xml.as_bytes(),
            );
        }
    }
}

fn first_line_summary(body: &str) -> &str {
    // 仅用于日志：提取 SOAP Body 内第一个动作标签名，避免打印长元数据/URL。
    if let Some(pos) = body.find("Body") {
        let rest = &body[pos + 4..];
        if let Some(lt) = rest.find('<') {
            let rest = &rest[lt + 1..];
            if let Some(gt) = rest.find(|c: char| c == '>' || c == ' ' || c == '\r' || c == '\n') {
                let tag = &rest[..gt];
                if let Some((_, name)) = tag.split_once(':') {
                    return name;
                }
                return tag;
            }
        }
    }
    ""
}

fn soap_fault(code: u32, desc: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{}</errorCode><errorDescription>{}</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>",
        code,
        xml_escape(desc)
    )
}

fn soap_response(service: Service, action: &str, outs: &[(&str, String)]) -> String {
    let mut args = String::new();
    for (k, v) in outs {
        args.push_str(&format!("<{}>{}</{}>", k, xml_escape(v), k));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action}Response xmlns:u=\"{urn}\">{args}</u:{action}Response></s:Body></s:Envelope>",
        action = action,
        urn = service.urn(),
        args = args
    )
}

fn dispatch_soap(ctrl: &Arc<Controller>, service: Service, body: &str, client_ip: &str) -> Result<String, UpnpError> {
    // 授权到期/失效时拒绝所有 UPnP 控制动作（调用方会收到标准 SOAP Fault 705 Transport is locked）。
    if !ctrl.is_licensed() {
        return Err(UpnpError::new(705, "Transport is locked"));
    }
    if body.len() > 256 * 1024 {
        return Err(UpnpError::new(402, "Invalid Args"));
    }
    let doc = Document::parse(body).map_err(|_| UpnpError::new(402, "Invalid Args"))?;
    let envelope = doc.root_element();
    if !envelope.tag_name().name().eq_ignore_ascii_case("Envelope") {
        return Err(UpnpError::new(402, "Invalid Args"));
    }
    let body_node = envelope
        .children()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("Body"))
        .ok_or_else(|| UpnpError::new(402, "Invalid Args"))?;
    let action_node = body_node
        .children()
        .find(|n| n.is_element())
        .ok_or_else(|| UpnpError::new(402, "Invalid Args"))?;
    let action = action_node.tag_name().name().to_string();
    let mut args: HashMap<String, String> = HashMap::new();
    for c in action_node.children().filter(|n| n.is_element()) {
        args.insert(c.tag_name().name().to_string(), collect_text(c));
    }
    let arg = |name: &str| -> Result<String, UpnpError> {
        args.get(name).cloned().ok_or_else(|| UpnpError::new(402, "Invalid Args"))
    };
    let arg_opt = |name: &str| -> String { args.get(name).cloned().unwrap_or_default() };
    // InstanceID 校验（所有 AVT/RCS 动作要求 0）。
    let check_instance = |optional: bool| -> Result<(), UpnpError> {
        match args.get("InstanceID") {
            Some(v) => {
                if v.trim() == "0" {
                    Ok(())
                } else {
                    Err(UpnpError::new(720, "Invalid InstanceID"))
                }
            }
            None if optional => Ok(()),
            None => Err(UpnpError::new(402, "Invalid Args")),
        }
    };
    match service {
        Service::Cms => match action.as_str() {
            "GetProtocolInfo" => Ok(soap_response(
                service,
                &action,
                &[("Source", String::new()), ("Sink", SINK_PROTOCOLS.to_string())],
            )),
            "GetCurrentConnectionIDs" => Ok(soap_response(service, &action, &[("ConnectionIDs", "0".into())])),
            "GetCurrentConnectionInfo" => {
                let id = arg("ConnectionID")?;
                if id.trim() != "0" {
                    return Err(UpnpError::new(706, "Invalid connection reference"));
                }
                Ok(soap_response(
                    service,
                    &action,
                    &[
                        ("RcsID", "0".into()),
                        ("AVTransportID", "0".into()),
                        ("ProtocolInfo", "http-get:*:*:*".into()),
                        ("PeerConnectionManager", String::new()),
                        ("PeerConnectionID", "-1".into()),
                        ("Direction", "Input".into()),
                        ("Status", "OK".into()),
                    ],
                ))
            }
            _ => Err(UpnpError::new(401, "Invalid Action")),
        },
        Service::Rcs => {
            check_instance(false)?;
            // ListPresets 没有 Channel 入参，其余 RenderingControl 动作要求 Channel=Master。
            if action != "ListPresets" {
                check_channel(&args)?;
            }
            match action.as_str() {
                "ListPresets" => Ok(soap_response(service, &action, &[("CurrentPresetNameList", "FactoryDefaults".into())])),
                "SelectPreset" => {
                    let p = arg("PresetName")?;
                    if p == "FactoryDefaults" {
                        ctrl.set_volume(80, true);
                        ctrl.set_mute(false, true);
                        Ok(soap_response(service, &action, &[]))
                    } else {
                        Err(UpnpError::new(701, "Invalid Name"))
                    }
                }
                "GetMute" => {
                    let m = ctrl.snapshot().mute;
                    Ok(soap_response(service, &action, &[("CurrentMute", if m { "1".into() } else { "0".into() })]))
                }
                "SetMute" => {
                    let v = arg("DesiredMute")?;
                    let m = parse_bool(&v).ok_or_else(|| UpnpError::new(402, "Invalid Args"))?;
                    ctrl.set_mute(m, true);
                    Ok(soap_response(service, &action, &[]))
                }
                "GetVolume" => {
                    let v = ctrl.snapshot().volume;
                    Ok(soap_response(service, &action, &[("CurrentVolume", v.clamp(0, 100).to_string())]))
                }
                "SetVolume" => {
                    let v: i32 = arg("DesiredVolume")?.trim().parse().map_err(|_| UpnpError::new(402, "Invalid Args"))?;
                    if !(0..=100).contains(&v) {
                        return Err(UpnpError::new(402, "Invalid Args"));
                    }
                    ctrl.set_volume(v, true);
                    Ok(soap_response(service, &action, &[]))
                }
                _ => Err(UpnpError::new(401, "Invalid Action")),
            }
        }
        Service::Avt => {
            check_instance(false)?;
            match action.as_str() {
                "SetAVTransportURI" => {
                    let uri = arg("CurrentURI")?;
                    let meta = arg_opt("CurrentURIMetaData");
                    ctrl.set_uri(&uri, &meta, client_ip)?;
                    Ok(soap_response(service, &action, &[]))
                }
                "SetNextAVTransportURI" => {
                    let uri = arg("NextURI")?;
                    let meta = arg_opt("NextURIMetaData");
                    ctrl.set_next_uri(&uri, &meta, client_ip)?;
                    Ok(soap_response(service, &action, &[]))
                }
                "GetMediaInfo" => {
                    let s = ctrl.snapshot();
                    let has = !s.uri.is_empty();
                    Ok(soap_response(
                        service,
                        &action,
                        &[
                            ("NrTracks", if has { "1" } else { "0" }.into()),
                            ("MediaDuration", format_upnp_time(s.duration_ms)),
                            ("CurrentURI", s.uri.clone()),
                            ("CurrentURIMetaData", s.uri_meta.clone()),
                            ("NextURI", s.next_uri.clone()),
                            ("NextURIMetaData", s.next_meta.clone()),
                            ("PlayMedium", if has { "NETWORK" } else { "NONE" }.into()),
                            ("RecordMedium", "NOT_IMPLEMENTED".into()),
                            ("WriteStatus", "NOT_IMPLEMENTED".into()),
                        ],
                    ))
                }
                "GetTransportInfo" => {
                    let s = ctrl.snapshot();
                    Ok(soap_response(
                        service,
                        &action,
                        &[
                            ("CurrentTransportState", s.transport.to_string()),
                            ("CurrentTransportStatus", s.transport_status.to_string()),
                            ("CurrentSpeed", "1".into()),
                        ],
                    ))
                }
                "GetPositionInfo" => {
                    let s = ctrl.snapshot();
                    let has = !s.uri.is_empty();
                    Ok(soap_response(
                        service,
                        &action,
                        &[
                            ("Track", if has { "1" } else { "0" }.into()),
                            ("TrackDuration", format_upnp_time(s.duration_ms)),
                            ("TrackMetaData", s.uri_meta.clone()),
                            ("TrackURI", s.uri.clone()),
                            ("RelTime", format_upnp_time(s.position_ms)),
                            ("AbsTime", format_upnp_time(s.position_ms)),
                            ("RelCount", "2147483647".into()),
                            ("AbsCount", "2147483647".into()),
                        ],
                    ))
                }
                "GetDeviceCapabilities" => Ok(soap_response(
                    service,
                    &action,
                    &[
                        ("PlayMedia", "NETWORK".into()),
                        ("RecMedia", "NOT_IMPLEMENTED".into()),
                        ("RecQualityModes", "NOT_IMPLEMENTED".into()),
                    ],
                )),
                "GetTransportSettings" => Ok(soap_response(
                    service,
                    &action,
                    &[("PlayMode", "NORMAL".into()), ("RecQualityMode", "NOT_IMPLEMENTED".into())],
                )),
                "GetCurrentTransportActions" => {
                    let s = ctrl.snapshot();
                    let actions = match s.transport {
                        "PLAYING" => "Pause,Stop,Seek,Next,SetAVTransportURI",
                        "PAUSED_PLAYBACK" => "Play,Stop,Seek,Next",
                        "TRANSITIONING" => "Stop,SetAVTransportURI",
                        "STOPPED" => "Play,Stop,Seek,Next",
                        _ => "SetAVTransportURI",
                    };
                    Ok(soap_response(service, &action, &[("Actions", actions.into())]))
                }
                "Play" => {
                    let _speed = arg_opt("Speed");
                    ctrl.play()?;
                    Ok(soap_response(service, &action, &[]))
                }
                "Pause" => {
                    ctrl.pause()?;
                    Ok(soap_response(service, &action, &[]))
                }
                "Stop" => {
                    ctrl.stop_from_client()?;
                    Ok(soap_response(service, &action, &[]))
                }
                "Seek" => {
                    let unit = arg("Unit")?;
                    let target = arg("Target")?;
                    ctrl.seek(&unit, &target)?;
                    Ok(soap_response(service, &action, &[]))
                }
                "Next" => {
                    ctrl.next_track()?;
                    Ok(soap_response(service, &action, &[]))
                }
                "Previous" => Err(UpnpError::new(701, "Transition not available")),
                "SetPlayMode" => {
                    let mode = arg("NewPlayMode")?;
                    ctrl.set_play_mode(&mode)?;
                    Ok(soap_response(service, &action, &[]))
                }
                _ => Err(UpnpError::new(401, "Invalid Action")),
            }
        }
    }
}

fn check_channel(args: &HashMap<String, String>) -> Result<(), UpnpError> {
    match args.get("Channel") {
        Some(c) if c.trim().eq_ignore_ascii_case("Master") => Ok(()),
        Some(_) => Err(UpnpError::new(402, "Invalid Args")),
        None => Err(UpnpError::new(402, "Invalid Args")),
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

fn collect_text(node: roxmltree::Node) -> String {
    let mut out = String::new();
    for d in node.descendants() {
        if d.is_text() {
            if let Some(t) = d.text() {
                out.push_str(t);
            }
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_friendly_name_is_configurable_and_escaped() {
        let xml = build_description("11111111-2222-4333-8444-555555555555", "PC投屏工具");
        let doc = Document::parse(&xml).unwrap();
        let node = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "friendlyName")
            .unwrap();
        assert_eq!(node.text(), Some("PC投屏工具"));
        assert!(!xml.contains("computer"));

        let custom = build_description("11111111-2222-4333-8444-555555555555", "客厅 & <书房>");
        assert!(custom.contains("<friendlyName>客厅 &amp; &lt;书房&gt;</friendlyName>"));
        assert!(Document::parse(&custom).is_ok());
    }

    #[test]
    fn scpd_documents_are_valid_xml() {
        for s in [SCPD_AVT, SCPD_RCS, SCPD_CMS] {
            assert!(Document::parse(s).is_ok());
        }
    }
}
