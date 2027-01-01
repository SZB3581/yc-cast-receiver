"""加密授权与 7 天免费试用的黑盒测试（Windows，仅标准库 + ctypes）。

覆盖：
A. 命令行授权接口（--license-info / --activate）与 DPAPI 存储：
   - 全新目录首次运行 = 免费试用 7 天（trial / active / days_left=7 / trial_end=today+7）；
   - license.dat 为 DPAPI 密文（不含明文机器码、字段名），可被同用户 DPAPI 解密回 JSON；
   - license.dat 损坏时不崩溃并回退为试用；
   - 正确授权码激活成功并持久化（跨进程再次读取仍为 licensed）；
   - 错误机器码 / 篡改签名 / 截断 / 空串 / 已过期授权码均被拒绝（退出码 2、中文原因、状态不变）；
   - 预置 DPAPI 记录：试用到期 expired_trial、授权到期 expired_license、授权失效 invalid_license、
     有效授权覆盖已过期试用、时间回拨（last_run 足够大时仍判定过期）。
B. 锁定态界面与门禁（启动时已过试用期）：
   - 无需 --show 即自动显示主窗口（非全屏）；
   - description.xml 仍可读、friendlyName 正常；
   - 所有 UPnP 控制动作返回 SOAP Fault 705 Transport is locked；
   - SSDP 不回应 M-SEARCH；
   - 点击「一键复制申请信息」后剪贴板包含机器码、版本、设备名与 358167337@qq.com；
   - 点击「输入授权码激活」弹出授权对话框；错误码在对话框内提示且不关闭；
     正确授权码激活后对话框关闭，日志记录激活成功与 SSDP 恢复，GetProtocolInfo 恢复 200，
     SSDP 重新回应 M-SEARCH，重启后仍为已授权。

用法: python tests/test_license.py
依赖: 授权码由 D:\\红果短剧\\授权码计算器 的私钥现签（可用环境变量 LICENSE_CALC_DIR 覆盖）。
"""
import ctypes
import ctypes.wintypes as wt
import datetime
import http.server
import json
import math
import os
import re
import shutil
import socket
import socketserver
import subprocess
import sys
import threading
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from dlna_client import AVT, CMS, soap, transport  # noqa: E402

ROOT = os.path.dirname(HERE)
EXE = os.environ.get("YCCAST_EXE") or os.path.join(ROOT, "target", "release", "YCCastReceiver.exe")
CALC_DIR = os.environ.get("LICENSE_CALC_DIR") or r"D:\红果短剧\授权码计算器"
TD = os.path.join(ROOT, "testdata")
SUPPORT_EMAIL = "358167337@qq.com"
MC_RE = re.compile(r"^[0-9A-F]{5}(-[0-9A-F]{5}){3}$")
TRIAL_DAYS = 7

user32 = ctypes.windll.user32
kernel32 = ctypes.windll.kernel32
crypt32 = ctypes.windll.crypt32
gdi32 = ctypes.windll.gdi32

user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
user32.FindWindowW.restype = wt.HWND
user32.FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]
user32.FindWindowExW.restype = wt.HWND
user32.SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.SendMessageW.restype = ctypes.c_ssize_t
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.PostMessageW.restype = wt.BOOL
user32.GetDlgItem.argtypes = [wt.HWND, ctypes.c_int]
user32.GetDlgItem.restype = wt.HWND
user32.IsWindow.argtypes = [wt.HWND]
user32.IsWindow.restype = wt.BOOL
user32.IsWindowVisible.argtypes = [wt.HWND]
user32.IsWindowVisible.restype = wt.BOOL
user32.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
user32.GetClientRect.restype = wt.BOOL
user32.GetWindowLongW.argtypes = [wt.HWND, ctypes.c_int]
user32.GetWindowLongW.restype = ctypes.c_long

results = []


def check(name, cond, detail=""):
    results.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + ((" | %s" % detail) if detail else ""), flush=True)


def wait_for(fn, timeout=6.0, interval=0.15):
    t0 = time.time()
    while time.time() - t0 < timeout:
        try:
            v = fn()
            if v:
                return v
        except (NameError, AttributeError, TypeError):
            raise
        except Exception:
            pass
        time.sleep(interval)
    return None


# ---------------- 授权码计算器（私钥签发，测试用） ----------------
def load_calc():
    if CALC_DIR not in sys.path:
        sys.path.insert(0, CALC_DIR)
    import license_core  # type: ignore
    from license_privkey import PRIV_D, PRIV_N  # type: ignore
    return license_core, PRIV_N, PRIV_D


def make_code(mc, ymd):
    core, n, d = load_calc()
    return core.build_license(mc, ymd, n, d)


def ymd(dt):
    return dt.strftime("%Y%m%d")


def dashed(ymd_str):
    return "%s-%s-%s" % (ymd_str[:4], ymd_str[4:6], ymd_str[6:8])


# ---------------- DPAPI（与程序 license.dat 相同方式加解密） ----------------
class DATA_BLOB(ctypes.Structure):
    _fields_ = [("cbData", wt.DWORD), ("pbData", ctypes.c_void_p)]


crypt32.CryptProtectData.argtypes = [
    ctypes.POINTER(DATA_BLOB), wt.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
    wt.DWORD, ctypes.POINTER(DATA_BLOB),
]
crypt32.CryptProtectData.restype = wt.BOOL
crypt32.CryptUnprotectData.argtypes = [
    ctypes.POINTER(DATA_BLOB), ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
    wt.DWORD, ctypes.POINTER(DATA_BLOB),
]
crypt32.CryptUnprotectData.restype = wt.BOOL
kernel32.LocalFree.argtypes = [ctypes.c_void_p]
kernel32.LocalFree.restype = ctypes.c_void_p


def dpapi_protect(data: bytes) -> bytes:
    buf = ctypes.create_string_buffer(data, len(data))
    inb = DATA_BLOB(len(data), ctypes.cast(buf, ctypes.c_void_p))
    outb = DATA_BLOB()
    ok = crypt32.CryptProtectData(ctypes.byref(inb), None, None, None, None, 0, ctypes.byref(outb))
    if not ok:
        raise OSError("CryptProtectData failed: %d" % ctypes.GetLastError())
    try:
        return ctypes.string_at(outb.pbData, outb.cbData)
    finally:
        kernel32.LocalFree(outb.pbData)


def dpapi_unprotect(blob: bytes) -> bytes:
    buf = ctypes.create_string_buffer(blob, len(blob))
    inb = DATA_BLOB(len(blob), ctypes.cast(buf, ctypes.c_void_p))
    outb = DATA_BLOB()
    ok = crypt32.CryptUnprotectData(ctypes.byref(inb), None, None, None, None, 0, ctypes.byref(outb))
    if not ok:
        raise OSError("CryptUnprotectData failed: %d" % ctypes.GetLastError())
    try:
        return ctypes.string_at(outb.pbData, outb.cbData)
    finally:
        kernel32.LocalFree(outb.pbData)


def write_record(cfg_dir, first_run, last_run, lic=""):
    os.makedirs(cfg_dir, exist_ok=True)
    plain = json.dumps({"first_run": int(first_run), "last_run": int(last_run), "license": lic}).encode("utf-8")
    with open(os.path.join(cfg_dir, "license.dat"), "wb") as f:
        f.write(dpapi_protect(plain))


