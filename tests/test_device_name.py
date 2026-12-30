"""投屏显示名称自定义设置的黑盒测试（Windows，仅标准库 + ctypes）。

验证：
1. 默认设备名称可由 config.json 覆盖并即时体现在 description.xml；
2. 通过主界面「修改名称」对话框可保存新名称：写入 config.json、description.xml 立即生效、窗口标题同步更新；
3. 非法输入（空名称）被拒绝并留在对话框内；「恢复默认」可还原默认名称。
用法: python tests/test_device_name.py
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.environ.get("YCCAST_EXE") or os.path.join(ROOT, "target", "release", "YCCastReceiver.exe")
CFG_DIR = os.path.join(ROOT, "testdata", "config_name")
PORT = 39881
DEFAULT_NAME = "PC投屏工具"

user32 = ctypes.windll.user32
user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
user32.FindWindowW.restype = wt.HWND
user32.FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]
user32.FindWindowExW.restype = wt.HWND
user32.SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.SendMessageW.restype = ctypes.c_ssize_t
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.PostMessageW.restype = wt.BOOL
user32.GetWindowTextLengthW.argtypes = [wt.HWND]
user32.GetWindowTextLengthW.restype = ctypes.c_int
user32.GetWindowTextW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
user32.GetWindowTextW.restype = ctypes.c_int
user32.IsWindow.argtypes = [wt.HWND]
user32.IsWindow.restype = wt.BOOL

WM_SETTEXT = 0x000C
WM_GETTEXT = 0x000D
WM_COMMAND = 0x0111
WM_CLOSE = 0x0010
IDOK = 1
ID_RENAME_RESET = 2103
MAIN_CLASS = "YCCastReceiverMain"
DLG_CLASS = "YCCastRenameDlg"

results = []


def check(name, cond, detail=""):
    results.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + ((" | %s" % detail) if detail else ""), flush=True)


def get_text(hwnd):
    # 跨进程读取 EDIT 文本必须用 WM_GETTEXT；GetWindowTextW 对其它进程的控件只返回旧的缓存标题。
    buf = ctypes.create_unicode_buffer(512)
    n = user32.SendMessageW(hwnd, WM_GETTEXT, 512, ctypes.addressof(buf))
    return buf.value if n >= 0 else ""


def set_text(hwnd, text):
    buf = ctypes.create_unicode_buffer(text)
    user32.SendMessageW(hwnd, WM_SETTEXT, 0, ctypes.addressof(buf))


def friendly_name():
    xml = urllib.request.urlopen(f"http://127.0.0.1:{PORT}/description.xml", timeout=3).read().decode("utf-8")
    import re
    m = re.search(r"<friendlyName>(.*?)</friendlyName>", xml)
    return m.group(1) if m else ""


def wait_for(fn, timeout=6.0, interval=0.15):
    t0 = time.time()
    while time.time() - t0 < timeout:
        try:
            v = fn()
            if v:
                return v
        except Exception:
            pass
        time.sleep(interval)
    return None


def main():
    shutil.rmtree(CFG_DIR, ignore_errors=True)
    os.makedirs(CFG_DIR, exist_ok=True)
    # 1) 配置文件中预置自定义名称：启动后应直接生效
    with open(os.path.join(CFG_DIR, "config.json"), "w", encoding="utf-8") as f:
        json.dump({"device_name": "  工控机  一号 ", "http_port": PORT}, f, ensure_ascii=False)

    proc = subprocess.Popen(
        [EXE, "--config-dir", CFG_DIR, "--port", str(PORT), "--no-autostart", "--show"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        ok = wait_for(lambda: friendly_name() == "工控机 一号")
        check("config.json 的 device_name 启动即生效（并做空白规范化）", bool(ok), friendly_name())

        main_hwnd = wait_for(lambda: user32.FindWindowW(MAIN_CLASS, None))
        check("主窗口存在", bool(main_hwnd))
        title = get_text(main_hwnd)
        check("窗口标题包含应用新名称与设备名", "PC、工控机、服务器端投屏工具-rust编写" in title and "工控机 一号" in title, title)

        # 2) 打开改名对话框（与托盘菜单「修改投屏显示名称…」相同命令）
        user32.PostMessageW(main_hwnd, WM_COMMAND, 113, 0)
        dlg = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None))
        check("修改名称对话框已打开", bool(dlg))
        edit = user32.FindWindowExW(dlg, None, "EDIT", None)
        check("对话框内存在可编辑输入框且预填当前名称", bool(edit) and get_text(edit) == "工控机 一号", get_text(edit) if edit else "")

        # 3) 空名称应被拒绝，对话框保持打开，名称不变
        set_text(edit, "   ")
        user32.PostMessageW(dlg, WM_COMMAND, IDOK, 0)
        time.sleep(0.4)
        check("空名称被拒绝且对话框仍打开", bool(user32.IsWindow(dlg)) and friendly_name() == "工控机 一号")

        # 4) 输入新名称并保存：立即生效
        set_text(edit, "  会议室 大屏 ")
        user32.PostMessageW(dlg, WM_COMMAND, IDOK, 0)
        gone = wait_for(lambda: not user32.IsWindow(dlg), timeout=3)
        check("保存后对话框关闭", bool(gone))
        ok2 = wait_for(lambda: friendly_name() == "会议室 大屏")
        check("description.xml friendlyName 立即同步为新名称", bool(ok2), friendly_name())
        with open(os.path.join(CFG_DIR, "config.json"), encoding="utf-8") as f:
            saved = json.load(f)
        check("config.json 已持久化 device_name", saved.get("device_name") == "会议室 大屏", saved.get("device_name"))
        title2 = wait_for(lambda: "会议室 大屏" in get_text(main_hwnd) and get_text(main_hwnd))
        check("主窗口标题同步为新名称", bool(title2), title2 or get_text(main_hwnd))

        # 5) 恢复默认
        user32.PostMessageW(main_hwnd, WM_COMMAND, 113, 0)
        dlg = wait_for(lambda: user32.FindWindowW(DLG_CLASS, None))
        user32.PostMessageW(dlg, WM_COMMAND, ID_RENAME_RESET, 0)
        edit = user32.FindWindowExW(dlg, None, "EDIT", None)
        ok_reset = wait_for(lambda: get_text(edit) == DEFAULT_NAME, timeout=2)
        check("恢复默认按钮填入默认名称", bool(ok_reset), get_text(edit))
        user32.PostMessageW(dlg, WM_COMMAND, IDOK, 0)
        wait_for(lambda: not user32.IsWindow(dlg), timeout=3)
        ok3 = wait_for(lambda: friendly_name() == DEFAULT_NAME)
        check("恢复默认后 description.xml 同步为默认名称", bool(ok3), friendly_name())
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=4)
        except Exception:
            proc.kill()
        time.sleep(0.3)
        shutil.rmtree(CFG_DIR, ignore_errors=True)

    passed = sum(results)
    print(f"\nRESULT: {passed}/{len(results)} passed")
    sys.exit(0 if passed == len(results) else 1)


if __name__ == "__main__":
    main()
