# /// script
# dependencies = ["pillow"]
# ///
"""webp.py <mjpeg> <out.webp> <quality>: 20 fps, 1200 px wide animated WebP."""

import os
import subprocess
import sys

from PIL import Image

src, out, q = sys.argv[1], sys.argv[2], int(sys.argv[3])
w, h = 1200, 676
raw = subprocess.run(
    [
        "ffmpeg",
        "-v",
        "error",
        "-f",
        "mjpeg",
        "-framerate",
        "20",
        "-i",
        src,
        "-vf",
        f"scale={w}:{h}:flags=lanczos",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-",
    ],
    capture_output=True,
    check=True,
).stdout
n = w * h * 3
fr = [Image.frombytes("RGB", (w, h), raw[i : i + n]) for i in range(0, len(raw), n)]
fr[0].save(out, save_all=True, append_images=fr[1:], duration=50, loop=0, quality=q, method=4, kmax=60)
print(out, len(fr), "frames", round(os.path.getsize(out) / 1e6, 2), "MB")
