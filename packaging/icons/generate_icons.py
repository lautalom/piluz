#!/usr/bin/env python3
"""Render the Piluz P monogram to PNG files and a Windows .ico using only the standard library.

The geometry matches io.piluz.client.svg on a 512x512 grid. Coverage is exact horizontally
and sampled on 16 sub-scanlines vertically, so the pixels are the same on every run.
"""

import argparse
import math
import struct
import zlib
from pathlib import Path

GRID = 512.0
BLUE = (0x6C, 0x8C, 0xFF)
DARK = (0x0B, 0x0C, 0x0F)
SUBSAMPLES = 16
DEFAULT_SIZES = (128, 256, 512)
# Bitmaps up to 128 px, which LoadImageW reads without a PNG decoder, then one PNG at 256 px.
ICO_BITMAP_SIZES = (16, 32, 48, 64, 128)
ICO_PNG_SIZE = 256

# Rounded square: x0 and x1 (also y0 and y1) and corner radius.
SQUARE_LO, SQUARE_HI, SQUARE_R = 32.0, 480.0, 100.0


def square_span(y):
    if not SQUARE_LO <= y <= SQUARE_HI:
        return None
    dy = max(SQUARE_LO + SQUARE_R - y, y - (SQUARE_HI - SQUARE_R), 0.0)
    inset = SQUARE_R - math.sqrt(SQUARE_R * SQUARE_R - dy * dy)
    return SQUARE_LO + inset, SQUARE_HI - inset


def bowl_edge(y, radius):
    """Right edge of a semicircle centred at (268, 210)."""
    dy = y - 210.0
    return 268.0 + math.sqrt(max(radius * radius - dy * dy, 0.0))


def outer_span(y):
    if 120.0 <= y <= 300.0:
        return (160.0, bowl_edge(y, 90.0))
    if 300.0 < y <= 392.0:
        return (160.0, 228.0)
    return None


def counter_span(y):
    if 182.0 <= y <= 238.0:
        return (228.0, bowl_edge(y, 28.0))
    return None


def add_span(row, span, scale, weight):
    """Add `weight` times the horizontal pixel coverage of `span` to `row`."""
    if span is None:
        return
    x0, x1 = span[0] * scale, span[1] * scale
    for px in range(int(x0), min(int(math.ceil(x1)), len(row))):
        overlap = min(x1, px + 1.0) - max(x0, float(px))
        if overlap > 0.0:
            row[px] += overlap * weight


def render(size):
    """PNG scanlines from the top row down: a filter byte, then straight-alpha RGBA pixels."""
    scale = size / GRID
    weight = 1.0 / SUBSAMPLES
    raw = bytearray()
    for py in range(size):
        square = [0.0] * size
        letter = [0.0] * size
        for s in range(SUBSAMPLES):
            y = (py + (s + 0.5) / SUBSAMPLES) / scale
            add_span(square, square_span(y), scale, weight)
            add_span(letter, outer_span(y), scale, weight)
            add_span(letter, counter_span(y), scale, -weight)
        raw.append(0)  # PNG filter type: none
        for px in range(size):
            alpha = min(max(square[px], 0.0), 1.0)
            if alpha == 0.0:
                raw.extend((0, 0, 0, 0))
                continue
            mix = min(max(letter[px] / alpha, 0.0), 1.0)
            raw.extend(int(b + (d - b) * mix + 0.5) for b, d in zip(BLUE, DARK))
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
        path = args.out_dir / f"io.piluz.client-{size}.png"
        path.write_bytes(png(size))
        print(path)
    path = args.out_dir / "io.piluz.client.ico"
    path.write_bytes(ico())
    print(path)


if __name__ == "__main__":
    main()
