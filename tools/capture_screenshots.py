"""生成 docs/screenshots 的 idle.png / playing.png（仅标准库 + ctypes）。"""
import ctypes, ctypes.wintypes as wt, http.server, os, socketserver, subprocess, sys, threading, time

ctypes.windll.shcore.SetProcessDpiAwareness(2)

REPO = r"C:\Users\chao\WorkBuddy\2026-12-25-22-45-58\yc-cast-receiver"
EXE = os.path.join(REPO, "target", "release", "YCCastReceiver.exe")
CFG = os.path.join(REPO, "testdata", "config_ui")
PORT = 39780
HTTP_PORT = 18080
"""用 PrintWindow 抓取 YCCastReceiver 主窗口并保存 PNG（仅标准库 + ctypes）。"""
import ctypes, ctypes.wintypes as wt, struct, zlib, sys

ctypes.windll.shcore.SetProcessDpiAwareness(2)
u = ctypes.windll.user32
g = ctypes.windll.gdi32
u.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]; u.FindWindowW.restype = wt.HWND
u.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]; u.GetWindowRect.restype = wt.BOOL
u.GetWindowDC.argtypes = [wt.HWND]; u.GetWindowDC.restype = wt.HDC
u.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
g.CreateCompatibleDC.argtypes = [wt.HDC]; g.CreateCompatibleDC.restype = wt.HDC
g.CreateCompatibleBitmap.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int]; g.CreateCompatibleBitmap.restype = wt.HBITMAP
g.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]; g.SelectObject.restype = wt.HGDIOBJ
g.DeleteObject.argtypes = [wt.HGDIOBJ]
g.DeleteDC.argtypes = [wt.HDC]
u.PrintWindow.argtypes = [wt.HWND, wt.HDC, wt.UINT]; u.PrintWindow.restype = wt.BOOL
g.GetDIBits.argtypes = [wt.HDC, wt.HBITMAP, wt.UINT, wt.UINT, ctypes.c_void_p, ctypes.c_void_p, wt.UINT]
g.GetDIBits.restype = ctypes.c_int

class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG),
                ("biPlanes", wt.WORD), ("biBitCount", wt.WORD), ("biCompression", wt.DWORD),
                ("biSizeImage", wt.DWORD), ("biXPelsPerMeter", wt.LONG), ("biYPelsPerMeter", wt.LONG),
                ("biClrUsed", wt.DWORD), ("biClrImportant", wt.DWORD)]
class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wt.DWORD * 3)]

def grab(class_name, out_path):
    hwnd = u.FindWindowW(class_name, None)
    if not hwnd:
        raise SystemExit("window not found: " + class_name)
    r = wt.RECT(); u.GetWindowRect(hwnd, ctypes.byref(r))
    w, h = r.right - r.left, r.bottom - r.top
    hdc = u.GetWindowDC(hwnd)
    mdc = g.CreateCompatibleDC(hdc)
    bmp = g.CreateCompatibleBitmap(hdc, w, h)
    g.SelectObject(mdc, bmp)
    u.PrintWindow(hwnd, mdc, 2)  # PW_RENDERFULLCONTENT
    bi = BITMAPINFO()
    bi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    bi.bmiHeader.biWidth = w
    bi.bmiHeader.biHeight = -h  # top-down
    bi.bmiHeader.biPlanes = 1
    bi.bmiHeader.biBitCount = 32
    bi.bmiHeader.biCompression = 0
    buf = ctypes.create_string_buffer(w * h * 4)
    g.GetDIBits(mdc, bmp, 0, h, buf, ctypes.byref(bi), 0)
    raw = buf.raw
    rows = []
    for y in range(h):
        line = raw[y * w * 4:(y + 1) * w * 4]
        rgb = bytearray(w * 3)
        rgb[0::3] = line[2::4]
        rgb[1::3] = line[1::4]
        rgb[2::3] = line[0::4]
        rows.append(b"\x00" + bytes(rgb))
    g.DeleteObject(bmp); g.DeleteDC(mdc); u.ReleaseDC(hwnd, hdc)
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) \
          + chunk(b"IDAT", zlib.compress(b"".join(rows), 9)) + chunk(b"IEND", b"")
    open(out_path, "wb").write(png)
    print("saved", out_path, w, h)


u = ctypes.windll.user32
u.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]; u.FindWindowW.restype = wt.HWND
u.FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]; u.FindWindowExW.restype = wt.HWND
u.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
u.IsWindowVisible.argtypes = [wt.HWND]

class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass

def start_http():
    os.chdir(os.path.join(REPO, "testdata"))
    srv = socketserver.ThreadingTCPServer(("127.0.0.1", HTTP_PORT), Quiet)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv

def main():
    sys.path.insert(0, os.path.join(REPO, "tests"))
    from dlna_client import AVT, soap
    srv = start_http()
    proc = subprocess.Popen([EXE, "--no-autostart", "--config-dir", CFG, "--port", str(PORT), "--show"], cwd=REPO,
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(2.5)
        grab("YCCastReceiverMain", os.path.join(REPO, "docs", "screenshots", "idle.png"))
        uri = "http://127.0.0.1:%d/sample_long.mp4" % HTTP_PORT
        st, _ = soap("127.0.0.1", PORT, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", uri), ("CurrentURIMetaData", "")])
        print("SetAVTransportURI", st)
        st, _ = soap("127.0.0.1", PORT, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
        print("Play", st)
        time.sleep(3.2)
        main_hwnd = u.FindWindowW("YCCastReceiverMain", None)
        u.PostMessageW(main_hwnd, 0x0100, 0x1B, 0)  # Esc 退出全屏，回到窗口播放
        time.sleep(1.6)
        grab("YCCastReceiverMain", os.path.join(REPO, "docs", "screenshots", "playing.png"))
        soap("127.0.0.1", PORT, AVT, "Stop", [("InstanceID", 0)])
        time.sleep(0.5)
    finally:
        try:
            proc.terminate(); proc.wait(timeout=4)
        except Exception:
            proc.kill()
        srv.shutdown()

if __name__ == "__main__":
    main()
