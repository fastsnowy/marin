#!/usr/bin/env python3
"""Generates marin's macOS (.icns) and Windows (.ico) app icons ("Piercing" mark).

A hoop earring with a pearl stud on a choker-black ground. The hoop runs the
blonde -> cherry-rose -> ocean-blue gradient (#FFE9A8 -> #FF6296 -> #3DB2FF),
drawn inside an Apple-proportioned continuous-corner squircle.
"""

from __future__ import annotations

import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

Rgb = tuple[float, float, float]
Stops = tuple[tuple[float, Rgb], ...]

# Scene coordinates are 0..100 across the squircle body.
GROUND: Stops = (
    (0.00, (42.0, 30.0, 46.0)),     # #2A1E2E
    (1.00, (14.0, 11.0, 18.0)),     # #0E0B12
)
HOOP_CX, HOOP_CY, HOOP_R, HOOP_W = 50.0, 53.0, 25.0, 8.5
HOOP: Stops = (
    (0.00, (255.0, 233.0, 168.0)),  # #FFE9A8 blonde
    (0.50, (255.0, 98.0, 150.0)),   # #FF6296 cherry-rose
    (1.00, (61.0, 178.0, 255.0)),   # #3DB2FF ocean blue
)
# Stud sits on the hoop at 45 degrees up-right; shaded from a light source up-left.
STUD_CX = HOOP_CX + HOOP_R * math.cos(math.radians(45.0))
STUD_CY = HOOP_CY - HOOP_R * math.sin(math.radians(45.0))
STUD_R = 7.5
STUD_LIGHT = (STUD_CX - STUD_R * 0.24, STUD_CY - STUD_R * 0.30, STUD_R * 1.4)  # x, y, radius
STUD: Stops = (
    (0.00, (255.0, 255.0, 255.0)),
    (0.60, (255.0, 227.0, 238.0)),  # #FFE3EE
    (1.00, (255.0, 156.0, 192.0)),  # #FF9CC0
)


def sample_stops(stops: Stops, t: float) -> Rgb:
    if t <= stops[0][0]:
        return stops[0][1]
    for (t0, c0), (t1, c1) in zip(stops, stops[1:]):
        if t <= t1:
            k = (t - t0) / (t1 - t0)
            return (
                c0[0] + (c1[0] - c0[0]) * k,
                c0[1] + (c1[1] - c0[1]) * k,
                c0[2] + (c1[2] - c0[2]) * k,
            )
    return stops[-1][1]


def blend_over(dst: Rgb, src: Rgb, alpha: float) -> Rgb:
    if alpha <= 0.0:
        return dst
    inv = 1.0 - alpha
    return (
        dst[0] * inv + src[0] * alpha,
        dst[1] * inv + src[1] * alpha,
        dst[2] * inv + src[2] * alpha,
    )


def coverage(sd_units: float, px_per_unit: float) -> float:
    """Analytic anti-aliasing: signed distance in scene units -> pixel coverage."""
    return max(0.0, min(1.0, 0.5 - sd_units * px_per_unit))


def sd_apple_squircle(dx: float, dy: float, half_size: float) -> float:
    """Signed distance to a flat-sided rounded square with continuous superellipse corners.

    Matches macOS Big Sur / Sequoia icon silhouette: straight middle edges + smooth G2-like
    corner curvature (corner radius ~22.5% of width, corner exponent p=2.35).
    """
    r = half_size * 0.455
    qx = abs(dx) - (half_size - r)
    qy = abs(dy) - (half_size - r)
    ox = max(qx, 0.0)
    oy = max(qy, 0.0)
    if ox > 0.0 and oy > 0.0:
        out = (ox ** 2.35 + oy ** 2.35) ** (1.0 / 2.35)
    else:
        out = max(ox, oy)
    inside = min(max(qx, qy), 0.0)
    return out + inside - r


