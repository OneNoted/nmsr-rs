import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFont
from render import MODES


def compare(before, after, out):
    out.mkdir(parents=True, exist_ok=True)
    total = 0
    failed = []
    for mode, w in MODES:
        name = f"{mode}-{w}"
        fw, fh = Image.open(before / f"{name}-0.png").size
        scale = max(1, 120 // fw)
        width, height = fw * scale, fh * scale
        cw, ch = width * 2 + 54, height + 46
        sheet = Image.new("RGB", (4 * cw, 5 * ch + 62), "#101922")
        draw = ImageDraw.Draw(sheet)
        draw.text(
            (14, 14),
            f"/{mode}   {fw} x {fh}   |   20 synthetic skins",
            font=ImageFont.load_default(size=20),
        )
        draw.text(
            (14, 41),
            f"Left   0142e32       Right   small renderer       Display scale   {scale}x",
            fill="#b9c9d6",
            font=ImageFont.load_default(size=14),
        )
        for i in range(20):
            filename = f"{name}-{i}.png"
            old, new = (
                Image.open(d / filename).convert("RGBA") for d in (before, after)
            )
            assert old.size == new.size == (fw, fh)
            different = ImageChops.difference(old, new).getbbox(alpha_only=False)
            if different:
                failed.append(filename)
            total += 1
            x, y = (i % 4) * cw + 12, (i // 4) * ch + 70
            draw.text(
                (x, y),
                f"{i + 1:02d}   Old",
                fill="#bdccdb",
                font=ImageFont.load_default(size=14),
            )
            draw.text(
                (x + width + 12, y),
                "New",
                fill="#82e2c3",
                font=ImageFont.load_default(size=14),
            )
            for j, img in enumerate([old, new]):
                px, py = x + j * (width + 12), y + 21
                draw.rectangle(
                    (px, py, px + width - 1, py + height - 1), fill="#263544"
                )
                scaled = img.resize((width, height), Image.Resampling.NEAREST)
                sheet.paste(scaled, (px, py), scaled)
        sheet.save(out / f"{name}.png")
    print(f"{total - len(failed)}/{total} identical RGBA images")
    if failed:
        raise SystemExit(f"Different images: {failed}")


if __name__ == "__main__":
    compare(*(Path(p) for p in sys.argv[1:]))
