"""生成 docs/screenshots/locked.png 与 license_dialog.png（授权到期锁定页、输入授权码对话框）。

与 capture_screenshots.py 相同的 PrintWindow + 标准库 PNG 编码；使用独立的 testdata 目录，
写入一条 DPAPI 加密的“8 天前首次运行”试用记录以模拟免费试用到期。
"""
import ctypes
import ctypes.wintypes as wt
import datetime
import json
import os
import shutil
import struct
import subprocess
import sys
import time
import zlib

ctypes.windll.user32.SetProcessDPIAware()
u = ctypes.windll.user32
g = ctypes.windll.gdi32
kernel32 = ctypes.windll.kernel32
crypt32 = ctypes.windll.crypt32

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(REPO, "target", "release", "YCCastReceiver.exe")
CFG = os.path.join(REPO, "testdata", "config_shot_license")
PORT = 39897
OUT_DIR = os.path.join(REPO, "docs", "screenshots")

u.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]; u.FindWindowW.restype = wt.HWND
u.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]; u.GetWindowRect.restype = wt.BOOL
u.GetWindowDC.argtypes = [wt.HWND]; u.GetWindowDC.restype = wt.HDC
u.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
u.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]; u.GetClientRect.restype = wt.BOOL
u.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]; u.PostMessageW.restype = wt.BOOL
g.CreateCompatibleDC.argtypes = [wt.HDC]; g.CreateCompatibleDC.restype = wt.HDC
g.CreateCompatibleBitmap.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int]; g.CreateCompatibleBitmap.restype = wt.HBITMAP
g.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]; g.SelectObject.restype = wt.HGDIOBJ
g.DeleteObject.argtypes = [wt.HGDIOBJ]
g.DeleteDC.argtypes = [wt.HDC]
u.PrintWindow.argtypes = [wt.HWND, wt.HDC, wt.UINT]; u.PrintWindow.restype = wt.BOOL
g.GetDIBits.argtypes = [wt.HDC, wt.HBITMAP, wt.UINT, wt.UINT, ctypes.c_void_p, ctypes.c_void_p, wt.UINT]
g.GetDIBits.restype = ctypes.c_int
g.GetDeviceCaps.argtypes = [wt.HDC, ctypes.c_int]; g.GetDeviceCaps.restype = ctypes.c_int
u.GetDC.argtypes = [wt.HWND]; u.GetDC.restype = wt.HDC


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG),
                ("biPlanes", wt.WORD), ("biBitCount", wt.WORD), ("biCompression", wt.DWORD),
                ("biSizeImage", wt.DWORD), ("biXPelsPerMeter", wt.LONG), ("biYPelsPerMeter", wt.LONG),
                ("biClrUsed", wt.DWORD), ("biClrImportant", wt.DWORD)]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wt.DWORD * 3)]


class DATA_BLOB(ctypes.Structure):
    _fields_ = [("cbData", wt.DWORD), ("pbData", ctypes.c_void_p)]


crypt32.CryptProtectData.argtypes = [ctypes.POINTER(DATA_BLOB), wt.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p,
                                     ctypes.c_void_p, wt.DWORD, ctypes.POINTER(DATA_BLOB)]
crypt32.CryptProtectData.restype = wt.BOOL
kernel32.LocalFree.argtypes = [ctypes.c_void_p]


def dpapi_protect(data: bytes) -> bytes:
    buf = ctypes.create_string_buffer(data, len(data))
    inb = DATA_BLOB(len(data), ctypes.cast(buf, ctypes.c_void_p))
    outb = DATA_BLOB()
    if not crypt32.CryptProtectData(ctypes.byref(inb), None, None, None, None, 0, ctypes.byref(outb)):
        raise OSError("CryptProtectData failed")
    try:
        return ctypes.string_at(outb.pbData, outb.cbData)
    finally:
        kernel32.LocalFree(outb.pbData)