# ---------------- 命令行 ----------------
def run_cli(cfg_dir, *extra, timeout=25):
    p = subprocess.run([EXE, "--config-dir", cfg_dir, *extra], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
    out = p.stdout.decode("utf-8", "replace")
    err = p.stderr.decode("utf-8", "replace")
    obj = None
    for line in reversed(out.splitlines()):
        line = line.strip()
        if line.startswith("{"):
            try:
                obj = json.loads(line)
                break
            except Exception:
                pass
    return p.returncode, obj, out + err


def cli_info(cfg_dir):
    return run_cli(cfg_dir, "--license-info")


def cli_activate(cfg_dir, code):
    return run_cli(cfg_dir, "--activate", code)


def fresh(name):
    d = os.path.join(TD, name)
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d, exist_ok=True)
    return d


# ---------------- 剪贴板 ----------------
user32.OpenClipboard.argtypes = [wt.HWND]
user32.OpenClipboard.restype = wt.BOOL
user32.EmptyClipboard.restype = wt.BOOL
user32.CloseClipboard.restype = wt.BOOL
user32.GetClipboardData.argtypes = [wt.UINT]
user32.GetClipboardData.restype = ctypes.c_void_p
user32.SetClipboardData.argtypes = [wt.UINT, ctypes.c_void_p]
user32.SetClipboardData.restype = ctypes.c_void_p
kernel32.GlobalAlloc.argtypes = [wt.UINT, ctypes.c_size_t]
kernel32.GlobalAlloc.restype = ctypes.c_void_p
kernel32.GlobalLock.argtypes = [ctypes.c_void_p]
kernel32.GlobalLock.restype = ctypes.c_void_p
kernel32.GlobalUnlock.argtypes = [ctypes.c_void_p]
kernel32.GlobalUnlock.restype = wt.BOOL
CF_UNICODETEXT = 13


def set_clipboard(text):
    data = (text + "\0").encode("utf-16-le")
    for _ in range(20):
        if user32.OpenClipboard(None):
            break
        time.sleep(0.05)
    else:
        return False
    try:
        user32.EmptyClipboard()
        h = kernel32.GlobalAlloc(0x0002, len(data))
        p = kernel32.GlobalLock(h)
        ctypes.memmove(p, data, len(data))
        kernel32.GlobalUnlock(h)
        user32.SetClipboardData(CF_UNICODETEXT, h)
    finally:
        user32.CloseClipboard()
    return True


def get_clipboard():
    for _ in range(20):
        if user32.OpenClipboard(None):
            break
        time.sleep(0.05)
    else:
        return ""
    try:
        h = user32.GetClipboardData(CF_UNICODETEXT)
        if not h:
            return ""
        p = kernel32.GlobalLock(h)
        if not p:
            return ""
        try:
            return ctypes.wstring_at(p)
        finally:
            kernel32.GlobalUnlock(h)
    finally:
        user32.CloseClipboard()


# ---------------- 窗口与布局 ----------------
WM_SETTEXT = 0x000C
WM_GETTEXT = 0x000D
WM_COMMAND = 0x0111
WM_LBUTTONDOWN = 0x0201
WM_LBUTTONUP = 0x0202
ID_LICENSE_EDIT = 2201
ID_LICENSE_ERR = 2202
ID_LICENSE_OK = 1
MAIN_CLASS = "YCCastReceiverMain"
DLG_CLASS = "YCCastLicenseDlg"


def set_text(hwnd, text):
    buf = ctypes.create_unicode_buffer(text)
    user32.SendMessageW(hwnd, WM_SETTEXT, 0, ctypes.addressof(buf))


def get_text(hwnd, n=2048):
    buf = ctypes.create_unicode_buffer(n)
    got = user32.SendMessageW(hwnd, WM_GETTEXT, n, ctypes.addressof(buf))
    return buf.value if got >= 0 else ""


def dpi_scale():
    gdi32.GetDeviceCaps.argtypes = [wt.HDC, ctypes.c_int]
    gdi32.GetDeviceCaps.restype = ctypes.c_int
    user32.GetDC.argtypes = [wt.HWND]
    user32.GetDC.restype = wt.HDC
    user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
    hdc = user32.GetDC(None)
    dpi = gdi32.GetDeviceCaps(hdc, 88) if hdc else 96
    if hdc:
        user32.ReleaseDC(None, hdc)
    if dpi <= 0:
        dpi = 96
    return min(max(dpi / 96.0, 0.85), 1.6)


def lock_buttons(cw, ch, s):
    """与 src/ui_paint.rs 的 lock_card_rect / lock_buttons 保持同一几何公式。"""
    def px(v):
        return int(math.floor(v * s + 0.5))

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
    b1 = (bx, by, bx + bw1, by + bh)
    b2 = (bx + bw1 + px(12.0), by, bx + bw1 + px(12.0) + bw2, by + bh)
    return b1, b2


def click(hwnd, rc):
    x = (rc[0] + rc[2]) // 2
    y = (rc[1] + rc[3]) // 2
    lp = ((y & 0xFFFF) << 16) | (x & 0xFFFF)
    user32.PostMessageW(hwnd, WM_LBUTTONDOWN, 1, lp)
    user32.PostMessageW(hwnd, WM_LBUTTONUP, 0, lp)
    return x, y


def local_ip():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect(("223.5.5.5", 80))
        return s.getsockname()[0]
    finally:
        s.close()


def msearch(port, ip, timeout=2.2):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 2)
    s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(ip))
    s.bind((ip, 0))
    s.settimeout(0.3)
    msg = ('M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: "ssdp:discover"\r\nMX: 1\r\n'
           'ST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n').encode()
    s.sendto(msg, ("239.255.255.250", 1900))
    out = []
    t0 = time.time()
    while time.time() - t0 < timeout:
        try:
            d, _a = s.recvfrom(4096)
            txt = d.decode("utf-8", "replace")
            if ":%d/description.xml" % port in txt:
                out.append(txt)
        except socket.timeout:
            pass
    s.close()
    return out


def read_log(cfg_dir):
    p = os.path.join(cfg_dir, "logs", "receiver.log")
    try:
        with open(p, "r", encoding="utf-8", errors="replace") as f:
            return f.read()
    except Exception:
        return ""


# ---------------- 本地媒体服务器（验证“到期后不拉流/不播放”） ----------------
ID_LICENSE_COPY = 3
_media_hits = []


class _MediaHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        _media_hits.append(self.path)
        path = os.path.join(TD, os.path.basename(self.path))
        if not os.path.isfile(path):
            self.send_error(404)
            return
        size = os.path.getsize(path)
        rng = self.headers.get("Range")
        start = 0
        if rng and rng.startswith("bytes="):
            try:
                start = int(rng.split("=")[1].split("-")[0])
            except Exception:
                start = 0
        self.send_response(206 if rng else 200)
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Content-Length", str(size - start))
        self.send_header("Accept-Ranges", "bytes")
        if rng:
            self.send_header("Content-Range", "bytes %d-%d/%d" % (start, size - 1, size))
        self.end_headers()
        try:
            with open(path, "rb") as f:
                f.seek(start)
                while True:
                    chunk = f.read(64 * 1024)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
        except Exception:
            pass


