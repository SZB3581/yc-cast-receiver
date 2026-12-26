import http.server, socketserver, threading, time, urllib.request, re, sys
sys.path.insert(0, "tests")
from dlna_client import *

H, P, CB_PORT = "192.168.9.102", 39780, 18090
events = []
class Hdl(http.server.BaseHTTPRequestHandler):
    def do_NOTIFY(self):
        n = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(n).decode("utf-8", "replace")
        events.append((self.headers.get("NT"), self.headers.get("NTS"), self.headers.get("SID"), self.headers.get("SEQ"), body[:600]))
        self.send_response(200); self.end_headers()
    def log_message(self, *a): pass
srv = socketserver.TCPServer((H, CB_PORT), Hdl)
srv.allow_reuse_address = True
threading.Thread(target=srv.serve_forever, daemon=True).start()

def subscribe(svc, timeout="Second-300"):
    req = urllib.request.Request(f"http://{H}:{P}/upnp/event/{svc}", method="SUBSCRIBE", headers={
        "CALLBACK": f"<http://{H}:{CB_PORT}/notify>", "NT": "upnp:event", "TIMEOUT": timeout, "HOST": f"{H}:{P}"})
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            return r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()

st, hd, _ = subscribe("AVTransport")
print("SUBSCRIBE AVTransport:", st, "SID=", hd.get("SID"), "TIMEOUT=", hd.get("TIMEOUT"))
sid = hd.get("SID")
st2, hd2, _ = subscribe("RenderingControl", "Second-60")
print("SUBSCRIBE RenderingControl:", st2, "SID=", hd2.get("SID"))
sid2 = hd2.get("SID")
# 续订
req = urllib.request.Request(f"http://{H}:{P}/upnp/event/AVTransport", method="SUBSCRIBE", headers={"SID": sid, "TIMEOUT": "Second-600", "HOST": f"{H}:{P}"})
with urllib.request.urlopen(req, timeout=5) as r:
    print("RENEW:", r.status, dict(r.headers).get("SID"), dict(r.headers).get("TIMEOUT"))
# 触发事件
soap(H, P, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", "http://192.168.9.102:18080/sample_ff.mp4"), ("CurrentURIMetaData", "")])
soap(H, P, AVT, "Play", [("InstanceID", 0), ("Speed", "1")])
time.sleep(2.2)
soap(H, P, AVT, "Pause", [("InstanceID", 0)])
time.sleep(1.0)
soap(H, P, AVT, "Stop", [("InstanceID", 0)])
time.sleep(0.8)
print("notifications:", len(events))
for e in events[:8]:
    print("  ", e[0], e[1], (e[2] or "")[:20], "seq", e[3], "|", e[4][:200].replace("\n", " "))
# 退订
for svc, s in [("AVTransport", sid), ("RenderingControl", sid2)]:
    req = urllib.request.Request(f"http://{H}:{P}/upnp/event/{svc}", method="UNSUBSCRIBE", headers={"SID": s, "HOST": f"{H}:{P}"})
    try:
        with urllib.request.urlopen(req, timeout=5) as r: print("UNSUBSCRIBE", svc, r.status)
    except urllib.error.HTTPError as e: print("UNSUBSCRIBE", svc, e.code)
# 退订后不应再收到
before = len(events)
soap(H, P, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", "http://192.168.9.102:18080/sample_ff.mp4"), ("CurrentURIMetaData", "")])
time.sleep(0.6)
print("after unsubscribe new events:", len(events) - before)
srv.shutdown()
