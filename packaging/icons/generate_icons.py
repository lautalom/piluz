#!/usr/bin/env python3
"""Render the Piluz 6B-0 Signal Overlap mark to PNG files and a Windows .ico using only stdlib.

The geometry matches app.piluz.client.svg on a 512x512 grid. Coverage is exact horizontally
and sampled on 16 sub-scanlines vertically, so the pixels are the same on every run.
"""

import argparse
import math
import struct
import zlib
from pathlib import Path

GRID = 512.0
SUBSAMPLES = 16
DEFAULT_SIZES = (128, 256, 512)
# Bitmaps up to 128 px, which LoadImageW reads without a PNG decoder, then one PNG at 256 px.
ICO_BITMAP_SIZES = (16, 32, 48, 64, 128)
ICO_PNG_SIZE = 256

# Colors matching app.piluz.client.svg (6B-0 Signal Overlap).
RIM = (0x23, 0x2A, 0x38)
BG = (0x0D, 0x10, 0x17)
PILLAR = (0x5C, 0x7C, 0xFA)
BUBBLE = (0x38, 0xD9, 0xA9)
OVERLAP = (0xA5, 0xF3, 0xFC)


def rounded_rect_span(y, lo, hi, r):
    if not lo <= y <= hi:
        return None
    dy = max(lo + r - y, y - (hi - r), 0.0)
    inset = r - math.sqrt(max(r * r - dy * dy, 0.0))
    return lo + inset, hi - inset


def outer_square_span(y):
    return rounded_rect_span(y, 32.0, 480.0, 100.0)


def inner_square_span(y):
    return rounded_rect_span(y, 38.0, 474.0, 94.0)


def pillar_span(y):
    """Vertical capsule: x in [130, 235], y in [116, 396], r = 52.5."""
    if not 116.0 <= y <= 396.0:
        return None
    dy = max(168.5 - y, y - 343.5, 0.0)
    half = math.sqrt(max(52.5 * 52.5 - dy * dy, 0.0))
    return 182.5 - half, 182.5 + half


def bubble_body_span(y):
    """Horizontal capsule: x in [172, 382], y in [123, 291], r = 84."""
    if not 123.0 <= y <= 291.0:
        return None
    dy = y - 207.0
    half = math.sqrt(max(84.0 * 84.0 - dy * dy, 0.0))
    return 256.0 - half, 298.0 + half


def bubble_tail_span(y):
    """Triangle tail from (235, 288.3327)-(276, 291) down to tip (235, 326)."""
    if not 288.3327 <= y <= 326.0:
        return None
    if y <= 291.0:
        t = (y - 288.3327) / (291.0 - 288.3327)
        right = 235.0 + (276.0 - 235.0) * t
        return 235.0, right
    t = (y - 291.0) / (326.0 - 291.0)
    right = 276.0 + (235.0 - 276.0) * t
    return 235.0, right


def span_intersect(a, b):
    if a is None or b is None:
        return None
    lo = max(a[0], b[0])
    hi = min(a[1], b[1])
    return (lo, hi) if hi > lo else None


def add_span(row, span, scale, weight):
    """Add `weight` times the horizontal pixel coverage of `span` to `row`."""
    if span is None:
        return
    x0, x1 = span[0] * scale, span[1] * scale
    for px in range(int(x0), min(int(math.ceil(x1)), len(row))):
        overlap = min(x1, px + 1.0) - max(x0, float(px))
        if overlap > 0.0:
            row[px] += overlap * weight


def blend(dst, color, cov, alpha):
    if cov <= 0.0 or alpha <= 0.0:
        return dst
    t = min(max(cov / alpha, 0.0), 1.0)
    return tuple(d + (c - d) * t for d, c in zip(dst, color))


