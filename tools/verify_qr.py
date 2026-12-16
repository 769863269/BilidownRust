"""把 qrterm 的终端半块艺术字还原成位图，用 OpenCV 解码，验证「终端二维码真的能扫」。

思路：终端里每个字符格纵向代表 2 个模块，'█'=上下都黑、'▀'=上黑、'▄'=下黑、' '=都白。
按这个规则把文本拆回模块矩阵，放大成图片后用 cv2.QRCodeDetector 解。
"""
import sys
import cv2
import numpy as np

try:
    sys.stdout.reconfigure(encoding="utf-8")
except AttributeError:
    pass

GLYPH = {"█": (1, 1), "▀": (1, 0), "▄": (0, 1), " ": (0, 0)}


def art_to_bitmap(lines):
    rows = []
    for line in lines:
        # Windows 下 println 输出 CRLF，必须先去掉 \r
        line = line.rstrip("\r\n")
        if not line:
            continue
        top, bottom = [], []
        for ch in line:
            if ch not in GLYPH:
                raise SystemExit(f"unexpected char U+{ord(ch):04X}")
            t, b = GLYPH[ch]
            top.append(t)
            bottom.append(b)
        rows.append(top)
        rows.append(bottom)
    return np.array(rows, dtype=np.uint8)


def main(path, expect):
    with open(path, encoding="utf-8") as f:
        raw = f.read().splitlines()
    # 只保留「整行都由字形字符组成」的行：
    # 提示文字（如「正在获取登录二维码 ...」）含空格但不全由块字符构成，必须排除。
    glyph_chars = set(GLYPH.keys())
    lines = [l.replace("\r", "") for l in raw if l and set(l) <= glyph_chars]
    # splitlines 已去 CRLF；这里保留显式清洗以防其它换行风格
    lines = [l.replace("\r", "") for l in lines]
    if not lines:
        raise SystemExit("no QR art found")
    m = art_to_bitmap(lines)
    h, w = m.shape
    print(f"modules: {w}x{h}")
    img = (1 - m) * 255  # 黑模块 -> 0
    scale = 12
    big = cv2.resize(img.astype(np.uint8), (w * scale, h * scale), interpolation=cv2.INTER_NEAREST)
    big = cv2.copyMakeBorder(big, 48, 48, 48, 48, cv2.BORDER_CONSTANT, value=255)
    cv2.imwrite("qr_check.png", big)

    det = cv2.QRCodeDetector()
    data, pts, _ = det.detectAndDecode(big)
    print("decoded:", repr(data))
    if not data:
        raise SystemExit("FAIL: 无法解码")
    if expect and expect not in data:
        raise SystemExit(f"FAIL: 解码结果不含期望片段 {expect!r}")
    print("PASS: 终端二维码可被解码")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else "")
