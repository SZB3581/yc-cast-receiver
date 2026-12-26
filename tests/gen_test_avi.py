"""生成带 MJPEG 视频 + 16-bit PCM 音频的 AVI 测试素材（纯 Python/Pillow）。"""
import io, math, struct, sys, wave
from PIL import Image, ImageDraw

def make_frames(w, h, fps, secs):
    frames = []
    n = int(fps * secs)
    for i in range(n):
        img = Image.new("RGB", (w, h), (16, 26, 40))
        d = ImageDraw.Draw(img)
        # 移动色块 + 倒计时 + 进度条，便于肉眼确认画面在动
        t = i / max(1, n - 1)
        x = int((w - 120) * t)
        d.rectangle([x, h // 2 - 50, x + 120, h // 2 + 50], fill=(240, 180, 40))
        d.ellipse([w // 2 - 70, 40, w // 2 + 70, 180], outline=(90, 200, 255), width=10)
        d.text((20, 20), f"YC Cast Test  frame {i+1}/{n}  t={i/fps:.2f}s", fill=(255, 255, 255))
        d.rectangle([20, h - 40, w - 20, h - 20], outline=(200, 200, 200))
        d.rectangle([20, h - 40, 20 + int((w - 40) * t), h - 20], fill=(60, 220, 120))
        buf = io.BytesIO()
        img.save(buf, format="JPEG", quality=82)
        frames.append(buf.getvalue())
    return frames

def make_pcm(rate, secs, ch=2):
    n = int(rate * secs)
    data = bytearray()
    for i in range(n):
        t = i / rate
        # 440Hz + 660Hz 交替，带 1Hz 音量包络
        f = 440.0 if int(t * 2) % 2 == 0 else 660.0
        env = 0.25 + 0.2 * math.sin(2 * math.pi * 1.0 * t)
        v = int(12000 * env * math.sin(2 * math.pi * f * t))
        for c in range(ch):
            vv = v if c == 0 else int(v * 0.6)
            data += struct.pack("<h", vv)
    return bytes(data)

def build_avi(path, w=640, h=360, fps=25, secs=12, rate=44100):
    frames = make_frames(w, h, fps, secs)
    pcm = make_pcm(rate, secs, 2)
    ch = 2; bits = 16; block = ch * bits // 8
    audio_per_frame = (rate * block) // fps
    # movi chunk 列表
    chunks = []
    movi = bytearray()
    nframes = len(frames)
    aframe_bytes = len(pcm) // nframes
    idx = []
    base = 4  # 'movi' 标记之后
    for i, jpg in enumerate(frames):
        cid = b"00dc"
        movi += cid + struct.pack("<I", len(jpg)) + jpg
        if len(jpg) & 1: movi += b"\x00"
        idx.append((cid, 0x10, base, len(jpg)))
        base = len(movi) + 4
        start = i * aframe_bytes
        end = len(pcm) if i == nframes - 1 else (i + 1) * aframe_bytes
        pcm_chunk = pcm[start:end]
        cid = b"01wb"
        movi += cid + struct.pack("<I", len(pcm_chunk)) + pcm_chunk
        if len(pcm_chunk) & 1: movi += b"\x00"
        idx.append((cid, 0x10, base, len(pcm_chunk)))
        base = len(movi) + 4

    def list_block(fourcc, payload):
        return b"LIST" + struct.pack("<I", len(payload) + 4) + fourcc + payload

    def chunk(fourcc, payload):
        out = fourcc + struct.pack("<I", len(payload)) + payload
        if len(payload) & 1:
            out += b"\x00"
        return out

    avih = struct.pack("<IIIIIIIIII4I", 1000000 // fps, w * h * 3 * fps, 0, 0x10, nframes, 0, 2, w * h * 3, w, h, 0, 0, 0, 0)
    # strh 结构后 8 字节 rcFrame: 16-bit each (left, top, right, bottom)
    vstrh = struct.pack("<4s4sIHHIIIIIIII", b"vids", b"MJPG", 0, 0, 0, 0, 1, fps, 0, nframes, len(frames[0]) + 8, 0xFFFFFFFF, 0)
    vstrh += struct.pack("<4h", 0, 0, w, h)
    vstrf = struct.pack("<IiiHH4sIiiII", 40, w, h, 1, 24, b"MJPG", w * h * 3, 0, 0, 0, 0)
    vstrl = list_block(b"strl", chunk(b"strh", vstrh) + chunk(b"strf", vstrf))
    astrh = struct.pack("<4s4sIHHIIIIIIII", b"auds", struct.pack("<I", 1), 0, 0, 0, 0, 1, rate, 0, len(pcm) // block, aframe_bytes + 8, 0xFFFFFFFF, block)
    astrh += struct.pack("<4h", 0, 0, 0, 0)
    astrf = struct.pack("<HHIIHH", 1, ch, rate, rate * block, block, bits) + struct.pack("<H", 0)
    astrl = list_block(b"strl", chunk(b"strh", astrh) + chunk(b"strf", astrf))
    hdrl = list_block(b"hdrl", chunk(b"avih", avih) + vstrl + astrl)
    movi_list = list_block(b"movi", bytes(movi))
    idx_bytes = b"".join(cid + struct.pack("<III", flags, off, size) for cid, flags, off, size in idx)
    idx_chunk = b"idx1" + struct.pack("<I", len(idx_bytes)) + idx_bytes
    body = b"AVI " + hdrl + movi_list + idx_chunk
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", len(body)) + body)
    print(f"wrote {path}: frames={nframes} size={len(body)+8}")

if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else "sample.avi"
    secs = int(sys.argv[2]) if len(sys.argv) > 2 else 12
    build_avi(out, secs=secs)
