"""可限速、可制造断线的 HTTP 媒体服务器（支持 Range），用于验证断线重连。
用法: python flaky_server.py <root> <port> <cut_after_bytes> <down_secs> <bytes_per_sec>
"""
import http.server, os, socketserver, sys, threading, time, urllib.parse, re

ROOT = sys.argv[1]; PORT = int(sys.argv[2]); CUT_AFTER = int(sys.argv[3]); DOWN_SECS = float(sys.argv[4]); RATE = int(sys.argv[5])
lock = threading.Lock()
state = {"sent": 0, "down_until": 0.0, "cut_done": False}

class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, fmt, *args):
        print(time.strftime("%H:%M:%S"), fmt % args, flush=True)
    def do_GET(self):
        path = os.path.join(ROOT, os.path.basename(urllib.parse.urlparse(self.path).path))
        if not os.path.isfile(path):
            self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers(); return
        with lock:
            if time.time() < state["down_until"]:
                print(time.strftime("%H:%M:%S"), "REJECT (down)", self.path, flush=True)
                self.send_response(503); self.send_header("Content-Length", "0"); self.send_header("Connection", "close"); self.end_headers(); return
        size = os.path.getsize(path)
        start, end = 0, size - 1
        rng = self.headers.get("Range")
        if rng:
            m = re.match(r"bytes=(\d*)-(\d*)", rng)
            if m:
                if m.group(1): start = int(m.group(1))
                if m.group(2): end = min(int(m.group(2)), size - 1)
        if start >= size:
            self.send_response(416); self.send_header("Content-Range", f"bytes */{size}"); self.send_header("Content-Length", "0"); self.end_headers(); return
        length = end - start + 1
        self.send_response(206 if rng else 200)
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(length))
        if rng: self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Connection", "close")
        self.end_headers()
        f = open(path, "rb"); f.seek(start)
        left = length; chunk = 4096
        try:
            while left > 0:
                with lock:
                    should_cut = (not state["cut_done"]) and CUT_AFTER > 0 and state["sent"] >= CUT_AFTER
                    if should_cut:
                        state["cut_done"] = True; state["down_until"] = time.time() + DOWN_SECS
                        print(time.strftime("%H:%M:%S"), "CUT connection; down for", DOWN_SECS, "s", flush=True)
                        self.connection.close(); return
                data = f.read(min(chunk, left))
                if not data: break
                self.wfile.write(data); self.wfile.flush()
                left -= len(data)
                with lock: state["sent"] += len(data)
                # 限速
                target = time.time() + len(data) / RATE
                dt = target - time.time()
                if dt > 0: time.sleep(dt)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            print(time.strftime("%H:%M:%S"), "client closed", flush=True)
        finally:
            try: f.close()
            except Exception: pass

class S(socketserver.ThreadingTCPServer):
    allow_reuse_address = True; daemon_threads = True
S(("192.168.9.102", PORT), H).serve_forever()
