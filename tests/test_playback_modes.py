"""交互优化回归测试（Windows，仅标准库 + ctypes）：
1. 点击关闭按钮静默最小化到后台：无提示框/无黑框/无新窗口，程序存活且响应。
2. 空格键切换播放/暂停（仅播放会话中生效；自动重复、待机状态不触发）。
3. 暂停时画面中央显示带虚化背景的播放按钮（全屏与普通窗口均生效），位于最上层且点击恢复播放。
4. 播放模式：仅播放当前（默认）/ 循环播放当前 / 自动播放下一个，及结束后的自动收起规则。
5. 侧栏与托盘菜单切换播放模式并持久化到 config.json。

用法: python tests/test_playback_modes.py
可用 YCCAST_EXE 指定被测 exe。
"""
import ctypes
import ctypes.wintypes as wt
import http.server
import json
import os
import shutil
import socketserver
import subprocess
import sys
import threading
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dlna_client import AVT, ms, position, soap, transport

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.environ.get("YCCAST_EXE") or os.path.join(ROOT, "target", "release", "YCCastReceiver.exe")
CFG = os.path.join(ROOT, "testdata", "config_modes")
MEDIA_DIR = os.path.join(ROOT, "testdata")
PORT = 39799
HTTP_PORT = 18099

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
try:
    user32.SetProcessDPIAware()
except Exception:
    pass

FindWindowW = user32.FindWindowW
FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
FindWindowW.restype = wt.HWND
FindWindowExW = user32.FindWindowExW
FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]
FindWindowExW.restype = wt.HWND
IsWindowVisible = user32.IsWindowVisible
IsWindowVisible.argtypes = [wt.HWND]
IsWindowVisible.restype = wt.BOOL
GetWindowRect = user32.GetWindowRect
GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
GetWindowRect.restype = wt.BOOL
GetClientRect = user32.GetClientRect
GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
GetClientRect.restype = wt.BOOL
GetWindowLongW = user32.GetWindowLongW
GetWindowLongW.argtypes = [wt.HWND, ctypes.c_int]
GetWindowLongW.restype = ctypes.c_long
PostMessageW = user32.PostMessageW
PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
PostMessageW.restype = wt.BOOL
SendMessageTimeoutW = user32.SendMessageTimeoutW
SendMessageTimeoutW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM, wt.UINT, wt.UINT, ctypes.POINTER(ctypes.c_size_t)]
SendMessageTimeoutW.restype = ctypes.c_size_t
EnumWindows = user32.EnumWindows
EnumWindowsProc = ctypes.WINFUNCTYPE(ctypes.c_bool, wt.HWND, wt.LPARAM)
GetWindowThreadProcessId = user32.GetWindowThreadProcessId
GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
GetClassNameW = user32.GetClassNameW
GetClassNameW.argtypes = [wt.HWND, wt.LPCWSTR, ctypes.c_int]

WM_CLOSE = 0x0010
WM_COMMAND = 0x0111
WM_KEYDOWN = 0x0100
WM_LBUTTONDOWN = 0x0201
WM_LBUTTONUP = 0x0202
VK_ESCAPE = 0x1B
VK_SPACE = 0x20
WM_APP_SHOW = 0x8000 + 3
SMTO_ABORTIFHUNG = 0x0002
WS_EX_LAYERED = 0x00080000
WS_EX_TOPMOST = 0x00000008


class POINT(ctypes.Structure):
    _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]


WindowFromPoint = user32.WindowFromPoint
WindowFromPoint.argtypes = [POINT]
WindowFromPoint.restype = wt.HWND

results = []


def check(name, cond, detail=""):
    results.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + ((" | %s" % detail) if detail else ""), flush=True)


def rect_of(hwnd):
    r = wt.RECT()
    GetWindowRect(hwnd, ctypes.byref(r))
    return (r.left, r.top, r.right, r.bottom)


def client_of(hwnd):
    r = wt.RECT()
    GetClientRect(hwnd, ctypes.byref(r))
    return (r.left, r.top, r.right, r.bottom)