def surface_color(u: float, v: float, rim_dist_px: float, span_px: float) -> Rgb:
    x = u * 100.0
    y = v * 100.0
    ppu = span_px / 100.0

    rgb = sample_stops(GROUND, v)

    # Diagonal gradient across the hoop's bounding box, top-left to bottom-right
    t = ((x - (HOOP_CX - HOOP_R)) + (y - (HOOP_CY - HOOP_R))) / (4.0 * HOOP_R)
    hoop_sd = abs(math.hypot(x - HOOP_CX, y - HOOP_CY) - HOOP_R) - HOOP_W * 0.5
    rgb = blend_over(rgb, sample_stops(HOOP, min(1.0, max(0.0, t))), coverage(hoop_sd, ppu))

    lx, ly, lr = STUD_LIGHT
    stud = sample_stops(STUD, math.hypot(x - lx, y - ly) / lr)
    rgb = blend_over(rgb, stud, coverage(math.hypot(x - STUD_CX, y - STUD_CY) - STUD_R, ppu))

    # Crisp 1px-equivalent inner glass rim highlight
    border_w = max(1.0, span_px * 0.011)
    if rim_dist_px > -border_w:
        rim_t = max(0.0, min(1.0, 1.0 + rim_dist_px / border_w))
        rgb = blend_over(rgb, (255.0, 255.0, 255.0), 0.22 * rim_t * rim_t)

    return rgb


def render_rgba(size: int, body_ratio: float, with_shadow: bool) -> bytes:
    cx = size * 0.5
    cy = size * 0.5
    half = size * body_ratio * 0.5
    inv_span = 1.0 / (2.0 * half)

    sh_offset_y = size * 0.011
    sh_sigma = max(0.8, size * 0.016)
    sqrt2_sigma = sh_sigma * 1.41421356237

    sub_offsets = (-0.375, -0.125, 0.125, 0.375)
    out = bytearray(size * size * 4)
    idx = 0

    # 4x4 Bayer matrix normalized to [-0.45, +0.45] for compressible banding-free quantization
    bayer4 = (
        (0, 8, 2, 10),
        (12, 4, 14, 6),
        (3, 11, 1, 9),
        (15, 7, 13, 5),
    )

    for y in range(size):
        py = y + 0.5
        dy = py - cy
        v = (dy + half) * inv_span
        b_row = bayer4[y & 3]
        for x in range(size):
            px = x + 0.5
            dx = px - cx
            dist = sd_apple_squircle(dx, dy, half)

            if dist <= -1.1:
                fg_a = 1.0
            elif dist >= 1.1:
                fg_a = 0.0
            else:
                inside_cnt = 0.0
                for sy in sub_offsets:
                    sdy = dy + sy
                    for sx in sub_offsets:
                        sd = sd_apple_squircle(dx + sx, sdy, half)
                        if sd < 0.5:
                            inside_cnt += max(0.0, min(1.0, 0.5 - sd))
                fg_a = inside_cnt / 16.0

            sh_a = 0.0
            if with_shadow and fg_a < 1.0:
                sd_sh = sd_apple_squircle(dx, dy - sh_offset_y, half * 0.99)
                sh_a = 0.25 * 0.5 * math.erfc(sd_sh / sqrt2_sigma)

            out_a = fg_a + sh_a * (1.0 - fg_a)
            if out_a <= 1.0 / 512.0:
                idx += 4
                continue

            if fg_a > 0.0:
                u = min(1.0, max(0.0, (dx + half) * inv_span))
                vv = min(1.0, max(0.0, v))
                r, g, b = surface_color(u, vv, dist, 2.0 * half)
                scale = fg_a / out_a
                r *= scale
                g *= scale
                b *= scale
            else:
                r = g = b = 0.0

            dither = (b_row[x & 3] / 16.0 - 0.46875) * 0.9
            out[idx] = max(0, min(255, int(r + dither + 0.5)))
            out[idx + 1] = max(0, min(255, int(g + dither + 0.5)))
            out[idx + 2] = max(0, min(255, int(b + dither + 0.5)))
            out[idx + 3] = max(0, min(255, int(out_a * 255.0 + 0.5)))
            idx += 4

    return bytes(out)


