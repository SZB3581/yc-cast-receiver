"""真全屏 + 自动全屏 + 控制栏随鼠标显隐的黑盒界面测试（Windows，仅标准库+ctypes）。

用法: python tests/test_fullscreen_ui.py
自动启动本机 HTTP 媒体服务与 YCCastReceiver.exe，通过 Win32 API 检查窗口状态并模拟鼠标移动。
"""
import ctypes
import ctypes.wintypes as wt
import http.server
import os
import shutil
import socketserver
import subprocess
import sys
import threading
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dlna_client import AVT, soap, transport

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.environ.get("YCCAST_EXE") or os.path.join(ROOT, "target", "release", "YCCastReceiver.exe")
CFG = os.path.join(ROOT, "testdata", "config_ui")
MEDIA_DIR = os.path.join(ROOT, "testdata")
PORT = 39780
HTTP_PORT = 18080

user32 = ctypes.windll.user32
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
GetWindowLongW = user32.GetWindowLongW
GetWindowLongW.argtypes = [wt.HWND, ctypes.c_int]
GetWindowLongW.restype = ctypes.c_long
SetCursorPos = user32.SetCursorPos
SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
SetCursorPos.restype = wt.BOOL
PostMessageW = user32.PostMessageW
PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
PostMessageW.restype = wt.BOOL
SendMessageW = user32.SendMessageW
SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
SendMessageW.restype = ctypes.c_ssize_t
GetForegroundWindow = user32.GetForegroundWindow
GetForegroundWindow.restype = wt.HWND
GetSystemMetrics = user32.GetSystemMetrics
GetSystemMetrics.argtypes = [ctypes.c_int]
GetSystemMetrics.restype = ctypes.c_int

GWL_STYLE = -16
WS_POPUP = 0x80000000
WM_KEYDOWN = 0x0100
WM_LBUTTONDOWN = 0x0201
WM_LBUTTONUP = 0x0202
VK_ESCAPE = 0x1B

results = []


def check(name, cond, detail=""):
    results.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + ((" | %s" % detail) if detail else ""), flush=True)


def rect_of(hwnd):
    r = wt.RECT()
    GetWindowRect(hwnd, ctypes.byref(r))
    return (r.left, r.top, r.right, r.bottom)


def is_fullscreen_style(hwnd):
    return bool(GetWindowLongW(hwnd, GWL_STYLE) & WS_POPUP)


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass


def start_http():
    handler = lambda *a, **k: QuietHandler(*a, directory=MEDIA_DIR, **k)
    srv = socketserver.ThreadingTCPServer(("127.0.0.1", HTTP_PORT), handler)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def get_state():
    try:
        t = transport("127.0.0.1", PORT)
        return t.get("state")
    except Exception:
        return None


def wait_for(fn, timeout, interval=0.15):
    t0 = time.time()
    while time.time() - t0 < timeout:
        v = fn()
        if v:
            return v
        time.sleep(interval)
    return None


