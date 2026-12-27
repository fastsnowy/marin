# /// script
# dependencies = ["pillow"]
# ///
"""Draws the channel logos (128x72). Usage: logos.py DIR"""

import sys

from PIL import Image, ImageDraw, ImageFont

F = "/System/Library/Fonts/ヒラギノ丸ゴ ProN W4.ttc"
for sid, label, a in [
    (1024, "マリン", "#2f7fd0"),
    (1032, "マリン2", "#1aa0a8"),
    (1040, "うみねこ", "#e4565a"),
    (1048, "みなと", "#f08a3c"),
    (1056, "岬", "#4f8f4a"),
    (1064, "なぎさ", "#8a6fd0"),
    (1072, "しおかぜ", "#2aa7d8"),
    (151, "BSマリン", "#28408f"),
    (211, "しおさい", "#13709c"),
    (333, "CSみなと", "#7a5230"),
]:
    im = Image.new("RGBA", (512, 288))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((0, 0, 511, 287), 48, fill=a)
    size = min(150, int(460 / len(label)))
    d.text(
        (256, 144),
        label,
        font=ImageFont.truetype(F, size),
        fill="white",
        anchor="mm",
        stroke_width=4,
        stroke_fill="white",
    )
    im.resize((128, 72), Image.LANCZOS).save(f"{sys.argv[1]}/{sid}.png")