def start_media_server(port):
    del _media_hits[:]
    srv = socketserver.ThreadingTCPServer(("127.0.0.1", port), _MediaHandler)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def try_cast(port, http_port, name="sample_long.mp4"):
    """模拟手机端 DLNA 投屏：SetAVTransportURI + Play，返回 (set_st, play_st, body_tail)。"""
    uri = "http://127.0.0.1:%d/%s" % (http_port, name)
    st1, b1 = soap("127.0.0.1", port, AVT, "SetAVTransportURI",
                   [("InstanceID", 0), ("CurrentURI", uri), ("CurrentURIMetaData", "")])
    if st1 != 200:
        return st1, 0, b1
    st2, b2 = soap("127.0.0.1", port, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
    return st1, st2, b2


# ============================================================================
# A. 命令行与存储
# ============================================================================
def test_cli_and_storage():
    today = datetime.date.today()
    now = int(time.time())

    # --- A1. 首次运行 = 7 天试用 ---
    d = fresh("license_trial")
    rc, info, raw = cli_info(d)
    check("A1 --license-info 退出码 0 且输出合法 JSON", rc == 0 and isinstance(info, dict), raw.strip()[:120])
    info = info or {}
    mc = info.get("machine_code", "")
    check("A1 机器码格式为 5 位一组 ×4 的 20 位大写十六进制", bool(MC_RE.match(mc)), mc)
    check("A1 首次运行为免费试用（trial / active / 7 天）",
          info.get("state") == "trial" and info.get("active") is True and info.get("days_left") == 7,
          json.dumps({k: info.get(k) for k in ("state", "active", "days_left", "trial_days")}, ensure_ascii=False))
    exp_trial_end = (today + datetime.timedelta(days=TRIAL_DAYS)).strftime("%Y-%m-%d")
    check("A1 试用截止日 = 今天 + 7 天", info.get("trial_end") == exp_trial_end, "%s vs %s" % (info.get("trial_end"), exp_trial_end))
    check("A1 版本号为 1.3.2", info.get("version") == "1.3.2", info.get("version"))
    check("A1 未激活时 authorized_expire 为空", info.get("licensed_expire") == "", info.get("licensed_expire"))

    # --- A2. license.dat 为 DPAPI 密文 ---
    lf = os.path.join(d, "license.dat")
    blob = open(lf, "rb").read() if os.path.isfile(lf) else b""
    check("A2 生成 license.dat", len(blob) > 100, "%d bytes" % len(blob))
    txt = blob.decode("utf-8", "replace")
    check("A2 license.dat 非明文（不含机器码/JSON 字段名）",
          mc not in txt and "first_run" not in txt and "license" not in txt and not blob.startswith(b"{"))
    try:
        rec = json.loads(dpapi_unprotect(blob).decode("utf-8"))
    except Exception as e:
        rec = {}
        check("A2 license.dat 可用当前用户 DPAPI 解密回 JSON", False, str(e))
    else:
        check("A2 license.dat 可用当前用户 DPAPI 解密回 JSON",
              isinstance(rec.get("first_run"), int) and isinstance(rec.get("last_run"), int) and rec.get("license") == "",
              json.dumps(rec))

    # --- A3. 重复查询稳定（不重置试用） ---
    rc2, info2, _ = cli_info(d)
    check("A3 重复 --license-info 试用截止日不变", rc2 == 0 and (info2 or {}).get("trial_end") == info.get("trial_end") and (info2 or {}).get("days_left") == 7,
          json.dumps({k: (info2 or {}).get(k) for k in ("trial_end", "days_left")}))

    # --- A4. license.dat 损坏不崩溃 ---
    with open(lf, "wb") as f:
        f.write(b"not-a-dpapi-blob\x00\x01\x02" + os.urandom(64))
    rc3, info3, raw3 = cli_info(d)
    check("A4 license.dat 损坏时 --license-info 不崩溃、仍输出 JSON", rc3 == 0 and isinstance(info3, dict) and info3.get("ok") is True,
          raw3.strip()[:120])

    # --- A5. 激活：空串/格式错误/截断/篡改/错机码/过期 ---
    d2 = fresh("license_activate")
    rc, info, _ = cli_info(d2)
    mc = info["machine_code"]
    rc, out, raw = cli_activate(d2, "")
    check("A5 空授权码被拒绝（退出码 2、error 含提示）", rc == 2 and (out or {}).get("ok") is False and "授权码" in ((out or {}).get("error") or ""),
          raw.strip()[:160])
    rc, out, raw = cli_activate(d2, "ACPAY1.abc.def")
    check("A5 畸形授权码被拒绝（退出码 2）", rc == 2 and (out or {}).get("ok") is False and (out or {}).get("error"),
          (out or {}).get("error"))
    valid_code = make_code(mc, ymd(today + datetime.timedelta(days=30)))
    truncated = ".".join(valid_code.split(".")[:2])
    rc, out, raw = cli_activate(d2, truncated)
    check("A5 截断的授权码被拒绝（退出码 2）", rc == 2 and (out or {}).get("ok") is False, (out or {}).get("error"))
    sig = valid_code.split(".")[2]
    bad_sig = ("A" if sig[0] != "A" else "B") + sig[1:]
    tampered = valid_code.split(".")[0] + "." + valid_code.split(".")[1] + "." + bad_sig
    rc, out, raw = cli_activate(d2, tampered)
    check("A5 篡改签名的授权码被拒绝（退出码 2、签名校验失败）", rc == 2 and (out or {}).get("ok") is False and "签名校验失败" in ((out or {}).get("error") or ""),
          (out or {}).get("error"))
    wrong_code = make_code("AAAAA-BBBBB-CCCCC-DDDDD", ymd(today + datetime.timedelta(days=30)))
    rc, out, raw = cli_activate(d2, wrong_code)
    check("A5 其它机器码的授权码被拒绝（退出码 2、提示本机不匹配）",
          rc == 2 and (out or {}).get("ok") is False and "不匹配" in ((out or {}).get("error") or ""), (out or {}).get("error"))
    expired_code = make_code(mc, ymd(today - datetime.timedelta(days=1)))
    rc, out, raw = cli_activate(d2, expired_code)
    check("A5 已过期授权码被拒绝（退出码 2、提示已过期）",
          rc == 2 and (out or {}).get("ok") is False and "过期" in ((out or {}).get("error") or ""), (out or {}).get("error"))
    rc, info, _ = cli_info(d2)
    check("A5 多次失败激活后状态保持为试用", rc == 0 and (info or {}).get("state") == "trial" and (info or {}).get("active") is True)

    # --- A6. 合法授权码激活成功并持久化 ---
    exp30 = today + datetime.timedelta(days=30)
    rc, out, raw = cli_activate(d2, "  \r\n" + valid_code + "\r\n ")
    check("A6 合法授权码（带首尾空白/换行）激活成功（退出码 0）",
          rc == 0 and (out or {}).get("ok") is True and (out or {}).get("state") == "licensed" and (out or {}).get("active") is True,
          raw.strip()[:200])
    check("A6 授权状态包含到期日与剩余天数",
          (out or {}).get("licensed_expire") == dashed(ymd(exp30)) and (out or {}).get("days_left") == 30,
          json.dumps({k: (out or {}).get(k) for k in ("licensed_expire", "days_left")}, ensure_ascii=False))
    rc, info, _ = cli_info(d2)
    check("A6 授权码已持久化（再次读取仍为 licensed）",
          rc == 0 and (info or {}).get("state") == "licensed" and (info or {}).get("licensed_expire") == dashed(ymd(exp30)))
    rec2 = json.loads(dpapi_unprotect(open(os.path.join(d2, "license.dat"), "rb").read()).decode("utf-8"))
    check("A6 license.dat 中保存了授权码原文（DPAPI 密文内）", rec2.get("license") == valid_code)
    rc, out, raw = cli_activate(d2, expired_code)
    rc_after, info_after, _ = cli_info(d2)
    check("A6 已授权后再次提交无效码失败且原授权不受影响",
          rc == 2 and (info_after or {}).get("state") == "licensed" and (info_after or {}).get("licensed_expire") == dashed(ymd(exp30)),
          (out or {}).get("error"))

    # --- A7. 预置记录评估：过期/失效/覆盖/回拨 ---
    d3 = fresh("license_states")
    write_record(d3, now - 8 * 86400, now - 8 * 86400 + 60, "")
    rc, info, _ = cli_info(d3)
    exp_end = datetime.date.fromtimestamp((now - 8 * 86400) + TRIAL_DAYS * 86400).strftime("%Y-%m-%d")
    check("A7 试用满 7 天后锁定（expired_trial / active=false / days_left=0）",
          rc == 0 and (info or {}).get("state") == "expired_trial" and (info or {}).get("active") is False and (info or {}).get("days_left") == 0,
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "days_left", "reason")}, ensure_ascii=False))
    check("A7 试用到期日与原因正确", (info or {}).get("trial_end") == exp_end and "到期" in ((info or {}).get("reason") or ""),
          "%s | %s" % ((info or {}).get("trial_end"), (info or {}).get("reason")))
    # 时间回拨：first_run 久远但 last_run 被推到未来 → 仍判定过期
    write_record(d3, now - 8 * 86400, now + 30 * 86400, "")
    rc, info, _ = cli_info(d3)
    check("A7 回拨系统时间无法恢复试用（仍 locked）", (info or {}).get("active") is False and (info or {}).get("state") == "expired_trial",
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "days_left")}))

    write_record(d3, now - 3 * 86400, now - 60, expired_code)
    rc, info, _ = cli_info(d3)
    check("A7 已过期授权码优先于试用：expired_license / active=false",
          rc == 0 and (info or {}).get("state") == "expired_license" and (info or {}).get("active") is False and "到期" in ((info or {}).get("reason") or ""),
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "licensed_expire", "reason")}, ensure_ascii=False))

    write_record(d3, now - 8 * 86400, now - 60, "ACPAY1.bad.code")
    rc, info, _ = cli_info(d3)
    check("A7 无效授权码且试用已结束：invalid_license / active=false",
          rc == 0 and (info or {}).get("state") == "invalid_license" and (info or {}).get("active") is False and bool((info or {}).get("reason")),
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "reason")}, ensure_ascii=False))

    write_record(d3, now - 30 * 86400, now - 60, valid_code)
    rc, info, _ = cli_info(d3)
    check("A7 有效授权码覆盖已过期试用：licensed / active=true",
          rc == 0 and (info or {}).get("state") == "licensed" and (info or {}).get("active") is True,
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "licensed_expire")}))

    write_record(d3, now - 3 * 86400, now - 60, "garbage")
    rc, info, _ = cli_info(d3)
    check("A7 试用期内无效授权码仍可继续试用（trial / active=true）",
          rc == 0 and (info or {}).get("state") == "trial" and (info or {}).get("active") is True,
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "days_left")}))

    for name in ("license_trial", "license_activate", "license_states"):
        shutil.rmtree(os.path.join(TD, name), ignore_errors=True)