def encode_png(width: int, height: int, rgba: bytes) -> bytes:
    stride = width * 4
    raw = bytearray((stride + 1) * height)
    for y in range(height):
        row_out = y * (stride + 1)
        raw[row_out] = 1  # PNG Sub filter (compresses smooth gradients ~5x smaller)
        row_in = y * stride
        for i in range(stride):
            prev = rgba[row_in + i - 4] if i >= 4 else 0
            raw[row_out + 1 + i] = (rgba[row_in + i] - prev) & 0xFF

    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag)
        crc = zlib.crc32(data, crc) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def encode_ico_bmp_dib(size: int, rgba: bytes) -> bytes:
    xor_bytes = bytearray(size * size * 4)
    and_row_bytes = ((size + 31) // 32) * 4
    and_bytes = bytearray(and_row_bytes * size)

    for y in range(size):
        src_y = size - 1 - y  # bottom-up DIB
        for x in range(size):
            si = (src_y * size + x) * 4
            di = (y * size + x) * 4
            r, g, b, a = rgba[si], rgba[si + 1], rgba[si + 2], rgba[si + 3]
            xor_bytes[di] = b
            xor_bytes[di + 1] = g
            xor_bytes[di + 2] = r
            xor_bytes[di + 3] = a
            if a == 0:
                byte_idx = y * and_row_bytes + (x >> 3)
                and_bytes[byte_idx] |= 0x80 >> (x & 7)

    header = struct.pack(
        "<IIIHHIIIIII",
        40,  # biSize
        size,  # biWidth
        size * 2,  # biHeight (XOR + AND)
        1,  # biPlanes
        32,  # biBitCount
        0,  # biCompression (BI_RGB)
        len(xor_bytes) + len(and_bytes),
        0,
        0,
        0,
        0,
    )
    return header + bytes(xor_bytes) + bytes(and_bytes)


def write_ico(path: Path, frames: list[tuple[int, bytes]]) -> None:
    entries: list[bytes] = []
    payloads: list[bytes] = []
    offset = 6 + 16 * len(frames)

    for size, rgba in frames:
        if size >= 256:
            blob = encode_png(size, size, rgba)
            w_byte = 0
            h_byte = 0
        else:
            blob = encode_ico_bmp_dib(size, rgba)
            w_byte = size
            h_byte = size
        entries.append(
            struct.pack("<BBBBHHII", w_byte, h_byte, 0, 0, 1, 32, len(blob), offset)
        )
        payloads.append(blob)
        offset += len(blob)

    header = struct.pack("<HHH", 0, 1, len(frames))
    path.write_bytes(header + b"".join(entries) + b"".join(payloads))


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    assets_dir = root / "crates" / "marin-shell" / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)

    # 1. Windows .ico (93.75% body ratio for crisp taskbar legibility at 16px-256px)
    ico_sizes = (16, 24, 32, 48, 64, 256)
    ico_frames = [
        (s, render_rgba(s, body_ratio=0.9375, with_shadow=(s >= 48))) for s in ico_sizes
    ]
    ico_path = assets_dir / "marin.ico"
    write_ico(ico_path, ico_frames)
    print(f"wrote {ico_path.relative_to(root)} ({ico_path.stat().st_size} bytes)")

    # 2. macOS .icns (Apple HIG 824/1024 = 80.47% squircle body ratio + drop shadow)
    iconutil = shutil.which("iconutil")
    if iconutil is None:
        print("iconutil not found; skipping marin.icns regeneration", file=sys.stderr)
        return 0

    mac_cache: dict[int, bytes] = {}
    for s in (16, 32, 64, 128, 256, 512, 1024):
        mac_cache[s] = encode_png(s, s, render_rgba(s, body_ratio=824.0 / 1024.0, with_shadow=True))

    iconset_map = {
        "icon_16x16.png": 16,
        "icon_16x16@2x.png": 32,
        "icon_32x32.png": 32,
        "icon_32x32@2x.png": 64,
        "icon_128x128.png": 128,
        "icon_128x128@2x.png": 256,
        "icon_256x256.png": 256,
        "icon_256x256@2x.png": 512,
        "icon_512x512.png": 512,
        "icon_512x512@2x.png": 1024,
    }

    with tempfile.TemporaryDirectory() as tmp:
        iconset_dir = Path(tmp) / "marin.iconset"
        iconset_dir.mkdir()
        for filename, px in iconset_map.items():
            (iconset_dir / filename).write_bytes(mac_cache[px])
        icns_path = assets_dir / "marin.icns"
        subprocess.run([iconutil, "-c", "icns", str(iconset_dir), "-o", str(icns_path)], check=True)
        print(f"wrote {icns_path.relative_to(root)} ({icns_path.stat().st_size} bytes)")

    if len(sys.argv) > 1:
        preview_dir = Path(sys.argv[1])
        preview_dir.mkdir(parents=True, exist_ok=True)
        (preview_dir / "mac_512.png").write_bytes(mac_cache[512])
        (preview_dir / "win_256.png").write_bytes(encode_png(256, 256, ico_frames[-1][1]))
        (preview_dir / "win_24.png").write_bytes(encode_png(24, 24, ico_frames[1][1]))

    return 0


if __name__ == "__main__":
    os.umask(0o022)
    raise SystemExit(main())
