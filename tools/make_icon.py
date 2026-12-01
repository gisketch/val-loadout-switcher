"""Generates assets/loadout.ico (no dependencies beyond the standard library).

A rounded coral tile with a white "layers" glyph, rendered with 4x4 supersampling
and packed as PNG-in-ICO at 16..256 px.

    python tools/make_icon.py
"""

import math
import pathlib
import struct
import zlib

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SS = 4  # supersampling per axis

TOP = (0xFF, 0x7A, 0x84)
BOTTOM = (0xC9, 0x2A, 0x4A)


def seg_dist(px, py, ax, ay, bx, by):
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)))
    cx, cy = ax + t * dx, ay + t * dy
    return math.hypot(px - cx, py - cy)


def in_polygon(x, y, pts):
    inside = False
    j = len(pts) - 1
    for i in range(len(pts)):
        xi, yi = pts[i]
        xj, yj = pts[j]
        if (yi > y) != (yj > y) and x < (xj - xi) * (y - yi) / (yj - yi) + xi:
            inside = not inside
        j = i
    return inside


DIAMOND = [(12, 2.2), (21.6, 7), (12, 11.8), (2.4, 7)]
CHEVRONS = [
    [(2.4, 12), (12, 16.8), (21.6, 12)],
    [(2.4, 17), (12, 21.8), (21.6, 17)],
]
STROKE = 1.15  # half-width in glyph units


def glyph(gx, gy):
    if in_polygon(gx, gy, DIAMOND):
        return True
    for line in CHEVRONS:
        for (ax, ay), (bx, by) in zip(line, line[1:]):
            if seg_dist(gx, gy, ax, ay, bx, by) <= STROKE:
                return True
    return False


def rounded_rect(x, y, size, radius):
    r = radius
    cx = min(max(x, r), size - r)
    cy = min(max(y, r), size - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def render(size):
    radius = size * 0.23
    pad = size * 0.2  # glyph inset
    scale = (size - 2 * pad) / 24.0
    rows = []
    for py in range(size):
        row = bytearray([0])  # PNG filter byte
        for px in range(size):
            tile = white = 0
            for sy in range(SS):
                for sx in range(SS):
                    x = px + (sx + 0.5) / SS
                    y = py + (sy + 0.5) / SS
                    if not rounded_rect(x, y, size, radius):
                        continue
                    tile += 1
                    if glyph((x - pad) / scale, (y - pad) / scale):
                        white += 1
            n = SS * SS
            if tile == 0:
                row += b"\0\0\0\0"
                continue
            t = py / max(size - 1, 1)
            base = [TOP[i] + (BOTTOM[i] - TOP[i]) * t for i in range(3)]
            w = white / tile
            rgb = [round(c * (1 - w) + 255 * w) for c in base]
            row += bytes(rgb + [round(255 * tile / n)])
        rows.append(bytes(row))
    raw = b"".join(rows)

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def main():
    images = [render(s) for s in SIZES]
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    for s, png in zip(SIZES, images):
        d = 0 if s >= 256 else s
        entries += struct.pack("<BBBBHHII", d, d, 0, 0, 1, 32, len(png), offset)
        offset += len(png)
    out = pathlib.Path(__file__).resolve().parent.parent / "assets" / "loadout.ico"
    out.parent.mkdir(exist_ok=True)
    out.write_bytes(header + entries + b"".join(images))
    (out.parent / "loadout-256.png").write_bytes(images[-1])
    print("wrote", out)


if __name__ == "__main__":
    main()
