"""端到端黑盒验收脚本（需先启动本机媒体 HTTP 服务，例如在 testdata 下 python -m http.server 18080）。
用法: python tests/acceptance.py [host] [port] [media_url]
"""
import re, socket, sys, time, urllib.request
sys.path.insert(0, "tests")
from dlna_client import AVT, RCS, CMS, soap, field, position, transport

HOST = sys.argv[1] if len(sys.argv) > 1 else "192.168.9.102"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 39780
MEDIA = sys.argv[3] if len(sys.argv) > 3 else "http://192.168.9.102:18080/sample_ff.mp4"
checks = []
def check(name, cond, detail=""):
    checks.append(bool(cond)); print(("PASS " if cond else "FAIL ") + name + ((" | " + str(detail)) if detail else ""))

# 1. 设备描述与默认设备名（PC投屏工具，可在 config.json 的 device_name 覆盖）
xml = urllib.request.urlopen(f"http://{HOST}:{PORT}/description.xml", timeout=4).read().decode("utf-8")
names = re.findall(r"<friendlyName>(.*?)</friendlyName>", xml)
check("description.xml friendlyName 默认为 PC投屏工具", names == ["PC投屏工具"], names)
check("deviceType 为 MediaRenderer:1", "<deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>" in xml)
check("声明 AVTransport/RenderingControl/ConnectionManager 三个服务", all(s in xml for s in ("AVTransport:1", "RenderingControl:1", "ConnectionManager:1")))
for svc in ("AVTransport", "RenderingControl", "ConnectionManager"):
    r = urllib.request.urlopen(f"http://{HOST}:{PORT}/upnp/{svc}.xml", timeout=4)
    check(f"SCPD /upnp/{svc}.xml 可访问", r.status == 200 and b"<scpd" in r.read())

# 2. SSDP 发现
def msearch(st):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 2)
    s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(HOST))
    s.bind((HOST, 0)); s.settimeout(0.3)
    msg = ('M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: "ssdp:discover"\r\nMX: 1\r\nST: %s\r\n\r\n' % st).encode()
    s.sendto(msg, ("239.255.255.250", 1900)); out = []; t0 = time.time()
    while time.time() - t0 < 2.0:
        try:
            d, a = s.recvfrom(4096); txt = d.decode("utf-8", "replace")
            if f":{PORT}/description.xml" in txt: out.append(txt)
        except socket.timeout: pass
    s.close(); return out
r1 = msearch("urn:schemas-upnp-org:device:MediaRenderer:1")
check("SSDP M-SEARCH(MediaRenderer:1) 收到回复", len(r1) >= 1, f"{len(r1)} 条")
r2 = msearch("ssdp:all")
check("SSDP M-SEARCH(ssdp:all) 收到 6 类目标", len(r2) == 6, f"{len(r2)} 条")
if r1:
    check("SSDP 回复 LOCATION 指向本机且 ST/USN 正确", r1[0].split("ST: ")[1].startswith("urn:schemas-upnp-org:device:MediaRenderer:1") and "::urn:schemas-upnp-org:device:MediaRenderer:1" in r1[0])

# 3. 基础 SOAP
st, x = soap(HOST, PORT, CMS, "GetProtocolInfo", [])
sink = field(x, "Sink") or ""
check("ConnectionManager.GetProtocolInfo 返回视频/音频 Sink", st == 200 and "video/mp4" in sink and "audio/" in sink, sink[:60])
st, x = soap(HOST, PORT, RCS, "GetVolume", [("InstanceID", 0), ("Channel", "Master")])
check("RenderingControl.GetVolume 可读", st == 200 and field(x, "CurrentVolume") is not None, field(x, "CurrentVolume"))
st, x = soap(HOST, PORT, RCS, "SetVolume", [("InstanceID", 0), ("Channel", "Master"), ("DesiredVolume", 42)])
st2, x2 = soap(HOST, PORT, RCS, "GetVolume", [("InstanceID", 0), ("Channel", "Master")])
check("RenderingControl.SetVolume 生效", st == 200 and field(x2, "CurrentVolume") == "42", field(x2, "CurrentVolume"))
st, x = soap(HOST, PORT, RCS, "ListPresets", [("InstanceID", 0)])
check("RenderingControl.ListPresets 可用", st == 200 and "FactoryDefaults" in (field(x, "CurrentPresetNameList") or ""))

# 4. 播放生命周期
st, _ = soap(HOST, PORT, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", MEDIA), ("CurrentURIMetaData", "")])
check("SetAVTransportURI 成功", st == 200)
st, _ = soap(HOST, PORT, AVT, "Play", [("InstanceID", 0), ("Speed", "1")])
check("Play 成功", st == 200)
ok_playing = False; dur = 0
for _ in range(30):
    time.sleep(0.3)
    t = transport(HOST, PORT); p = position(HOST, PORT)
    if t.get("state") == "PLAYING":
        ok_playing = True; dur = p.get("duration") or ""
        if any(ch.isdigit() for ch in dur) and dur != "0:00:00": break
check("进入 PLAYING 且返回时长", ok_playing and dur not in ("", "0:00:00"), f"duration={dur}")
time.sleep(1.0)
p1 = position(HOST, PORT)
st, _ = soap(HOST, PORT, AVT, "Pause", [("InstanceID", 0)]); time.sleep(0.6)
t = transport(HOST, PORT); check("Pause 后状态为 PAUSED_PLAYBACK", st == 200 and t.get("state") == "PAUSED_PLAYBACK", t.get("state"))
st, _ = soap(HOST, PORT, AVT, "Play", [("InstanceID", 0), ("Speed", "1")]); time.sleep(0.8)
check("继续播放恢复 PLAYING", transport(HOST, PORT).get("state") == "PLAYING")
st, _ = soap(HOST, PORT, AVT, "Seek", [("InstanceID", 0), ("Unit", "REL_TIME"), ("Target", "0:00:06")])
check("Seek 成功返回 200", st == 200)
time.sleep(1.2); p2 = position(HOST, PORT)
check("Seek 后位置推进到 6 秒附近", st == 200 and p2.get("pos") in ("0:00:06", "0:00:07"), p2.get("pos"))
st, _ = soap(HOST, PORT, AVT, "Stop", [("InstanceID", 0)]); time.sleep(0.7)
t = transport(HOST, PORT); p = position(HOST, PORT)
check("Stop 后状态 STOPPED 且位置归零", st == 200 and t.get("state") == "STOPPED" and p.get("pos") == "0:00:00", (t.get("state"), p.get("pos")))
# 5. 错误处理
st, x = soap(HOST, PORT, AVT, "Play", [("InstanceID", 9), ("Speed", "1")])
check("非法 InstanceID 返回 UPnP 720", st == 500 and field(x, "errorCode") == "720")
st, x = soap(HOST, PORT, AVT, "NoSuchAction", [("InstanceID", 0)])
check("未知动作返回 UPnP 401", st == 500 and field(x, "errorCode") == "401")
passed = sum(checks); total = len(checks)
print(f"\nRESULT: {passed}/{total} passed")
sys.exit(0 if passed == total else 1)