def render(size):
    """PNG scanlines from the top row down: a filter byte, then straight-alpha RGBA pixels."""
    scale = size / GRID
    weight = 1.0 / SUBSAMPLES
    raw = bytearray()
    for py in range(size):
        outer = [0.0] * size
        inner = [0.0] * size
        pillar = [0.0] * size
        bubble = [0.0] * size
        overlap = [0.0] * size
        for s in range(SUBSAMPLES):
            y = (py + (s + 0.5) / SUBSAMPLES) / scale
            p_sp = pillar_span(y)
            b_sp = bubble_body_span(y)
            t_sp = bubble_tail_span(y)
            add_span(outer, outer_square_span(y), scale, weight)
            add_span(inner, inner_square_span(y), scale, weight)
            add_span(pillar, p_sp, scale, weight)
            add_span(bubble, b_sp, scale, weight)
            add_span(bubble, t_sp, scale, weight)
            add_span(overlap, span_intersect(p_sp, b_sp), scale, weight)
        raw.append(0)  # PNG filter type: none
        for px in range(size):
            alpha = min(max(outer[px], 0.0), 1.0)
            if alpha == 0.0:
                raw.extend((0, 0, 0, 0))
                continue
            rgb = (float(RIM[0]), float(RIM[1]), float(RIM[2]))
            rgb = blend(rgb, BG, inner[px], alpha)
            rgb = blend(rgb, PILLAR, pillar[px], alpha)
            rgb = blend(rgb, BUBBLE, min(bubble[px], 1.0), alpha)
            rgb = blend(rgb, OVERLAP, overlap[px], alpha)
            raw.extend(int(min(max(c, 0.0), 255.0) + 0.5) for c in rgb)
            raw.append(int(alpha * 255.0 + 0.5))
    return bytes(raw)


def chunk(kind, data):
    return (
        struct.pack(">I", len(data))
        + kind
        + data
        + struct.pack(">I", zlib.crc32(kind + data))
    )


def png(size):
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)  # 8-bit RGBA
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(render(size), 9))
        + chunk(b"IEND", b"")
    )


def dib(size):
    """An icon bitmap: 32-bit BGRA rows from the bottom up, then the 1-bit transparency mask."""
    raw = render(size)
    stride = 1 + size * 4
    pixels = bytearray()
    mask = bytearray()
    for py in reversed(range(size)):
        row = raw[py * stride + 1 : (py + 1) * stride]
        bits = bytearray((size + 31) // 32 * 4)  # rows are padded to 4 bytes
        for px in range(size):
            red, green, blue, alpha = row[px * 4 : px * 4 + 4]
            pixels.extend((blue, green, red, alpha))
            if alpha == 0:
                bits[px // 8] |= 0x80 >> (px % 8)
        mask.extend(bits)
    # The height counts the pixels and the mask. Compression 0 is BI_RGB.
    header = struct.pack(
        "<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(pixels) + len(mask), 0, 0, 0, 0
    )
    return header + bytes(pixels) + bytes(mask)


def ico():
    images = [(size, dib(size)) for size in ICO_BITMAP_SIZES]
    images.append((ICO_PNG_SIZE, png(ICO_PNG_SIZE)))
    entries = bytearray(struct.pack("<HHH", 0, 1, len(images)))  # type 1 is an icon
    offset = len(entries) + 16 * len(images)
    for size, data in images:
        side = size % 256  # 0 means 256
        entries.extend(struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset))
        offset += len(data)
    return bytes(entries) + b"".join(data for _, data in images)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out-dir", type=Path, default=Path(__file__).resolve().parent)
    parser.add_argument("--sizes", default=",".join(map(str, DEFAULT_SIZES)))
    args = parser.parse_args()
    args.out_dir.mkdir(parents=True, exist_ok=True)
    for size in (int(s) for s in args.sizes.split(",")):
        if not 1 <= size <= 2048:
            parser.error(f"size {size} is outside 1..2048")
        path = args.out_dir / f"app.piluz.client-{size}.png"
        path.write_bytes(png(size))
        print(path)
    path = args.out_dir / "app.piluz.client.ico"
    path.write_bytes(ico())
    print(path)


if __name__ == "__main__":
    main()