# ============================================================================
# B. 锁定态界面 / 门禁 / 一键复制 / 对话框激活
# ============================================================================
def test_locked_ui():
    today = datetime.date.today()
    now = int(time.time())
    d = fresh("license_ui")
    port = 39895
    with open(os.path.join(d, "config.json"), "w", encoding="utf-8") as f:
        json.dump({"device_name": "测试投屏机", "http_port": port}, f, ensure_ascii=False)

    # 先取机器码，再写入“8 天前首次运行”的试用记录（试用已到期）
    rc, info, raw = cli_info(d)
    if not info:
        check("B0 获取机器码失败", False, raw)
        return
    mc = info["machine_code"]
    write_record(d, now - 8 * 86400, now - 8 * 86400 + 60, "")
    good_code = make_code(mc, ymd(today + datetime.timedelta(days=30)))

    ip = local_ip()
    proc = subprocess.Popen(
        [EXE, "--config-dir", d, "--port", str(port), "--no-autostart"],
        cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        # --- B1. 启动即显示主窗口（未传 --show），且非全屏 ---
        main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None), 8)
        check("B1 主窗口已创建", bool(main_hwnd))
        vis = wait_for(lambda: user32.IsWindowVisible(main_hwnd) != 0, 5)
        check("B1 授权到期时无需 --show 自动显示授权页窗口", bool(vis))
        check("B1 锁定页以普通窗口显示（非全屏 WS_POPUP）", (user32.GetWindowLongW(main_hwnd, -16) & 0x80000000) == 0,
              hex(user32.GetWindowLongW(main_hwnd, -16) & 0xFFFFFFFF))
        check("B1 日志记录授权状态为到期且服务锁定",
              wait_for(lambda: "免费试用已到期" in read_log(d) and "当前授权不可用" in read_log(d), 3) is not None,
              [ln for ln in read_log(d).splitlines() if "授权" in ln][:3])

        # --- B2. 设备描述仍可访问 ---
        try:
            xml = urllib.request.urlopen("http://127.0.0.1:%d/description.xml" % port, timeout=3).read().decode("utf-8")
        except Exception as e:
            xml = ""
            check("B2 description.xml 可访问", False, str(e))
        else:
            m = re.search(r"<friendlyName>(.*?)</friendlyName>", xml)
            check("B2 description.xml 仍可访问且 friendlyName 正常", xml != "" and (m.group(1) if m else "") == "测试投屏机",
                  m.group(1) if m else "")
        st, body = soap("127.0.0.1", port, CMS, "GetProtocolInfo", [])
        check("B2 锁定时控制动作返回 SOAP Fault 705 Transport is locked",
              st == 500 and "705" in body and "Transport is locked" in body, "status=%s body=%s" % (st, body[:160]))
        st, body = soap("127.0.0.1", port, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", "http://127.0.0.1:9/x.mp4"), ("CurrentURIMetaData", "")])
        check("B2 锁定时 SetAVTransportURI 返回 705", st == 500 and "705" in body, "status=%s" % st)
        st, body = soap("127.0.0.1", port, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
        check("B2 锁定时 Play 返回 705", st == 500 and "705" in body, "status=%s" % st)

        # --- B3. SSDP 不回应 M-SEARCH ---
        time.sleep(0.4)
        r = msearch(port, ip, 1.6)
        check("B3 锁定时 SSDP 不回应 M-SEARCH", len(r) == 0, "%d 条回复" % len(r))

        # --- B4. 点击「一键复制申请信息」 ---
        cr = wt.RECT()
        user32.GetClientRect(main_hwnd, ctypes.byref(cr))
        cw, ch = cr.right - cr.left, cr.bottom - cr.top
        s = dpi_scale()
        btn_copy, btn_act = lock_buttons(cw, ch, s)
        set_clipboard("___sentinel___")
        cx, cy = click(main_hwnd, btn_copy)
        clip = wait_for(lambda: (lambda t: t if mc in t else "")(get_clipboard()), 3)
        clip = clip or ""
        check("B4 点击「一键复制申请信息」后剪贴板写入申请信息",
              mc in clip and SUPPORT_EMAIL in clip and "v1.3.2" in clip and "测试投屏机" in clip,
              "click=(%d,%d) client=%dx%d s=%.2f copy_rect=%s clip=%r" % (cx, cy, cw, ch, s, btn_copy, clip[:120]))
        check("B4 申请信息包含请求模板要素（授权申请 / 收件邮箱 / 机器码行）",
              "【投屏软件授权申请】" in clip and ("收件邮箱：%s" % SUPPORT_EMAIL) in clip and ("机器码：%s" % mc) in clip and "请根据以上机器码" in clip,
              clip.replace("\n", " / ")[:200])
        check("B4 日志记录一键复制成功", wait_for(lambda: "一键复制授权申请信息：成功" in read_log(d), 2) is not None)

        # --- B5. 点击「输入授权码激活」打开模态对话框 ---
        click(main_hwnd, btn_act)
        dlg = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None), 5)
        check("B5 点击「输入授权码激活」弹出授权对话框", bool(dlg))
        edit = user32.FindWindowExW(dlg, None, "EDIT", None) if dlg else None
        check("B5 对话框包含授权码输入框", bool(edit))
        if dlg and edit:
            # 错误授权码：留在对话框内并显示中文原因
            set_text(edit, "ACPAY1.bad.code")
            user32.PostMessageW(dlg, WM_COMMAND, ID_LICENSE_OK, 0)
            err = wait_for(lambda: (lambda t: t if "激活失败" in t else "")(get_text(user32.GetDlgItem(dlg, ID_LICENSE_ERR))), 3) or ""
            check("B5 无效授权码在对话框内提示「激活失败：…」且对话框保持打开",
                  bool(err) and user32.IsWindow(dlg) != 0, err)
            # 其它机器码的授权码
            set_text(edit, make_code("AAAAA-BBBBB-CCCCC-DDDDD", ymd(today + datetime.timedelta(days=30))))
            user32.PostMessageW(dlg, WM_COMMAND, ID_LICENSE_OK, 0)
            err2 = wait_for(lambda: (lambda t: t if "激活失败" in t and "不匹配" in t else "")(get_text(user32.GetDlgItem(dlg, ID_LICENSE_ERR))), 3) or ""
            check("B5 其它机器码的授权码提示不匹配且对话框保持打开", bool(err2) and user32.IsWindow(dlg) != 0, err2)
            # 正确授权码：激活成功并关闭对话框
            set_text(edit, good_code)
            user32.PostMessageW(dlg, WM_COMMAND, ID_LICENSE_OK, 0)
            gone = wait_for(lambda: not user32.IsWindow(dlg), 4)
            check("B5 正确授权码激活后对话框自动关闭", bool(gone))
            check("B5 日志记录对话框激活成功及授权生效",
                  wait_for(lambda: "对话框激活授权成功" in read_log(d) and "授权激活成功" in read_log(d), 3) is not None,
                  [ln for ln in read_log(d).splitlines() if "授权" in ln][-4:])
            # 解锁后 UPnP 恢复
            ok_proto = wait_for(lambda: soap("127.0.0.1", port, CMS, "GetProtocolInfo", [])[0] == 200, 4)
            check("B5 激活后 UPnP 控制动作恢复（GetProtocolInfo 200）", bool(ok_proto))
            st, body = soap("127.0.0.1", port, AVT, "SetAVTransportURI", [("InstanceID", 0), ("CurrentURI", "http://127.0.0.1:9/x.mp4"), ("CurrentURIMetaData", "")])
            check("B5 激活后 SetAVTransportURI 恢复 200", st == 200, "status=%s body=%s" % (st, body[:120]))
            # 解锁后 SSDP 恢复通告
            ok_ssdp = wait_for(lambda: len(msearch(port, ip, 1.2)) > 0, 5)
            check("B5 激活后 SSDP 自动恢复回应 M-SEARCH", bool(ok_ssdp), "日志=%s" % ([ln for ln in read_log(d).splitlines() if "SSDP" in ln][-3:],))
            check("B5 日志记录 SSDP 授权可用并开始通告", "SSDP 授权可用，已开始通告" in read_log(d))
            # 授权持久化（通过应用日志与结束进程后 CLI 校验）
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=4)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass
        time.sleep(0.3)

    # --- B6. 重启后仍保持已授权 ---
    rc, info, raw = cli_info(d)
    check("B6 重启后 CLI 读取仍为已授权（licensed / active）",
          rc == 0 and (info or {}).get("state") == "licensed" and (info or {}).get("active") is True,
          json.dumps({k: (info or {}).get(k) for k in ("state", "active", "licensed_expire")}))
    check("B6 授权到期日 = 今天 + 30 天", (info or {}).get("licensed_expire") == dashed(ymd(today + datetime.timedelta(days=30))),
          (info or {}).get("licensed_expire"))

    # --- B7. 锁定态下取消对话框不激活 ---
    write_record(d, now - 8 * 86400, now - 8 * 86400 + 60, "")
    proc = subprocess.Popen(
        [EXE, "--config-dir", d, "--port", str(port), "--no-autostart"],
        cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None), 8)
        wait_for(lambda: user32.IsWindowVisible(main_hwnd) != 0, 5)
        cr = wt.RECT()
        user32.GetClientRect(main_hwnd, ctypes.byref(cr))
        _, btn_act = lock_buttons(cr.right - cr.left, cr.bottom - cr.top, dpi_scale())
        click(main_hwnd, btn_act)
        dlg = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None), 5)
        check("B7 再次以到期试用启动，对话框可打开", bool(dlg))
        if dlg:
            user32.PostMessageW(dlg, WM_COMMAND, 2, 0)
            check("B7 点击取消后对话框关闭且未激活", wait_for(lambda: not user32.IsWindow(dlg), 3) is not None)
            st, body = soap("127.0.0.1", port, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
            check("B7 取消后仍为锁定态（Play 返回 705）", st == 500 and "705" in body, "status=%s" % st)
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=4)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass
        time.sleep(0.3)
        shutil.rmtree(d, ignore_errors=True)



