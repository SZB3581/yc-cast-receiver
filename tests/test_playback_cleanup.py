"""播放结束/停止后的自动收起（无残留黑框）与关闭按钮稳定性回归测试（Windows，仅标准库+ctypes）。

覆盖：
1. 播放中拖动进度条松手不再自锁死（WM_CAPTURECHANGED 同步重入）。
2. 播放中点击关闭按钮（WM_CLOSE）及时返回、保持响应、进入离屏后台播放；停止后完全隐藏。
3. 从托盘/菜单“打开主界面”（WM_COMMAND 100）不再重复加锁死锁。
4. 播放自然结束后自动退出全屏并隐藏到待机，不保留黑框/黑窗口（即使播放前窗口可见或中途 Esc 回窗）。
5. 全屏播放时关闭按钮（Alt+F4/WM_CLOSE）快速收起，不残留全屏置顶窗口。
6. 空闲点击关闭按钮及时隐藏到托盘且界面保持响应。

用法: python tests/test_playback_cleanup.py
可用 YCCAST_EXE 指定被测 exe。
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
CFG = os.path.join(ROOT, "testdata", "config_cleanup")
MEDIA_DIR = os.path.join(ROOT, "testdata")
PORT = 39795
HTTP_PORT = 18095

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
GetDC = user32.GetDC
GetDC.argtypes = [wt.HWND]
GetDC.restype = wt.HDC
ReleaseDC = user32.ReleaseDC
ReleaseDC.argtypes = [wt.HWND, wt.HDC]
ReleaseDC.restype = ctypes.c_int
GetDeviceCaps = gdi32.GetDeviceCaps
GetDeviceCaps.argtypes = [wt.HDC, ctypes.c_int]
GetDeviceCaps.restype = ctypes.c_int

GWL_STYLE = -16
GWL_EXSTYLE = -20
WS_POPUP = 0x80000000
WS_EX_TOPMOST = 0x00000008
WM_NULL = 0x0000
WM_CLOSE = 0x0010
WM_COMMAND = 0x0111
WM_KEYDOWN = 0x0100
WM_LBUTTONDOWN = 0x0201
WM_LBUTTONUP = 0x0202
VK_ESCAPE = 0x1B
WM_APP_SHOW = 0x8000 + 3
SMTO_ABORTIFHUNG = 0x0002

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


def is_topmost(hwnd):
    return bool(GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST)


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
        return transport("127.0.0.1", PORT).get("state")
    except Exception:
        return None


def wait_for(fn, timeout, interval=0.12):
    t0 = time.time()
    while time.time() - t0 < timeout:
        v = fn()
        if v:
            return v
        time.sleep(interval)
    return None


def ping(hwnd, timeout_ms=1000):
    """窗口消息循环是否仍能及时响应。"""
    r = ctypes.c_size_t()
    return SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, timeout_ms, ctypes.byref(r)) != 0


def send_sync(hwnd, msg, wparam=0, lparam=0, timeout_ms=2000):
    """同步发送并返回 (是否响应, 耗时毫秒)。"""
    r = ctypes.c_size_t()
    t0 = time.time()
    ok = SendMessageTimeoutW(hwnd, msg, wparam, lparam, SMTO_ABORTIFHUNG, timeout_ms, ctypes.byref(r)) != 0
    return ok, (time.time() - t0) * 1000.0


def dpi_scale():
    hdc = GetDC(None)
    dpi = GetDeviceCaps(hdc, 88)  # LOGPIXELSX
    ReleaseDC(None, hdc)
    dpi = dpi if dpi and dpi > 0 else 96
    return min(max(dpi / 96.0, 0.85), 1.6)


def progress_point(hwnd):
    """按 ui_paint::compute_layout 的非全屏布局计算进度条中点，用于模拟拖动。"""
    rc = wt.RECT()
    GetClientRect(hwnd, ctypes.byref(rc))
    cw, ch = rc.right, rc.bottom
    cw = max(cw, 320)
    ch = max(ch, 240)
    base = max(dpi_scale(), 0.75)

    def px(v, s):
        return int(v * s + 0.5)

    s = base
    s = min(s, max(cw / 1040.0, 0.72))
    s = min(s, max(ch / 560.0, 0.72))
    s = max(s, 0.72)
    m = px(20.0, s)
    header_h = px(60.0, s)
    controls_h = px(104.0, s)
    content_top = header_h + px(8.0, s)
    sidebar_w = px(282.0, s)
    gap = px(14.0, s)
    show_sidebar = cw >= 930.0 * min(base, 1.15)
    stage_w = cw - 2 * m - (sidebar_w + gap if show_sidebar else 0)
    stage_h = max(ch - px(8.0, s) - controls_h - content_top, px(170.0, s))
    stage_right = m + stage_w
    row_top = content_top + stage_h + px(9.0, s)
    title_h = px(24.0, s)
    row_y = row_top + title_h + px(2.0, s)
    prog_h = px(24.0, s)
    tw = px(48.0, s)
    x1 = m + tw + px(4.0, s)
    x2 = stage_right - tw - px(4.0, s)
    return ((x1 + x2) // 2, row_y + prog_h // 2)


def cast(file_name):
    uri = "http://127.0.0.1:%d/%s" % (HTTP_PORT, file_name)
    st, _ = soap("127.0.0.1", PORT, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", uri), ("CurrentURIMetaData", "")])
    if st != 200:
        return False
    st, _ = soap("127.0.0.1", PORT, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
    return st == 200


def stop_cast():
    try:
        soap("127.0.0.1", PORT, AVT, "Stop", [("InstanceID", 0)])
    except Exception:
        pass


def main():
    if not os.path.isfile(EXE):
        print("missing exe:", EXE)
        return 2
    shutil.rmtree(CFG, ignore_errors=True)
    os.makedirs(CFG, exist_ok=True)
    srv = start_http()
    proc = subprocess.Popen(
        [EXE, "--no-autostart", "--config-dir", CFG, "--port", str(PORT), "--show"],
        cwd=ROOT,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=0x08000000,
    )
    try:
        if not wait_for(lambda: _ready(), 8):
            print("app did not become ready")
            return 1
        main_hwnd = FindWindowW("YCCastReceiverMain", None)
        video_hwnd = FindWindowExW(main_hwnd, None, "YCCastVideoHost", None)
        overlay_hwnd = FindWindowExW(main_hwnd, None, "YCCastOverlayBar", None)
        check("启动后窗口正常显示（--show）", bool(main_hwnd and video_hwnd and overlay_hwnd) and bool(IsWindowVisible(main_hwnd)))

        # ---------- 1) 播放中拖动进度条，松手不得自锁死 ----------
        check("发起投屏 sample_long", cast("sample_long.mp4"))
        fs = wait_for(lambda: is_fullscreen_style(main_hwnd) and IsWindowVisible(main_hwnd), 8)
        check("播放时自动进入全屏", bool(fs))
        check("进入 PLAYING", bool(wait_for(lambda: get_state() == "PLAYING", 12)))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_ESCAPE, 0)
        normal = wait_for(lambda: (not is_fullscreen_style(main_hwnd)) and IsWindowVisible(main_hwnd), 3)
        check("Esc 退出全屏回到普通窗口", bool(normal))
        time.sleep(0.3)
        px, py = progress_point(main_hwnd)
        lparam = ((py & 0xFFFF) << 16) | (px & 0xFFFF)
        PostMessageW(main_hwnd, WM_LBUTTONDOWN, 1, lparam)
        time.sleep(0.25)
        PostMessageW(main_hwnd, WM_LBUTTONUP, 0, lparam)
        time.sleep(0.5)
        check("拖动进度条松手后界面不卡死（消息循环可响应）", ping(main_hwnd, 1200), "point=(%d,%d)" % (px, py))
        check("拖动后播放保持 PLAYING", get_state() == "PLAYING", str(get_state()))

        # ---------- 2) 播放中点击关闭按钮：及时隐藏到托盘、不停播、不卡死 ----------
        t0 = time.time()
        ok, ms = send_sync(main_hwnd, WM_CLOSE, 0, 0, 2000)
        check("播放中点击关闭按钮及时返回（<1s，无卡死）", ok and ms < 1000, "ok=%s %.0fms" % (ok, ms))
        time.sleep(0.4)
        r = rect_of(main_hwnd)
        check("关闭后窗口移出屏幕后台待命且播放继续", r[0] <= -30000 and get_state() == "PLAYING", "rect=%s state=%s" % (r, get_state()))
        check("关闭后界面保持响应", ping(main_hwnd, 1000))

        stop_cast()
        hidden = wait_for(lambda: (not IsWindowVisible(main_hwnd)) and (not IsWindowVisible(video_hwnd)), 3)
        check("停止播放后自动完全隐藏主窗口与视频宿主（无残留黑框）", bool(hidden),
              "mainVis=%s videoVis=%s" % (IsWindowVisible(main_hwnd), IsWindowVisible(video_hwnd)))

        # ---------- 3) 从托盘/菜单“打开主界面”不重复加锁死锁 ----------
        PostMessageW(main_hwnd, WM_COMMAND, 100, 0)
        time.sleep(0.5)
        check("打开主界面（WM_COMMAND 100）后窗口显示且不卡死", bool(IsWindowVisible(main_hwnd)) and ping(main_hwnd, 1000),
              "visible=%s" % IsWindowVisible(main_hwnd))
        rr = rect_of(main_hwnd)
        check("重新打开后恢复普通待机窗口（非全屏、非离屏）",
              (not is_fullscreen_style(main_hwnd)) and rr[0] > -1000 and rr[2] - rr[0] < user32.GetSystemMetrics(0),
              "rect=%s" % (rr,))

        # ---------- 4) 自然播放结束：自动退出全屏并收起，不留黑框 ----------
        check("发起投屏 sample_ff（12 秒自然播完）", cast("sample_ff.mp4"))
        check("自动进入全屏", bool(wait_for(lambda: is_fullscreen_style(main_hwnd) and IsWindowVisible(main_hwnd), 8)))
        check("进入 PLAYING", bool(wait_for(lambda: get_state() == "PLAYING", 12)))
        PostMessageW(main_hwnd, WM_KEYDOWN, VK_ESCAPE, 0)
        check("中途 Esc 回到可见普通窗口", bool(wait_for(lambda: (not is_fullscreen_style(main_hwnd)) and IsWindowVisible(main_hwnd), 3)))
        collapsed = wait_for(lambda: (not IsWindowVisible(main_hwnd)) and (not IsWindowVisible(video_hwnd)), 18)
        time.sleep(0.3)
        r_end = rect_of(main_hwnd)
        check("播放自然结束后自动收起至托盘待机（主窗/视频窗口均不可见）", bool(collapsed),
              "mainVis=%s videoVis=%s" % (IsWindowVisible(main_hwnd), IsWindowVisible(video_hwnd)))
        check("结束后不残留全屏/置顶/离屏幽灵窗口",
              (not is_fullscreen_style(main_hwnd)) and (not is_topmost(main_hwnd)) and r_end[0] > -1000,
              "rect=%s topmost=%s" % (r_end, is_topmost(main_hwnd)))
        check("结束后界面消息循环保持响应", ping(main_hwnd, 1000))

        # ---------- 5) 全屏播放时关闭按钮快速收起，不残留全屏置顶 ----------
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        check("再次打开主界面", bool(wait_for(lambda: IsWindowVisible(main_hwnd), 3)))
        check("发起投屏 sample_long（全屏）", cast("sample_long.mp4"))
        check("重新自动进入全屏", bool(wait_for(lambda: is_fullscreen_style(main_hwnd) and IsWindowVisible(main_hwnd), 8)))
        check("进入 PLAYING", bool(wait_for(lambda: get_state() == "PLAYING", 12)))
        ok, ms = send_sync(main_hwnd, WM_CLOSE, 0, 0, 2000)
        check("全屏播放中关闭按钮及时返回（<1s）", ok and ms < 1000, "ok=%s %.0fms" % (ok, ms))
        time.sleep(0.4)
        r_fs_close = rect_of(main_hwnd)
        check("全屏关闭后退出全屏并转入后台继续播放",
              (not is_fullscreen_style(main_hwnd)) and (not is_topmost(main_hwnd)) and r_fs_close[0] <= -30000 and get_state() == "PLAYING",
              "rect=%s state=%s topmost=%s" % (r_fs_close, get_state(), is_topmost(main_hwnd)))
        stop_cast()
        check("全屏关闭后停止播放自动完全隐藏", bool(wait_for(lambda: not IsWindowVisible(main_hwnd), 3)))

        # ---------- 6) 可见窗口发起投屏并保持全屏，直接停止播放：自动退出全屏并完全收起 ----------
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        check("待机状态打开主界面", bool(wait_for(lambda: IsWindowVisible(main_hwnd), 3)))
        check("从可见待机窗口发起投屏 sample_long", cast("sample_long.mp4"))
        check("自动进入全屏播放", bool(wait_for(lambda: is_fullscreen_style(main_hwnd) and IsWindowVisible(main_hwnd), 8)))
        check("进入 PLAYING", bool(wait_for(lambda: get_state() == "PLAYING", 12)))
        stop_cast()
        collapsed_stop = wait_for(lambda: (not IsWindowVisible(main_hwnd)) and (not IsWindowVisible(video_hwnd)), 4)
        time.sleep(0.25)
        r_stop = rect_of(main_hwnd)
        check("全屏中停止播放后自动收起至待机（无黑屏/黑框）", bool(collapsed_stop),
              "mainVis=%s videoVis=%s" % (IsWindowVisible(main_hwnd), IsWindowVisible(video_hwnd)))
        check("停止后窗口非全屏、非置顶且恢复普通尺寸",
              (not is_fullscreen_style(main_hwnd)) and (not is_topmost(main_hwnd)) and r_stop[0] > -1000 and (r_stop[2] - r_stop[0]) < user32.GetSystemMetrics(0),
              "rect=%s" % (r_stop,))
        check("停止后界面保持响应", ping(main_hwnd, 1000))

        # ---------- 7) 空闲点击关闭按钮及时隐藏 ----------
        PostMessageW(main_hwnd, WM_APP_SHOW, 0, 0)
        check("再次打开主界面", bool(wait_for(lambda: IsWindowVisible(main_hwnd), 3)))
        time.sleep(0.2)
        ok, ms = send_sync(main_hwnd, WM_CLOSE, 0, 0, 2000)
        time.sleep(0.25)
        check("待机点击关闭按钮及时完成并隐藏到托盘", ok and ms < 1000 and (not IsWindowVisible(main_hwnd)),
              "ok=%s %.0fms visible=%s" % (ok, ms, IsWindowVisible(main_hwnd)))
        check("关闭后程序仍存活且响应", ping(main_hwnd, 1000) and proc.poll() is None)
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
