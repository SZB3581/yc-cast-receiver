"""最小 DLNA/UPnP MediaRenderer 黑盒客户端（仅标准库）。"""
import re, socket, time, urllib.request, urllib.error

AVT = "urn:schemas-upnp-org:service:AVTransport:1"
RCS = "urn:schemas-upnp-org:service:RenderingControl:1"
CMS = "urn:schemas-upnp-org:service:ConnectionManager:1"

def soap(host, port, svc_urn, action, args, timeout=8):
    body_args = "".join(f"<{k}>{v}</{k}>" for k, v in args)
    body = (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" '
        's:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">'
        f'<s:Body><u:{action} xmlns:u="{svc_urn}">{body_args}</u:{action}></s:Body></s:Envelope>'
    ).encode("utf-8")
    path = "/upnp/control/" + ("AVTransport" if "AVTransport" in svc_urn else "RenderingControl" if "RenderingControl" in svc_urn else "ConnectionManager")
    req = urllib.request.Request(f"http://{host}:{port}{path}", data=body, method="POST", headers={
        "Content-Type": 'text/xml; charset="utf-8"',
        "SOAPACTION": f'"{svc_urn}#{action}"',
    })
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, r.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")

def field(xml, name):
    m = re.search(rf"<{name}>(.*?)</{name}>", xml, re.S)
    return m.group(1) if m else None

def position(host, port):
    st, xml = soap(host, port, AVT, "GetPositionInfo", [("InstanceID", 0)])
    if st != 200:
        return {"status": st, "error": xml[:200]}
    return {"status": st, "track": field(xml, "Track"), "duration": field(xml, "TrackDuration"),
            "pos": field(xml, "RelTime"), "uri": field(xml, "TrackURI"), "transport": field(xml, "TransportStatus")}

def transport(host, port):
    st, xml = soap(host, port, AVT, "GetTransportInfo", [("InstanceID", 0)])
    if st != 200:
        return {"status": st, "error": xml[:200]}
    return {"status": st, "state": field(xml, "CurrentTransportState"), "status_text": field(xml, "CurrentTransportStatus"),
            "speed": field(xml, "CurrentSpeed")}

def ms(t):
    try:
        h, m, s = t.split(":")
        return (int(h) * 3600 + int(m) * 60 + float(s)) * 1000
    except Exception:
        return -1
