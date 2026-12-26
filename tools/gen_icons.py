"""生成应用图标（PNG 256 与多尺寸 ICO）。仅构建期使用。"""
from __future__ import annotations
import math
import os
from PIL import Image, ImageDraw, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "assets")
os.makedirs(OUT, exist_ok=True)

S = 1024  # 4x supersample for 256 output
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)

# 圆角深蓝渐变底
grad = Image.new("RGBA", (S, S), (0, 0, 0, 0))
gp = grad.load()
for y in range(S):
    for x in range(S):
        t = (x * 0.35 + y * 0.65) / S
        r = int(15 + 10 * t)
        g = int(23 + 28 * t)
        b = int(42 + 64 * t)
        gp[x, y] = (r, g, b, 255)
mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).rounded_rectangle([24, 24, S - 24, S - 24], radius=228, fill=255)
img.paste(grad, (0, 0), mask)
d = ImageDraw.Draw(img)

# 底部高光
glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
gd = ImageDraw.Draw(glow)
gd.ellipse([-180, 520, 780, 1220], fill=(37, 99, 235, 110))
glow = glow.filter(ImageFilter.GaussianBlur(90))
img = Image.alpha_composite(img, Image.composite(glow, Image.new("RGBA", (S, S), (0, 0, 0, 0)), mask))
d = ImageDraw.Draw(img)

# 屏幕外框
screen = [236, 226, 788, 596]
d.rounded_rectangle(screen, radius=54, fill=(248, 250, 252, 255))
# 屏幕内深色
d.rounded_rectangle([274, 264, 750, 558], radius=32, fill=(15, 23, 42, 255))

# 蓝色播放三角 + 右下 Wi-Fi 弧线（投屏意象）
cx, cy = 500, 408
r = 92
pts = []
for i in range(3):
    ang = -math.pi / 2 + i * 2 * math.pi / 3
    pts.append((cx + r * math.cos(ang) * 1.08 + 16, cy + r * math.sin(ang) * 1.08))
d.polygon(pts, fill=(56, 189, 248, 255))

# 投屏信号弧：屏幕左下角三个递增弧点
for radius, col in [(58, (56, 189, 248, 255)), (104, (96, 165, 250, 255)), (150, (147, 197, 253, 255))]:
    d.arc([274 - radius, 558 - radius, 274 + radius, 558 + radius], start=270, end=360, fill=col, width=26)
d.ellipse([274 - 17, 558 - 17, 274 + 17, 558 + 17], fill=(56, 189, 248, 255))

# 底座 + 小脚
d.rounded_rectangle([428, 604, 596, 636], radius=16, fill=(203, 213, 225, 255))
d.rounded_rectangle([372, 644, 652, 684], radius=20, fill=(226, 232, 240, 255))

# 右上角录制/在线点
d.ellipse([724, 152, 832, 260], fill=(34, 197, 94, 255), outline=(15, 23, 42, 255), width=18)

# 输出裁剪为 256 与 ICO
base = img.resize((256, 256), Image.LANCZOS)
base.save(os.path.join(OUT, "app.png"))
base.save(os.path.join(OUT, "app.ico"), format="ICO", sizes=[(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)])
# 小尺寸托盘预览（仅调试用）
base.resize((32, 32), Image.LANCZOS).save(os.path.join(OUT, "tray-32.png"))
print("icons written", os.listdir(OUT))