def main():
    if not os.path.isfile(EXE):
        print("missing exe:", EXE)
        return 2
    shutil.rmtree(CFG, ignore_errors=True)
    os.makedirs(CFG, exist_ok=True)
    srv = start_http()
    proc = subprocess.Popen(
        [EXE, "--no-autostart", "--config-dir", CFG, "--port", str(PORT)],
        cwd=ROOT,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=0x08000000,
    )
    try:
        ok = wait_for(lambda: _ready(), 8)
        if not ok:
            print("app did not become ready")
            return 1
        main_hwnd = FindWindowW("YCCastReceiverMain", None)
        video_hwnd = FindWindowExW(main_hwnd, None, "YCCastVideoHost", None)
        overlay_hwnd = FindWindowExW(main_hwnd, None, "YCCastOverlayBar", None)
        check("窗口创建成功（主窗口/视频宿主/控制栏覆盖层）", bool(main_hwnd and video_hwnd and overlay_hwnd),
              "main=%s video=%s overlay=%s" % (main_hwnd, video_hwnd, overlay_hwnd))
        check("初始后台空闲：主窗口不可见且未全屏", not IsWindowVisible(main_hwnd) and not is_fullscreen_style(main_hwnd))

        # 发起投屏播放任务：模拟手机推送并点击播放
        uri = "http://127.0.0.1:%d/sample_long.mp4" % HTTP_PORT
        st, _ = soap("127.0.0.1", PORT, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", uri), ("CurrentURIMetaData", "")])
        check("SetAVTransportURI 成功", st == 200, str(st))
        st, _ = soap("127.0.0.1", PORT, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
        check("Play 成功", st == 200, str(st))

        # 自动进入真全屏（无需用户点击全屏按钮）
        fs = wait_for(lambda: is_fullscreen_style(main_hwnd) and IsWindowVisible(main_hwnd), 8)
        check("收到播放任务后自动进入全屏", bool(fs))
        st_play = wait_for(lambda: get_state() == "PLAYING", 12)
        check("投屏进入 PLAYING", bool(st_play), str(get_state()))
        time.sleep(0.6)

        sw = GetSystemMetrics(0)  # SM_CXSCREEN
        sh = GetSystemMetrics(1)  # SM_CYSCREEN
        mr = rect_of(main_hwnd)
        vr = rect_of(video_hwnd)
        check("全屏窗口铺满整个屏幕", mr[0] <= 0 and mr[1] <= 0 and (mr[2] - mr[0]) >= sw and (mr[3] - mr[1]) >= sh,
              "monitor=%dx%d window=%s" % (sw, sh, mr))
        check("全屏时视频宿主占满整个全屏区域（无底部控制区占位）", vr == mr, "video=%s window=%s" % (vr, mr))
        check("进入全屏后默认隐藏底部控制栏与按钮", not IsWindowVisible(overlay_hwnd),
              "overlayVisible=%s" % IsWindowVisible(overlay_hwnd))

        # 鼠标静止一段时间后仍保持隐藏
        time.sleep(1.0)
        check("鼠标未移动时控制栏保持隐藏", not IsWindowVisible(overlay_hwnd))

        # 模拟鼠标移动 -> 显示控制栏
        cx, cy = sw // 2, sh // 2
        SetCursorPos(cx, cy)
        time.sleep(0.25)
        SetCursorPos(cx + 40, cy + 6)
        time.sleep(0.7)
        check("检测到鼠标移动后显示底部控制栏", IsWindowVisible(overlay_hwnd),
              "overlayVisible=%s" % IsWindowVisible(overlay_hwnd))
        orc = rect_of(overlay_hwnd)
        check("控制栏覆盖在画面底部（不缩小视频画面）",
              orc[2] == mr[2] and orc[3] == mr[3] and orc[1] > mr[1] and (orc[3] - orc[1]) < (mr[3] - mr[1]) // 2,
              "overlay=%s video=%s" % (orc, vr))
        check("控制栏显示时视频画面仍保持全屏尺寸", rect_of(video_hwnd) == mr)

        # 鼠标停止移动一小段时间后自动隐藏
        hidden = wait_for(lambda: not IsWindowVisible(overlay_hwnd), 6, 0.2)
        check("鼠标停止移动后控制栏自动隐藏", bool(hidden),
              "elapsed检测, visible=%s" % IsWindowVisible(overlay_hwnd))

        # 再次移动可再次唤出，且移动过程中持续复位隐藏计时
        SetCursorPos(cx - 30, cy - 8)
        time.sleep(0.6)
        check("再次移动鼠标可再次显示控制栏", IsWindowVisible(overlay_hwnd))
        for i in range(4):
            SetCursorPos(cx - 30 + i * 15, cy - 8)
            time.sleep(0.6)
        check("持续移动鼠标时控制栏不会提前隐藏", IsWindowVisible(overlay_hwnd))
        time.sleep(3.4)
        check("停止移动超过阈值后再次自动隐藏", not IsWindowVisible(overlay_hwnd))

        # 鼠标移到覆盖层「暂停」按钮上并点击：验证覆盖层接收鼠标事件、按钮可用
        bar_s = (orc[3] - orc[1]) / 94.0
        play_x = int(orc[0] + 72 * bar_s)
        play_y = int(orc[1] + 70 * bar_s)
        SetCursorPos(play_x, play_y)
        time.sleep(0.6)
        check("鼠标移到控制栏按钮处控制栏保持显示", IsWindowVisible(overlay_hwnd))
        SendMessageW(overlay_hwnd, WM_LBUTTONDOWN, 1, 0)
        SendMessageW(overlay_hwnd, WM_LBUTTONUP, 0, 0)
        time.sleep(1.0)
        check("点击覆盖层「暂停」按钮后进入 PAUSED_PLAYBACK", get_state() == "PAUSED_PLAYBACK", str(get_state()))
        SetCursorPos(play_x + 4, play_y)
        time.sleep(0.4)
        SendMessageW(overlay_hwnd, WM_LBUTTONDOWN, 1, 0)
        SendMessageW(overlay_hwnd, WM_LBUTTONUP, 0, 0)
        time.sleep(1.2)
        check("再次点击「播放」恢复 PLAYING", get_state() == "PLAYING", str(get_state()))

        # Esc 退出全屏：回到普通窗口且本次播放不再自动重新进入全屏
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_ESCAPE, 0)
        time.sleep(0.7)
        check("Esc 退出全屏回到普通窗口", not is_fullscreen_style(main_hwnd) and IsWindowVisible(main_hwnd))
        time.sleep(1.0)
        check("手动退出后本次播放不再自动进入全屏", not is_fullscreen_style(main_hwnd))
        st_now = get_state()
        check("退出全屏后播放流程继续（保持 PLAYING）", st_now == "PLAYING", str(st_now))

        st, _ = soap("127.0.0.1", PORT, AVT, "Stop", [("InstanceID", 0)])
        check("Stop 成功", st == 200, str(st))
        time.sleep(0.5)
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=3)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass
        try:
            srv.shutdown()
        except Exception:
            pass
    passed = sum(results)
    print("\nRESULT: %d/%d passed" % (passed, len(results)))
    return 0 if passed == len(results) else 1


def _ready():
    try:
        with urllib.request.urlopen("http://127.0.0.1:%d/description.xml" % PORT, timeout=1) as r:
            return r.status == 200
    except Exception:
        return False


if __name__ == "__main__":
    sys.exit(main())