def send_sync(hwnd, msg, w=0, l=0, timeout=2000):
    r = ctypes.c_size_t()
    t0 = time.time()
    ok = SendMessageTimeoutW(hwnd, msg, w, l, SMTO_ABORTIFHUNG, timeout, ctypes.byref(r))
    return bool(ok), round((time.time() - t0) * 1000)


def ping(hwnd, timeout=1000):
    return send_sync(hwnd, 0x0000, 0, 0, timeout)[0]


def wait_for(fn, timeout=8.0, interval=0.15):
    t0 = time.time()
    while time.time() - t0 < timeout:
        try:
            if fn():
                return True
        except Exception:
            pass
        time.sleep(interval)
    try:
        return bool(fn())
    except Exception:
        return False


def top_windows():
    out = []

    def cb(h, _):
        if IsWindowVisible(h):
            buf = ctypes.create_unicode_buffer(128)
            GetClassNameW(h, buf, 128)
            out.append((h, buf.value))
        return True

    EnumWindows(EnumWindowsProc(cb), 0)
    return set(out)


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass


def start_http():
    handler = lambda *a, **k: QuietHandler(*a, directory=MEDIA_DIR, **k)
    srv = socketserver.ThreadingTCPServer(("127.0.0.1", HTTP_PORT), handler)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def media_url(name):
    return "http://127.0.0.1:%d/%s" % (HTTP_PORT, name)


def load_cfg():
    p = os.path.join(CFG, "config.json")
    if not os.path.isfile(p):
        return {}
    with open(p, "r", encoding="utf-8") as f:
        return json.load(f)


def set_mode_via_menu(main_hwnd, cmd):
    send_sync(main_hwnd, WM_COMMAND, cmd, 0, 2000)
    time.sleep(0.15)