# ---------------- 顶栏授权徽标（GDI 文本测量，与 ui_paint::measure_text 相同） ----------------
user32.DrawTextW.argtypes = [wt.HDC, wt.LPCWSTR, ctypes.c_int, ctypes.POINTER(wt.RECT), wt.UINT]
user32.DrawTextW.restype = ctypes.c_int
gdi32.CreateFontW.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                              wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.LPCWSTR]
gdi32.CreateFontW.restype = wt.HFONT
gdi32.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]
gdi32.SelectObject.restype = wt.HGDIOBJ
gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
gdi32.DeleteObject.restype = wt.BOOL
user32.GetDC.argtypes = [wt.HWND]
user32.GetDC.restype = wt.HDC
user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]


def measure_text_px(hwnd, text, font_px, weight):
    hdc = user32.GetDC(hwnd)
    font = gdi32.CreateFontW(-int(font_px), 0, 0, 0, int(weight), 0, 0, 0, 1, 0, 0, 5, 0, "Microsoft YaHei UI")
    old = gdi32.SelectObject(hdc, font)
    r = wt.RECT(0, 0, 0, 0)
    user32.DrawTextW(hdc, text, -1, ctypes.byref(r), 0x400 | 0x20 | 0x800)
    gdi32.SelectObject(hdc, old)
    gdi32.DeleteObject(font)
    user32.ReleaseDC(hwnd, hdc)
    return r.right - r.left