def grab_hwnd(hwnd, out_path):
    r = wt.RECT(); u.GetWindowRect(hwnd, ctypes.byref(r))
    w, h = r.right - r.left, r.bottom - r.top
    hdc = u.GetWindowDC(hwnd)
    mdc = g.CreateCompatibleDC(hdc)
    bmp = g.CreateCompatibleBitmap(hdc, w, h)
    g.SelectObject(mdc, bmp)
    u.PrintWindow(hwnd, mdc, 2)
    bi = BITMAPINFO()
    bi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    bi.bmiHeader.biWidth = w
    bi.bmiHeader.biHeight = -h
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
    with open(out_path, "wb") as f:
        f.write(png)
    print("saved", out_path, w, h)


def lock_buttons(cw, ch, s):
    def px(v):
        return int((v * s) + 0.5) if (v * s) >= 0 else -int(-(v * s) + 0.5)
    cw = max(cw, 320)
    ch = max(ch, 240)
    header = px(60.0)
    avail_h = max(ch - header, 1)
    card_w = max(min(px(640.0), cw - px(32.0)), px(300.0))
    card_h = max(min(px(474.0), avail_h - px(12.0)), px(300.0))
    x = (cw - card_w) // 2
    y = header + max((avail_h - card_h) // 2, px(4.0))
    pad = px(28.0)
    by = y + pad + px(344.0)
    bh = px(44.0)
    bx = x + pad
    bw1 = px(204.0)
    bw2 = px(168.0)
    return ((bx, by, bx + bw1, by + bh), (bx + bw1 + px(12.0), by, bx + bw1 + px(12.0) + bw2, by + bh))


def click(hwnd, rc):
    x = (rc[0] + rc[2]) // 2
    y = (rc[1] + rc[3]) // 2
    lp = ((y & 0xFFFF) << 16) | (x & 0xFFFF)
    u.PostMessageW(hwnd, 0x0201, 1, lp)
    u.PostMessageW(hwnd, 0x0202, 0, lp)


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    shutil.rmtree(CFG, ignore_errors=True)
    os.makedirs(CFG, exist_ok=True)
    with open(os.path.join(CFG, "config.json"), "w", encoding="utf-8") as f:
        json.dump({"device_name": "会议室大屏", "http_port": PORT}, f, ensure_ascii=False)
    now = int(time.time())
    plain = json.dumps({"first_run": now - 8 * 86400, "last_run": now - 8 * 86400 + 60, "license": ""}).encode()
    with open(os.path.join(CFG, "license.dat"), "wb") as f:
        f.write(dpapi_protect(plain))
    proc = subprocess.Popen([EXE, "--no-autostart", "--config-dir", CFG, "--port", str(PORT)],
                            cwd=REPO, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        hwnd = None
        for _ in range(50):
            hwnd = u.FindWindowW("YCCastReceiverMain", None)
            if hwnd:
                break
            time.sleep(0.15)
        time.sleep(2.0)
        grab_hwnd(hwnd, os.path.join(OUT_DIR, "locked.png"))
        cr = wt.RECT(); u.GetClientRect(hwnd, ctypes.byref(cr))
        hdc = u.GetDC(None)
        dpi = g.GetDeviceCaps(hdc, 88) if hdc else 96
        if hdc:
            u.ReleaseDC(None, hdc)
        s = min(max((dpi or 96) / 96.0, 0.85), 1.6)
        _, btn_act = lock_buttons(cr.right - cr.left, cr.bottom - cr.top, s)
        click(hwnd, btn_act)
        dlg = None
        for _ in range(30):
            dlg = u.FindWindowW("YCCastLicenseDlg", None)
            if dlg:
                break
            time.sleep(0.15)
        time.sleep(0.8)
        if dlg:
            grab_hwnd(dlg, os.path.join(OUT_DIR, "license_dialog.png"))
            u.PostMessageW(dlg, 0x0010, 0, 0)  # WM_CLOSE
            time.sleep(0.3)
    finally:
        try:
            proc.terminate(); proc.wait(timeout=4)
        except Exception:
            proc.kill()
        shutil.rmtree(CFG, ignore_errors=True)


if __name__ == "__main__":
    main()