def start_cast(name, next_name=None):
    st, _ = soap("127.0.0.1", PORT, AVT, "SetAVTransportURI", [
        ("InstanceID", 0), ("CurrentURI", media_url(name)), ("CurrentURIMetaData", "")
    ])
    if st != 200:
        return False
    if next_name:
        st, _ = soap("127.0.0.1", PORT, AVT, "SetNextAVTransportURI", [
            ("InstanceID", 0), ("NextURI", media_url(next_name)), ("NextURIMetaData", "")
        ])
        if st != 200:
            return False
    st, _ = soap("127.0.0.1", PORT, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
    return st == 200


def stop_cast():
    soap("127.0.0.1", PORT, AVT, "Stop", [("InstanceID", 0)])


def center_click(hwnd):
    l, t, r, b = rect_of(hwnd)
    x = (l + r) // 2
    y = (t + b) // 2
    lp = ((y - t) << 16) | (x - l)
    PostMessageW(hwnd, WM_LBUTTONDOWN, 1, lp)
    time.sleep(0.05)
    PostMessageW(hwnd, WM_LBUTTONUP, 0, lp)


def main():
    srv = start_http()
    shutil.rmtree(CFG, ignore_errors=True)
    os.makedirs(CFG, exist_ok=True)
    proc = subprocess.Popen(
        [EXE, "--no-autostart", "--config-dir", CFG, "--port", str(PORT), "--show"],
        cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        creationflags=0x08000000,
    )
    try:
        def ready():
            try:
                return urllib.request.urlopen("http://127.0.0.1:%d/description.xml" % PORT, timeout=1).status == 200
            except Exception:
                return False

        check("服务启动就绪", wait_for(ready, 10, 0.1))
        main_hwnd = FindWindowW("YCCastReceiverMain", None)
        video_hwnd = FindWindowExW(main_hwnd, None, "YCCastVideoHost", None)
        overlay_hwnd = FindWindowExW(main_hwnd, None, "YCCastOverlayBar", None)
        pause_hwnd = FindWindowW("YCCastPauseOverlay", None)
        check("主窗口/视频/控制栏/暂停覆盖层均已创建",
              bool(main_hwnd and video_hwnd and overlay_hwnd and pause_hwnd))
        check("默认播放模式为仅播放当前（single）", load_cfg().get("playback_mode") == "single",
              str(load_cfg().get("playback_mode")))
        check("默认开机自启为开启（auto_start=true）", load_cfg().get("auto_start") is True,
              str(load_cfg().get("auto_start")))
        check("暂停覆盖层初始隐藏", not IsWindowVisible(pause_hwnd))
        check("暂停覆盖层为分层窗口", bool(GetWindowLongW(pause_hwnd, -20) & WS_EX_LAYERED))

        # ---------- 1) 关闭按钮静默最小化 ----------
        before = top_windows()
        ok, ms_taken = send_sync(main_hwnd, WM_CLOSE, 0, 0, 2000)
        time.sleep(0.35)
        after = top_windows()
        new_wins = [w for w in (after - before - {(main_hwnd, "YCCastReceiverMain")})
                    if w[1] not in ("Microsoft.IME.UIManager.CandidateWindow.Host",)]
        check("点击关闭 2s 内完成且不卡死", ok and ms_taken < 1000, "%.0fms" % ms_taken)
        check("关闭后主窗口完全隐藏", not IsWindowVisible(main_hwnd))
        check("关闭不弹出任何提示框/黑框窗口", not new_wins, str(new_wins))
        check("关闭后程序仍在后台运行且响应", ping(main_hwnd) and proc.poll() is None)
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        check("托盘重新打开主界面", wait_for(lambda: IsWindowVisible(main_hwnd), 3))

        # ---------- 2) 空格键切换播放/暂停 ----------
        check("空格切换：开始投屏（sample_long）", start_cast("sample_long.mp4"))
        check("空格切换：进入 PLAYING", wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 10))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_SPACE, 0)
        check("空格键暂停播放", wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PAUSED_PLAYBACK", 4))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_SPACE, 0)
        check("再次按空格恢复播放", wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 4))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_SPACE, 1 << 30)
        time.sleep(0.5)
        check("按住空格的自动重复按键不触发切换",
              transport("127.0.0.1", PORT).get("state") == "PLAYING",
              str(transport("127.0.0.1", PORT).get("state")))

        # ---------- 3) 暂停中央虚化播放按钮 ----------
        check("开始投屏（sample_long）", start_cast("sample_long.mp4"))
        check("进入 PLAYING", wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 10))
        check("播放中自动进入真全屏", wait_for(lambda: IsWindowVisible(main_hwnd), 3) and
              bool(GetWindowLongW(main_hwnd, -16) & 0x80000000))
        check("播放中暂停覆盖层隐藏", not IsWindowVisible(pause_hwnd))
        soap("127.0.0.1", PORT, AVT, "Pause", [("InstanceID", 0)])
        check("暂停后中央播放按钮显示", wait_for(lambda: IsWindowVisible(pause_hwnd), 3))
        vr = client_of(video_hwnd)
        pr = rect_of(pause_hwnd)
        vc = ((vr[0] + vr[2]) // 2, (vr[1] + vr[3]) // 2)
        pc = ((pr[0] + pr[2]) // 2, (pr[1] + pr[3]) // 2)
        check("暂停按钮位于视频画面中央", abs(vc[0] - pc[0]) <= 4 and abs(vc[1] - pc[1]) <= 4,
              "video=%s pause=%s" % (vr, pr))
        check("暂停按钮尺寸适中且小于画面", 0 < (pr[2] - pr[0]) <= (vr[2] - vr[0]) // 2,
              "%dx%d" % (pr[2] - pr[0], pr[3] - pr[1]))
        check("全屏暂停按钮位于最上层（置顶且可点中）",
              bool(GetWindowLongW(pause_hwnd, -20) & WS_EX_TOPMOST)
              and WindowFromPoint(POINT((pr[0] + pr[2]) // 2, (pr[1] + pr[3]) // 2)) == pause_hwnd)
        center_click(pause_hwnd)
        check("点击中央按钮恢复播放", wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 5))
        check("恢复播放后中央按钮隐藏", wait_for(lambda: not IsWindowVisible(pause_hwnd), 3))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_ESCAPE, 0)
        check("Esc 退出全屏回到普通窗口", wait_for(lambda: not (GetWindowLongW(main_hwnd, -16) & 0x80000000), 3))
        soap("127.0.0.1", PORT, AVT, "Pause", [("InstanceID", 0)])
        check("普通窗口暂停也显示中央按钮", wait_for(lambda: IsWindowVisible(pause_hwnd), 3))
        vr = client_of(video_hwnd)
        pr = rect_of(pause_hwnd)
        vrs = rect_of(video_hwnd)
        check("普通窗口暂停按钮居中于视频区",
              abs(((vrs[0] + vrs[2]) // 2) - ((pr[0] + pr[2]) // 2)) <= 4 and
              abs(((vrs[1] + vrs[3]) // 2) - ((pr[1] + pr[3]) // 2)) <= 4,
              "videoScreen=%s pause=%s" % (vrs, pr))
        center_click(pause_hwnd)
        check("普通窗口点击中央按钮恢复播放",
              wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 5))
        stop_cast()
        check("停止后自动收起且中央按钮隐藏",
              wait_for(lambda: not IsWindowVisible(main_hwnd) and not IsWindowVisible(pause_hwnd), 5))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_SPACE, 0)
        time.sleep(0.5)
        check("待机状态按空格不触发播放",
              not IsWindowVisible(main_hwnd) and transport("127.0.0.1", PORT).get("state") == "STOPPED",
              str(transport("127.0.0.1", PORT).get("state")))

        # ---------- 4) 仅播放当前投屏视频（默认模式）：忽略 next_uri，播完自动收起 ----------
        check("默认即为「仅播放当前投屏视频」", load_cfg().get("playback_mode") == "single")
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        time.sleep(0.2)
        check("仅播放当前模式：开始投屏并预置下一项", start_cast("sample_short.mp4", "sample_ff.mp4"))
        check("仅播放当前模式：进入 PLAYING",
              wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 10))
        check("仅播放当前模式：自然播完后自动收起到后台",
              wait_for(lambda: not IsWindowVisible(main_hwnd) and not IsWindowVisible(pause_hwnd), 12, 0.2))
        pos = position("127.0.0.1", PORT)
        check("仅播放当前模式：不播放预置的下一视频",
              "sample_short.mp4" in str(pos.get("uri", "")), str(pos.get("uri")))
        check("仅播放当前模式：状态为 STOPPED", transport("127.0.0.1", PORT).get("state") == "STOPPED",
              str(transport("127.0.0.1", PORT).get("state")))

        # ---------- 4b) 真实投屏 App（抖音等）播完自动下发下一段：仅播放当前模式必须拦截 ----------
        # 复现真实链路：当前视频自然播完后，App 在 1~2 秒内自动发送 Stop → SetAVTransportURI(下一段) → Play。
        # 结束保护期内必须拒绝新一轮投屏，保持播放页关闭并最小化在托盘，而不是自动连播下一段。
        time.sleep(0.6)
        st_stop, _ = soap("127.0.0.1", PORT, AVT, "Stop", [("InstanceID", 0)])
        st_set, body_set = soap("127.0.0.1", PORT, AVT, "SetAVTransportURI", [
            ("InstanceID", 0), ("CurrentURI", media_url("sample_ff.mp4")), ("CurrentURIMetaData", "")
        ])
        st_play, body_play = soap("127.0.0.1", PORT, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
        check("结束保护：App 自动下发的 Stop 正常返回 200", st_stop == 200, str(st_stop))
        check("结束保护：拦截自动连播的 SetAVTransportURI（SOAP 701）",
              st_set == 500 and "701" in str(body_set), "%s %s" % (st_set, str(body_set)[:120]))
        check("结束保护：拦截自动连播的 Play（SOAP 701）",
              st_play == 500 and "701" in str(body_play), "%s %s" % (st_play, str(body_play)[:120]))
        time.sleep(1.5)
        p2 = position("127.0.0.1", PORT)
        check("结束保护：未切到下一视频、仍为原视频 URI 且状态 STOPPED",
              "sample_short.mp4" in str(p2.get("uri", "")) and
              transport("127.0.0.1", PORT).get("state") == "STOPPED",
              "%s / %s" % (p2.get("uri"), transport("127.0.0.1", PORT).get("state")))
        check("结束保护：播放页保持关闭并最小化在托盘",
              not IsWindowVisible(main_hwnd) and not IsWindowVisible(pause_hwnd))

        # 用户主动打开主界面（托盘点击 / 显示主界面）→ 解除保护，允许立即重新投屏
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        check("结束保护：打开主界面可见", bool(wait_for(lambda: IsWindowVisible(main_hwnd), 3)))
        check("结束保护：用户打开主界面后解除保护，可重新投屏", start_cast("sample_long.mp4"))
        check("结束保护：解除后进入 PLAYING",
              wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 10))
        stop_cast()
        check("结束保护：解除后停止播放收起", bool(wait_for(lambda: not IsWindowVisible(main_hwnd), 5)))

        # ---------- 5) 循环播放当前投屏视频 ----------
        set_mode_via_menu(main_hwnd, 141)
        check("切换为「循环播放当前投屏视频」并持久化", load_cfg().get("playback_mode") == "loop")
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        time.sleep(0.2)
        check("循环模式：开始投屏", start_cast("sample_short.mp4"))
        check("循环模式：进入 PLAYING",
              wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 10))
        max_pos = [0]
        looped = [False]
        t0 = time.time()
        while time.time() - t0 < 14:
            try:
                p = position("127.0.0.1", PORT)
                st = transport("127.0.0.1", PORT).get("state")
                cur = ms(p.get("pos", "0:00:00"))
                if cur > 0:
                    max_pos[0] = max(max_pos[0], cur)
                if max_pos[0] > 1500 and 0 <= cur < max_pos[0] - 1000 and st in ("PLAYING", "TRANSITIONING"):
                    looped[0] = True
                    break
            except Exception:
                pass
            time.sleep(0.15)
        check("循环模式：播完自动重播同一视频（进度回绕）", looped[0], "maxPos=%dms" % max_pos[0])
        check("循环模式：播放不收起到后台", IsWindowVisible(main_hwnd) and
              "sample_short.mp4" in str(position("127.0.0.1", PORT).get("uri", "")))
        stop_cast()
        check("循环模式：手动停止后收起", wait_for(lambda: not IsWindowVisible(main_hwnd), 5))

        # ---------- 6) 自动播放下一个视频（当前模式） ----------
        set_mode_via_menu(main_hwnd, 142)
        check("切换为「自动播放下一个视频」并持久化", load_cfg().get("playback_mode") == "auto_next")
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        time.sleep(0.2)
        check("自动下一个模式：开始投屏并预置下一项", start_cast("sample_short.mp4", "sample_ff.mp4"))
        check("自动下一个模式：进入 PLAYING",
              wait_for(lambda: transport("127.0.0.1", PORT).get("state") == "PLAYING", 10))
        switched = wait_for(lambda: "sample_ff.mp4" in str(position("127.0.0.1", PORT).get("uri", "")), 12, 0.2)
        check("自动下一个模式：播完自动切换到下一视频", switched,
              str(position("127.0.0.1", PORT).get("uri")))
        stop_cast()
        check("全部结束后程序仍存活且响应", ping(main_hwnd) and proc.poll() is None)

    finally:
        try:
            proc.terminate()
            proc.wait(timeout=3)
        except Exception:
            proc.kill()
        time.sleep(0.3)
        subprocess.run(["taskkill", "/F", "/IM", "YCCastReceiver.exe"], capture_output=True)
        srv.shutdown()

    total = len(results)
    passed = sum(results)
    print("\nRESULT: %d/%d passed" % (passed, total))
    return 0 if passed == total else 1


if __name__ == "__main__":
    raise SystemExit(main())
