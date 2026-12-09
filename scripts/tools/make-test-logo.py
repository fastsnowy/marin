#!/usr/bin/env python3
"""Writes a synthetic broadcaster logo as an AviUtl .lgd (ver 0.1), and optionally the same logo as
a white RGBA PNG that ffmpeg's overlay can burn into a fixture.

  make-test-logo.py OUT.lgd --x X --y Y --width W --height H [--png OUT.png] [--tint]

The logo is a rounded frame with three bars inside, at 55 % opacity with soft edges. --tint gives
every pixel its own colour and depth instead (negative, zero and full depths included), for unit
tests of the maths rather than for pictures.
"""

import argparse
import struct
import zlib


def badge_alpha(w, h, x, y):
    """Opacity 0..255 of the badge at (x, y)."""
    r = min(w, h) // 4
    cx = min(max(x, r), w - 1 - r)
    cy = min(max(y, r), h - 1 - r)
    d = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5
    edge = r - d  # distance inside the rounded rectangle
    border = 8
    inside_frame = 0 <= edge and (edge < border or min(x, y, w - 1 - x, h - 1 - y) < border)
    bar_w = w // 8
    bars = any(abs(x - w * k // 4) < bar_w // 2 for k in (1, 2, 3)) and h // 4 <= y < h - h // 4
    if not (inside_frame or bars):
        return 0
    soft = min(1.0, max(0.0, edge)) if inside_frame else 1.0
    return round(140 * soft)


def pixels(w, h, tint):
    out = []
    for y in range(h):
        for x in range(w):
            if tint:
                i = y * w + x
                dp_y = (i * 37) % 1201 - 100  # -100..1100: below zero and over full depth
                out.append((dp_y, 3000 + (i * 13) % 1097, (i * 29) % 1103 - 50, (i * 7) % 1201 - 600, (i * 31) % 1109 - 50, (i * 11) % 1201 - 600))
            else:
                dp = round(badge_alpha(w, h, x, y) * 1000 / 255)
                out.append((dp, 4096, dp, 0, dp, 0))  # white: Y 235, Cb and Cr 128
    return out


def lgd(args, px):
    header = b"<Logo Data File ver 0.1>" + bytes(8) + struct.pack(">I", 1)
    name = b"marin test logo".ljust(32, b"\0")
    # LOGO_HEADER: x, y, h, w, fi, fo, st, ed (AviUtl stores the height first).
    meta = struct.pack("<hhhhhhhh", args.x, args.y, args.height, args.width, 0, 0, 0, 0)
    data = b"".join(struct.pack("<6h", *p) for p in px)
    return header + name + meta + data


def png(args, px):
    rows = b""
    for y in range(args.height):
        rows += b"\0"
        for x in range(args.width):
            rows += bytes((255, 255, 255, round(px[y * args.width + x][0] * 255 / 1000)))

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    ihdr = struct.pack(">IIBBBBB", args.width, args.height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("out")
    p.add_argument("--x", type=int, required=True)
    p.add_argument("--y", type=int, required=True)
    p.add_argument("--width", type=int, required=True)
    p.add_argument("--height", type=int, required=True)
    p.add_argument("--png")
    p.add_argument("--tint", action="store_true")
    args = p.parse_args()
    px = pixels(args.width, args.height, args.tint)
    with open(args.out, "wb") as f:
        f.write(lgd(args, px))
    if args.png:
        with open(args.png, "wb") as f:
            f.write(png(args, px))


if __name__ == "__main__":
    main()
