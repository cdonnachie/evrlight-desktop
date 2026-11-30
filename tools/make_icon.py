"""Draw the application icon source (1024x1024 PNG) with no dependencies.

    python tools/make_icon.py src-tauri/app-icon.png
    npx tauri icon src-tauri/app-icon.png      # generates src-tauri/icons/*

A rounded dark tile with a lightning bolt and a small "test" corner flag, so
the testnet build is recognisable in the taskbar.
"""
import struct
import sys
import zlib

SIZE = 1024
BG = (22, 27, 34, 255)
BOLT = (247, 201, 72, 255)
FLAG = (214, 96, 64, 255)
CLEAR = (0, 0, 0, 0)

BOLT_POLY = [(590, 130), (300, 560), (480, 560), (420, 894), (724, 440), (540, 440)]
FLAG_POLY = [(1024, 700), (1024, 1024), (700, 1024)]


def inside(poly, x, y):
    hit = False
    n = len(poly)
    for i in range(n):
        x1, y1 = poly[i]
        x2, y2 = poly[(i + 1) % n]
        if (y1 > y) != (y2 > y) and x < (x2 - x1) * (y - y1) / (y2 - y1) + x1:
            hit = not hit
    return hit


def in_rounded_square(x, y, radius=190):
    cx = min(max(x, radius), SIZE - 1 - radius)
    cy = min(max(y, radius), SIZE - 1 - radius)
    return (x - cx) ** 2 + (y - cy) ** 2 <= radius * radius


def main(path):
    rows = bytearray()
    for y in range(SIZE):
        rows.append(0)
        for x in range(SIZE):
            if not in_rounded_square(x, y):
                rows.extend(CLEAR)
            elif inside(BOLT_POLY, x + 0.5, y + 0.5):
                rows.extend(BOLT)
            elif inside(FLAG_POLY, x + 0.5, y + 0.5):
                rows.extend(FLAG)
            else:
                rows.extend(BG)

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(rows), 9))
    png += chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(png)
    print("wrote", path, len(png), "bytes")


if __name__ == "__main__":
    main(sys.argv[1])