def fs(v, s):
    return max(8, int(math.floor(v * s + 0.5)))


def badge_rect(hwnd, s, badge_text, status_label="等待连接"):
    """与 paint_header 相同的几何：状态胶囊左侧的授权徽标胶囊。"""
    def px(v):
        return int(math.floor(v * s + 0.5))

    cr = wt.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(cr))
    cw = cr.right - cr.left
    m = px(20.0)
    tp = fs(12.0, s)
    tw = measure_text_px(hwnd, status_label, tp, 600)
    pill_w = tw + px(40.0)
    pill_left = cw - m - pill_w
    bpx = fs(11.5, s)
    bdw = measure_text_px(hwnd, badge_text, bpx, 600)
    bpad = px(12.0)
    bh = px(28.0)
    bxr = pill_left - px(10.0)
    bxl = bxr - (bdw + 2 * bpad)
    return (bxl, (px(60.0) - bh) // 2, bxr, (px(60.0) - bh) // 2 + bh)


def static_text(dlg, ctrl_id):
    h = user32.GetDlgItem(dlg, ctrl_id)
    return get_text(h) if h else ""


def test_badge_click():
    """普通界面（试用中 / 已授权）点击顶栏授权徽标 → 弹出「本机信息与授权」，可查看机器码并输入授权码。"""
    today = datetime.date.today()
    d = fresh("license_badge")
    port = 39896
    with open(os.path.join(d, "config.json"), "w", encoding="utf-8") as f:
        json.dump({"device_name": "会议室大屏", "http_port": port}, f, ensure_ascii=False)
    rc, info, raw = cli_info(d)
    if not info:
        check("C0 获取机器码失败", False, raw)
        return
    mc = info["machine_code"]
    good_code = make_code(mc, ymd(today + datetime.timedelta(days=30)))
    proc = subprocess.Popen(
        [EXE, "--config-dir", d, "--port", str(port), "--no-autostart", "--show"],
        cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None), 8)
        wait_for(lambda: user32.IsWindowVisible(main_hwnd) != 0, 5)
        ready = wait_for(lambda: soap("127.0.0.1", port, CMS, "GetProtocolInfo", [])[0] == 200, 6)
        check("C1 试用中启动：窗口可见且服务可用（GetProtocolInfo 200）", bool(main_hwnd) and bool(ready))
        time.sleep(0.6)  # 等待首帧绘制写入徽标命中矩形
        s = dpi_scale()
        badge_text = "试用剩余 7 天"
        br = badge_rect(main_hwnd, s, badge_text)
        click(main_hwnd, br)
        dlg = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None), 5)
        check("C1 点击顶栏「试用剩余 7 天」授权徽标弹出本机信息与授权对话框", bool(dlg), "rect=%s" % (br,))
        if dlg:
            mc_txt = static_text(dlg, 2203)
            check("C2 对话框展示本机机器码", mc in mc_txt and "本机机器码" in mc_txt, mc_txt)
            statics = []
            for cid in range(2202, 2208):
                t = static_text(dlg, cid)
                if t:
                    statics.append(t)
            all_txt = " | ".join(statics)
            check("C2 对话框展示当前授权状态（免费试用中 · 剩余 7 天）", "当前授权状态" in all_txt and "免费试用中" in all_txt and "剩余 7 天" in all_txt, all_txt[:200])
            check("C2 对话框展示设备名称与软件版本", "会议室大屏" in all_txt and "v1.3.2" in all_txt, all_txt[:200])
            edit = user32.FindWindowExW(dlg, None, "EDIT", None)
            check("C2 对话框包含授权码输入框", bool(edit))
            # 「一键复制本页信息」：复制机器码 / 授权状态 / 设备名称 / 版本 / 收件邮箱
            copy_btn = user32.GetDlgItem(dlg, ID_LICENSE_COPY)
            check("C2 对话框包含「一键复制本页信息」按钮",
                  bool(copy_btn) and get_text(copy_btn) == "一键复制本页信息",
                  get_text(copy_btn) if copy_btn else "无按钮")
            set_clipboard("___sentinel___")
            user32.PostMessageW(dlg, WM_COMMAND, ID_LICENSE_COPY, 0)
            clip = wait_for(lambda: (lambda t: t if mc in t else "")(get_clipboard()), 3) or ""
            check("C2 点击「一键复制本页信息」后剪贴板含机器码/授权状态/设备名称/版本/收件邮箱",
                  mc in clip and "免费试用中" in clip and "剩余 7 天" in clip and "会议室大屏" in clip
                  and "v1.3.2" in clip and ("收件邮箱：%s" % SUPPORT_EMAIL) in clip and "软件版本" in clip,
                  clip.replace("\n", " / ")[:220])
            check("C2 日志记录对话框一键复制本页信息成功",
                  wait_for(lambda: "对话框一键复制本页信息：成功" in read_log(d), 2) is not None)
            if copy_btn:
                changed = wait_for(lambda: get_text(copy_btn) == "已复制本页信息", 2)
                check("C2 复制后按钮文字变为「已复制本页信息」", bool(changed), get_text(copy_btn))
                restored = wait_for(lambda: get_text(copy_btn) == "一键复制本页信息", 4)
                check("C2 约 1.6 秒后按钮文字恢复为「一键复制本页信息」", bool(restored), get_text(copy_btn))
            note_txt = static_text(dlg, 2206)
            check("C2 对话框提示可把本页信息发送到 358167337@qq.com 申请授权码",
                  "申请授权码" in note_txt and "一键复制本页信息" in note_txt
                  and ("发送到邮箱 %s" % SUPPORT_EMAIL) in note_txt and "通过该邮箱发送" in note_txt,
                  note_txt[:140])
            # 直接在此对话框粘贴授权码激活
            if edit:
                set_text(edit, good_code)
                user32.PostMessageW(dlg, WM_COMMAND, ID_LICENSE_OK, 0)
                gone = wait_for(lambda: not user32.IsWindow(dlg), 4)
                check("C3 在徽标弹出的对话框中输入授权码后激活成功并关闭", bool(gone))
            ok_log = wait_for(lambda: "对话框激活授权成功" in read_log(d), 3)
            check("C3 日志记录激活成功", ok_log is not None)
            time.sleep(0.6)
        # 激活后徽标变为「已授权 · 至 YYYY-MM-DD」，再次点击仍可弹出并显示已授权状态
        exp_dashed = dashed(ymd(today + datetime.timedelta(days=30)))
        br2 = badge_rect(main_hwnd, s, "已授权 · 至 %s" % exp_dashed)
        click(main_hwnd, br2)
        dlg2 = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None), 5)
        check("C4 激活后点击「已授权 · 至 日期」徽标再次弹出对话框", bool(dlg2), "rect=%s" % (br2,))
        if dlg2:
            txt2 = " | ".join(t for t in (static_text(dlg2, cid) for cid in range(2200, 2210)) if t)
            check("C4 对话框显示已授权状态与有效期", "已授权" in txt2 and exp_dashed in txt2, txt2[:200])
            set_clipboard("___sentinel___")
            user32.PostMessageW(dlg2, WM_COMMAND, ID_LICENSE_COPY, 0)
            clip2 = wait_for(lambda: (lambda t: t if exp_dashed in t else "")(get_clipboard()), 3) or ""
            check("C4 已授权时一键复制本页信息含有效期 30 天后的到期日",
                  ("已授权 · 有效期至 %s" % exp_dashed) in clip2 and mc in clip2 and "会议室大屏" in clip2,
                  clip2.replace("\n", " / ")[:200])
            user32.PostMessageW(dlg2, WM_COMMAND, 2, 0)
            check("C4 取消后对话框关闭且服务保持可用", wait_for(lambda: not user32.IsWindow(dlg2), 3) is not None
                  and soap("127.0.0.1", port, CMS, "GetProtocolInfo", [])[0] == 200)
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=4)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass
        time.sleep(0.3)
    rc, info2, _ = cli_info(d)
    check("C5 激活结果持久化（重启后 CLI 读取为 licensed）",
          rc == 0 and (info2 or {}).get("state") == "licensed" and (info2 or {}).get("active") is True,
          json.dumps({k: (info2 or {}).get(k) for k in ("state", "active", "licensed_expire")}))
    shutil.rmtree(d, ignore_errors=True)


