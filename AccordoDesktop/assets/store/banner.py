#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The Snap Store banner: banner.png, 1920×640 (3:1, as the Store wants; under its 2 MB).

    python3 assets/store/banner.py

The app's look: its dark background, the logo's colours as glows, the logo and name, what
Accordo is, and a small chat with a cheque in it — payments right in the conversation.
Drawn at twice the size and scaled down, for smooth edges. Needs Pillow; the fonts are the app's.
"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

HERE = Path(__file__).resolve().parent
ASSETS = HERE.parent
W, H = 1920, 640
S = 2  # supersampling


def font(weight: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(str(ASSETS / "fonts" / f"Inter-{weight}.ttf"), size * S)


def rgb(h: int, a: int = 255) -> tuple:
    return ((h >> 16) & 255, (h >> 8) & 255, h & 255, a)


def box(x0, y0, x1, y1) -> list:
    return [x0 * S, y0 * S, x1 * S, y1 * S]


def glow(img: Image.Image, cx: int, cy: int, r: int, color: int, alpha: int) -> None:
    layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(layer).ellipse(box(cx - r, cy - r, cx + r, cy + r), fill=rgb(color, alpha))
    img.alpha_composite(layer.filter(ImageFilter.GaussianBlur(r * S * 0.55)))


def text(d: ImageDraw.ImageDraw, xy, s: str, f, color) -> None:
    d.text((xy[0] * S, xy[1] * S), s, font=f, fill=color)


def width(d: ImageDraw.ImageDraw, s: str, f) -> float:
    return d.textlength(s, font=f) / S


def main() -> None:
    img = Image.new("RGBA", (W * S, H * S), rgb(0x0B0C10))
    # A soft rise from the bottom, then the logo's colours glowing through.
    grad = Image.linear_gradient("L").resize((W * S, H * S))
    img.alpha_composite(Image.composite(Image.new("RGBA", img.size, rgb(0x14152A)), Image.new("RGBA", img.size, (0, 0, 0, 0)), grad))
    glow(img, 230, 120, 330, 0x6366F1, 120)
    glow(img, 1350, 330, 380, 0x8B5CF6, 85)
    glow(img, 1820, 620, 300, 0x38BDF8, 80)
    # The chat panel's shadow, while the picture still has alpha.
    px0, py0, px1, py1 = 1360, 68, 1800, 572
    shadow = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(box(px0, py0 + 18, px1, py1 + 18), radius=30 * S, fill=(0, 0, 0, 150))
    img.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(28 * S)))
    # From here on: RGB, drawn in "RGBA" mode — see-through colours blend with what's under them
    # (on an RGBA picture Pillow would write their alpha into it instead).
    img = img.convert("RGB")
    d = ImageDraw.Draw(img, "RGBA")

    # ── left: the logo, the name, what it is ──
    logo = Image.open(ASSETS / "linux" / "accordo-icon-512.png").convert("RGBA").resize((168 * S, 168 * S), Image.LANCZOS)
    img.paste(logo, (130 * S, 150 * S), logo)
    text(d, (330, 158), "Accordo", font("ExtraBold", 112), rgb(0xFFFFFF))
    text(d, (334, 296), "Encrypted chats with crypto payments built in", font("Medium", 38), rgb(0xC7D2FE))

    chips = ["End-to-end encrypted", "Cheques & invoices", "Crowdfunding", "Token drops"]
    f = font("SemiBold", 22)
    x, y = 334, 382
    for c in chips:
        w = width(d, c, f) + 36
        d.rounded_rectangle(box(x, y, x + w, y + 48), radius=24 * S, fill=rgb(0xFFFFFF, 18), outline=rgb(0xFFFFFF, 46), width=2 * S)
        text(d, (x + 18, y + 11), c, f, rgb(0xE0E7FF))
        x += w + 12
    text(d, (334, 476), "Native Linux app · open source (GPL)", font("Regular", 26), rgb(0x8B92A5))

    # ── right: a small chat, with a cheque in it ──
    d.rounded_rectangle(box(px0, py0, px1, py1), radius=28 * S, fill=rgb(0x13141C), outline=rgb(0xFFFFFF, 26), width=2 * S)

    # Their message.
    d.ellipse(box(px0 + 26, py0 + 30, px0 + 70, py0 + 74), fill=rgb(0x10B981))
    text(d, (px0 + 39, py0 + 38), "A", font("Bold", 22), rgb(0xFFFFFF))
    text(d, (px0 + 86, py0 + 28), "alina", font("SemiBold", 21), rgb(0xFFFFFF))
    d.rounded_rectangle(box(px0 + 86, py0 + 60, px1 - 40, py0 + 112), radius=16 * S, fill=rgb(0x1E1F2B))
    text(d, (px0 + 104, py0 + 73), "Work's done — can you pay?", font("Regular", 21), rgb(0xE0E2EB))

    # Mine.
    mine = "Sending a cheque now"
    mf = font("Medium", 21)
    mw = width(d, mine, mf)
    d.rounded_rectangle(box(px1 - 40 - mw - 36, py0 + 136, px1 - 26, py0 + 188), radius=16 * S, fill=rgb(0x5865F2))
    text(d, (px1 - 40 - mw - 18, py0 + 149), mine, mf, rgb(0xFFFFFF))

    # The cheque card.
    cx0, cy0, cx1, cy1 = px0 + 86, py0 + 214, px1 - 26, py1 - 26
    d.rounded_rectangle(box(cx0, cy0, cx1, cy1), radius=20 * S, fill=rgb(0x1A1B26), outline=rgb(0xF59E0B, 110), width=2 * S)
    d.rounded_rectangle(box(cx0 + 20, cy0 + 22, cx0 + 132, cy0 + 54), radius=8 * S, fill=rgb(0xF59E0B, 40))
    text(d, (cx0 + 32, cy0 + 26), "CHEQUE", font("Bold", 18), rgb(0xFBBF24))
    text(d, (cx0 + 20, cy0 + 70), "120 USDC", font("ExtraBold", 46), rgb(0xFFFFFF))
    text(d, (cx0 + 22, cy0 + 132), "on Base · locked for @alina", font("Regular", 20), rgb(0x8B92A5))
    d.rounded_rectangle(box(cx0 + 20, cy1 - 70, cx1 - 20, cy1 - 20), radius=14 * S, fill=rgb(0x10B981))
    cf = font("Bold", 22)
    text(d, ((cx0 + cx1) / 2 - width(d, "Claim", cf) / 2, cy1 - 59), "Claim", cf, rgb(0xFFFFFF))

    out = img.resize((W, H), Image.LANCZOS)
    path = HERE / "banner.png"
    out.save(path, optimize=True)
    print(f"{path} — {W}×{H}, {path.stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
