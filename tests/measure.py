"""资源占用与启动耗时测量：空闲（默认隐藏托盘）+ 投屏播放阶段。"""
import os, subprocess, sys, time, shutil, json
import psutil
sys.path.insert(0, os.path.join(os.path.dirname(__file__)))
from dlna_client import *

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(ROOT, "target", "release", "YCCastReceiver.exe")
CFG = os.path.join(ROOT, "testdata", "config_measure")
PORT = 39795
if os.path.isdir(CFG): shutil.rmtree(CFG)
os.makedirs(CFG)

p = subprocess.Popen([EXE, "--no-autostart", "--config-dir", CFG, "--port", str(PORT)])
proc = psutil.Process(p.pid)
t0 = time.perf_counter()
http_ms = None
while time.perf_counter() - t0 < 15:
    try:
        import urllib.request
        urllib.request.urlopen(f"http://192.168.9.102:{PORT}/description.xml", timeout=0.3).read()
        http_ms = (time.perf_counter() - t0) * 1000
        break
    except Exception:
        time.sleep(0.02)
print(f"startup_to_http_ready: {http_ms:.0f} ms (hidden default, from process spawn)")
# 等 SSDP 就绪
ssdp_ms = None
while time.perf_counter() - t0 < 20:
    try:
        txt = open(os.path.join(CFG, "logs", "receiver.log"), encoding="utf-8").read()
        if "SSDP 已就绪" in txt:
            ssdp_ms = (time.perf_counter() - t0) * 1000
            break
    except Exception: pass
    time.sleep(0.05)
print(f"startup_to_ssdp_logged: {ssdp_ms:.0f} ms")

time.sleep(3)
def snap(proc):
    ci = proc.cpu_times()
    mi = proc.memory_info()
    return ci.user + ci.system, mi.rss, mi.private
c1, rss1, priv1 = snap(proc)
print(f"idle_hidden_after_3s: rss={rss1/1048576:.2f} MB, private={priv1/1048576:.2f} MB, threads={proc.num_threads()}, handles={proc.num_handles() if hasattr(proc,'num_handles') else 'n/a'}")
time.sleep(20)
c2, rss2, priv2 = snap(proc)
el = 20.0
print(f"idle_cpu_20s: avg={100*(c2-c1)/el:.3f}% of one core, total_cores={psutil.cpu_count(logical=True)}, normalized={100*(c2-c1)/el/psutil.cpu_count(logical=True):.4f}%")
print(f"idle_hidden_after_23s: rss={rss2/1048576:.2f} MB, private={priv2/1048576:.2f} MB, threads={proc.num_threads()}")

# 试播放
print("Play:", soap("192.168.9.102", PORT, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", "http://192.168.9.102:18080/sample_long.mp4"), ("CurrentURIMetaData", "")])[0],
      soap("192.168.9.102", PORT, AVT, "Play", [("InstanceID", 0), ("Speed", "1")])[0])
time.sleep(4)
st = transport("192.168.9.102", PORT)
kids = proc.children(recursive=True)
print("state during playback:", st.get("state"), "children:", [(k.pid, k.name()) for k in kids])
def total_rss():
    tot = proc.memory_info().rss
    rows = []
    for k in proc.children(recursive=True):
        try:
            rows.append((k.name(), k.memory_info().rss)); tot += k.memory_info().rss
        except Exception: pass
    return tot, rows
tot, rows = total_rss()
print(f"playback_memory: parent={proc.memory_info().rss/1048576:.1f} MB, children={[(n, round(r/1048576,1)) for n,r in rows]}, total={tot/1048576:.1f} MB")
pc1 = sum(k.cpu_times().user + k.cpu_times().system for k in proc.children(recursive=True))
tplay = time.perf_counter(); time.sleep(10)
pc2 = sum(k.cpu_times().user + k.cpu_times().system for k in proc.children(recursive=True))
print(f"playback_cpu_10s_worker={100*(pc2-pc1)/10:.1f}% of one core (播放 640x360 H.264+AAC 视频，含硬解开关默认值)")
print("Stop:", soap("192.168.9.102", PORT, AVT, "Stop", [("InstanceID", 0)])[0])
time.sleep(1.5)
kids = proc.children(recursive=True)
c3, rss3, priv3 = snap(proc)
print(f"after_stop_1.5s: children={len(kids)}, rss={rss3/1048576:.2f} MB, private={priv3/1048576:.2f} MB")
proc.terminate()
try: p.wait(timeout=5)
except Exception: p.kill()