# ============================================================================
# D. 授权到期后无法投屏（端到端门禁验证）
# ============================================================================
def _stop_proc(proc):
    try:
        proc.terminate()
        proc.wait(timeout=4)
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass
    time.sleep(0.3)


def _blocked_cast_checks(tag, port, ip, http_port, hwnd):
    """到期锁定态下：搜不到设备、控制动作被 705 拒绝、媒体服务器零拉流、界面回到授权页。"""
    r = msearch(port, ip, 1.6)
    check("%s 到期后 SSDP 不回应 M-SEARCH（手机端搜不到投屏设备）" % tag, len(r) == 0, "%d 条回复" % len(r))
    hits0 = len(_media_hits)
    st1, b1 = soap("127.0.0.1", port, AVT, "SetAVTransportURI",
                   [("InstanceID", 0), ("CurrentURI", "http://127.0.0.1:%d/sample_long.mp4" % http_port), ("CurrentURIMetaData", "")])
    check("%s 到期后 SetAVTransportURI 被拒绝（SOAP 705 Transport is locked）" % tag,
          st1 == 500 and "705" in b1 and "Transport is locked" in b1, "status=%s body=%s" % (st1, b1[:120]))
    st2, b2 = soap("127.0.0.1", port, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
    check("%s 到期后 Play 被拒绝（SOAP 705），投屏无法开始" % tag, st2 == 500 and "705" in b2, "status=%s" % st2)
    st3, _ = soap("127.0.0.1", port, AVT, "GetTransportInfo", [("InstanceID", 0)])
    check("%s 到期后 GetTransportInfo 同样返回 705（播放通道锁定）" % tag, st3 == 500, "status=%s" % st3)
    time.sleep(2.2)
    new_hits = _media_hits[hits0:]
    check("%s 到期后 2 秒内媒体服务器 0 次拉流请求（未实际播放）" % tag, len(new_hits) == 0, new_hits[:3])
    vis = user32.IsWindowVisible(hwnd) != 0
    style = user32.GetWindowLongW(hwnd, -16) & 0x80000000
    check("%s 到期后主界面为普通授权页（可见、非全屏置顶播放窗口）" % tag, bool(vis) and style == 0,
          "visible=%s style=%s" % (vis, hex(style & 0xFFFFFFFF)))


def test_expiry_blocks_cast():
    today = datetime.date.today()
    now = int(time.time())
    ip = local_ip()
    http_port = 18123
    srv = start_media_server(http_port)
    try:
        # ---------- D1. 免费试用到期：无法投屏 ----------
        d = fresh("license_cast_trial")
        port = 39891
        with open(os.path.join(d, "config.json"), "w", encoding="utf-8") as f:
            json.dump({"device_name": "测试投屏机", "http_port": port}, f, ensure_ascii=False)
        rc, info, _ = cli_info(d)
        mc = (info or {}).get("machine_code", "")
        check("D1 获取本机机器码", bool(mc), mc)
        write_record(d, now - 8 * 86400, now - 8 * 86400 + 60, "")
        proc = subprocess.Popen(
            [EXE, "--config-dir", d, "--port", str(port), "--no-autostart"],
            cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None), 8)
            wait_for(lambda: "当前授权不可用" in read_log(d), 5)
            check("D1 试用到期启动：日志记录授权不可用并锁定投屏服务",
                  "当前授权不可用" in read_log(d) and "免费试用已到期" in read_log(d))
            _blocked_cast_checks("D1", port, ip, http_port, main_hwnd)
            # 对照：媒体 URL 本身可正常下载，证明 0 次拉流是投屏门禁拒绝而非媒体服务不可用
            req = urllib.request.Request("http://127.0.0.1:%d/sample_long.mp4" % http_port, headers={"Range": "bytes=0-1023"})
            with urllib.request.urlopen(req, timeout=3) as resp:
                ok_media = resp.status == 206 and len(resp.read(1024)) == 1024
            check("D1 对照：媒体服务本身可正常提供视频（拉流为 0 确因投屏被拒绝）", ok_media)
        finally:
            _stop_proc(proc)
        shutil.rmtree(d, ignore_errors=True)

        # ---------- D2. 已授权但授权到期（ExpiredLicense）：无法投屏，可复制本页信息重新申请 ----------
        d = fresh("license_cast_expired")
        port = 39892
        with open(os.path.join(d, "config.json"), "w", encoding="utf-8") as f:
            json.dump({"device_name": "测试投屏机", "http_port": port}, f, ensure_ascii=False)
        rc, info, _ = cli_info(d)
        mc = (info or {}).get("machine_code", "")
        exp = today + datetime.timedelta(days=1)
        exp_dashed = dashed(ymd(exp))
        code = make_code(mc, ymd(exp))
        # 用“历史最大运行时间”推进到到期日之后（等价于时间走到了授权到期日次日）
        write_record(d, now - 10 * 86400, now + 3 * 86400, code)
        rc, info, _ = cli_info(d)
        info = info or {}
        check("D2 CLI 判定为授权已到期（expired_license / active=false）",
              info.get("state") == "expired_license" and info.get("active") is False,
              json.dumps({k: info.get(k) for k in ("state", "active", "licensed_expire")}, ensure_ascii=False))
        check("D2 到期日为签发有效期 %s" % exp_dashed, info.get("licensed_expire") == exp_dashed, info.get("licensed_expire"))
        proc = subprocess.Popen(
            [EXE, "--config-dir", d, "--port", str(port), "--no-autostart"],
            cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None), 8)
            wait_for(lambda: "当前授权不可用" in read_log(d), 5)
            check("D2 授权到期启动：日志记录授权已到期并锁定",
                  "当前授权不可用" in read_log(d) and "授权已到期" in read_log(d),
                  [ln for ln in read_log(d).splitlines() if "授权" in ln][:2])
            _blocked_cast_checks("D2", port, ip, http_port, main_hwnd)
            # 到期后仍可打开「本机信息与授权」，复制本页信息发邮件申请新授权码
            user32.PostMessageW(main_hwnd, WM_COMMAND, 114, 0)
            dlg = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None), 5)
            check("D2 授权到期时仍可打开「本机信息与授权」申请重新授权", bool(dlg))
            if dlg:
                txt = " | ".join(t for t in (static_text(dlg, cid) for cid in range(2202, 2207)) if t)
                check("D2 对话框显示「授权已到期」与到期日", "授权已到期" in txt and exp_dashed in txt, txt[:160])
                set_clipboard("___sentinel___")
                user32.PostMessageW(dlg, WM_COMMAND, ID_LICENSE_COPY, 0)
                clip = wait_for(lambda: (lambda t: t if mc in t else "")(get_clipboard()), 3) or ""
                check("D2 到期时一键复制本页信息含机器码、到期状态与收件邮箱",
                      mc in clip and "授权已到期" in clip and exp_dashed in clip and ("收件邮箱：%s" % SUPPORT_EMAIL) in clip,
                      clip.replace("\n", " / ")[:200])
                user32.PostMessageW(dlg, WM_COMMAND, 2, 0)
                wait_for(lambda: not user32.IsWindow(dlg), 3)
        finally:
            _stop_proc(proc)
        shutil.rmtree(d, ignore_errors=True)

        # ---------- D3. 播放中授权到期：立即中断当前播放并锁定 ----------
        d = fresh("license_cast_midplay")
        port = 39893
        with open(os.path.join(d, "config.json"), "w", encoding="utf-8") as f:
            json.dump({"device_name": "测试投屏机", "http_port": port}, f, ensure_ascii=False)
        trial_left = 20  # 秒：试用期在启动后约 20 秒到期
        t0 = int(time.time())
        write_record(d, t0 - TRIAL_DAYS * 86400 + trial_left, t0, "")
        proc = subprocess.Popen(
            [EXE, "--config-dir", d, "--port", str(port), "--no-autostart"],
            cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None), 8)
            ok_ssdp = wait_for(lambda: len(msearch(port, ip, 1.2)) > 0, 8)
            check("D3 到期前试用有效：SSDP 可被发现", bool(ok_ssdp))
            st1, b1 = soap("127.0.0.1", port, AVT, "SetAVTransportURI",
                           [("InstanceID", 0), ("CurrentURI", "http://127.0.0.1:%d/sample_long.mp4" % http_port), ("CurrentURIMetaData", "")])
            st2, b2 = soap("127.0.0.1", port, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
            check("D3 到期前可正常投屏（SetAVTransportURI / Play 返回 200）", st1 == 200 and st2 == 200,
                  "set=%s play=%s" % (st1, st2))
            playing = wait_for(lambda: transport("127.0.0.1", port).get("state") in ("PLAYING", "PAUSED_PLAYBACK"), 12)
            hits_playing = len(_media_hits)
            check("D3 到期前进入播放状态且媒体服务器已收到拉流请求",
                  bool(playing) and hits_playing > 0, "state=%s hits=%d" % (playing, hits_playing))
            # 等待试用到期 → 看门狗刷新授权并中断播放、切回授权页
            locked = wait_for(lambda: "授权已到期或失效，停止当前播放并锁定投屏功能" in read_log(d), 30, interval=0.25)
            check("D3 播放中试用到期：看门狗立即中断当前播放并锁定", bool(locked),
                  [ln for ln in read_log(d).splitlines() if "授权" in ln][-3:])
            check("D3 日志记录授权可用状态由 true 变为 false", "授权可用状态变更：false" in read_log(d),
                  [ln for ln in read_log(d).splitlines() if "授权" in ln][-4:])
            st_after, b_after = soap("127.0.0.1", port, AVT, "GetTransportInfo", [("InstanceID", 0)])
            check("D3 到期后 GetTransportInfo 返回 500（705 Transport is locked）",
                  st_after == 500 and "705" in b_after and "Transport is locked" in b_after,
                  "status=%s body=%s" % (st_after, b_after[:140]))
            hits_at_lock = len(_media_hits)
            time.sleep(2.5)
            check("D3 到期后 2.5 秒内媒体服务器无新增拉流（播放已真正停止）",
                  len(_media_hits) == hits_at_lock, "lock=%d now=%d" % (hits_at_lock, len(_media_hits)))
            st3, b3 = soap("127.0.0.1", port, AVT, "Play", [("InstanceID", 0), ("Speed", 1)])
            check("D3 到期后再次 Play 被拒绝（SOAP 705）", st3 == 500 and "705" in b3, "status=%s" % st3)
            st_uri, b_uri = soap("127.0.0.1", port, AVT, "SetAVTransportURI",
                                 [("InstanceID", 0), ("CurrentURI", "http://127.0.0.1:%d/sample_long.mp4" % http_port), ("CurrentURIMetaData", "")])
            check("D3 到期后再次 SetAVTransportURI 被拒绝（SOAP 705）", st_uri == 500 and "705" in b_uri, "status=%s" % st_uri)
            r_after = msearch(port, ip, 1.6)
            check("D3 到期后 SSDP 静默（搜不到设备）", len(r_after) == 0, "%d 条回复" % len(r_after))
            ui_ok = wait_for(lambda: (user32.IsWindowVisible(main_hwnd) != 0
                                      and (user32.GetWindowLongW(main_hwnd, -16) & 0x80000000) == 0), 6)
            check("D3 到期后退出全屏并显示普通授权页", bool(ui_ok),
                  "visible=%s style=%s" % (user32.IsWindowVisible(main_hwnd) != 0, hex(user32.GetWindowLongW(main_hwnd, -16) & 0xFFFFFFFF)))
            check("D3 界面切换日志记录授权不可用", "授权状态变为不可用" in read_log(d),
                  [ln for ln in read_log(d).splitlines() if "授权" in ln][-2:])
        finally:
            _stop_proc(proc)
        shutil.rmtree(d, ignore_errors=True)
    finally:
        try:
            srv.shutdown()
            srv.server_close()
        except Exception:
            pass


def main():
    if not os.path.isfile(EXE):
        print("missing exe:", EXE)
        return 2
    if not os.path.isdir(CALC_DIR):
        print("missing calculator dir:", CALC_DIR)
        return 2
    os.makedirs(TD, exist_ok=True)
    print("== A. 命令行与加密存储 ==", flush=True)
    test_cli_and_storage()
    print("== B. 锁定态界面 / 门禁 / 一键复制 / 对话框激活 ==", flush=True)
    test_locked_ui()
    print("== C. 普通界面点击顶栏授权徽标（本机信息与输入授权码） ==", flush=True)
    test_badge_click()
    print("== D. 授权到期后无法投屏（端到端：发现/控制/拉流/播放中到期中断） ==", flush=True)
    test_expiry_blocks_cast()
    passed = sum(results)
    print("\nRESULT: %d/%d passed" % (passed, len(results)))
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
