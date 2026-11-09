"""Draws the installers' artwork into src-tauri/installer/ (committed, so CI only uses it).

  python3 tools/make-installer-art.py

- dmg-background.png and dmg-background@2x.png: the Mac disk image window, 660 x 420, telling
  people to drag Cassett onto Applications (dmgbuild places the two icons on the marks).
- nsis-header.bmp (150 x 57) and nsis-sidebar.bmp (164 x 314): the Windows installer's banner
  and welcome/finish panel.
Needs Pillow. Uses the app icon and macOS's own San Francisco font.
"""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "installer"
ICON = ROOT / "src-tauri" / "icons" / "icon.png"
FONT = "/System/Library/Fonts/SFNS.ttf"

BG = (17, 18, 20)
PANEL = (28, 29, 33)
GREEN = (209, 254, 23)
TEXT = (242, 243, 244)
MUTED = (143, 147, 154)

# Where dmgbuild puts the icons (1x points), shared with tools/dmg-settings.py.
APP_AT = (170, 230)
APPS_AT = (490, 230)
SIZE = (660, 420)


def font(px, weight=600):
    """San Francisco at normal width; its axes are width, optical size, grade, weight."""
    f = ImageFont.truetype(FONT, px)
    try:
        f.set_variation_by_axes([100, min(96, max(17, px)), 400, weight])
    except Exception:
        pass
    return f


# Finder writes the icon names in black and that cannot be changed, so the window is light.
LIGHT = (246, 247, 248)
INK = (17, 18, 20)
INK_MUTED = (96, 100, 108)
ARROW = (17, 18, 20)


def dmg_background(scale):
    w, h = SIZE[0] * scale, SIZE[1] * scale
    img = Image.new("RGB", (w, h), LIGHT)
    d = ImageDraw.Draw(img)
    # A soft green glow behind the app, the brand's colour.
    glow = Image.new("L", (w, h), 0)
    gd = ImageDraw.Draw(glow)
    for r in range(160 * scale, 0, -4 * scale):
        gd.ellipse([APP_AT[0] * scale - r, APP_AT[1] * scale - r, APP_AT[0] * scale + r, APP_AT[1] * scale + r],
                   fill=int(70 * (1 - r / (160 * scale))))
    img.paste(Image.new("RGB", (w, h), GREEN), mask=glow)
    d = ImageDraw.Draw(img)

    title = "Install Cassett"
    sub = "Drag Cassett into your Applications folder"
    d.text((w // 2, 62 * scale), title, font=font(28 * scale, 700), fill=INK, anchor="mm")
    d.text((w // 2, 98 * scale), sub, font=font(15 * scale, 500), fill=INK_MUTED, anchor="mm")

    # The arrow from the app to Applications.
    y = APP_AT[1] * scale
    x0, x1 = (APP_AT[0] + 82) * scale, (APPS_AT[0] - 82) * scale
    dash, gap = 10 * scale, 7 * scale
    x = x0
    while x < x1 - 22 * scale:
        d.line([(x, y), (min(x + dash, x1 - 22 * scale), y)], fill=ARROW, width=4 * scale)
        x += dash + gap
    d.polygon([(x1, y), (x1 - 22 * scale, y - 13 * scale), (x1 - 22 * scale, y + 13 * scale)], fill=ARROW)

    d.text((w // 2, 372 * scale), "cassett.app", font=font(13 * scale, 500), fill=(150, 154, 161), anchor="mm")
    return img


def nsis_header():
    img = Image.new("RGB", (150, 57), BG)
    icon = Image.open(ICON).convert("RGBA").resize((40, 40), Image.LANCZOS)
    img.paste(icon, (98, 8), icon)
    return img


def nsis_sidebar():
    w, h = 164, 314
    img = Image.new("RGB", (w, h), BG)
    d = ImageDraw.Draw(img)
    d.rectangle([0, h - 6, w, h], fill=GREEN)
    icon = Image.open(ICON).convert("RGBA").resize((88, 88), Image.LANCZOS)
    img.paste(icon, ((w - 88) // 2, 70), icon)
    d.text((w // 2, 190), "Cassett", font=font(24, 700), fill=TEXT, anchor="mm")
    d.text((w // 2, 216), "Music & DJ", font=font(13, 500), fill=MUTED, anchor="mm")
    return img


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    dmg_background(1).save(OUT / "dmg-background.png")
    dmg_background(2).save(OUT / "dmg-background@2x.png")
    nsis_header().save(OUT / "nsis-header.bmp")
    nsis_sidebar().save(OUT / "nsis-sidebar.bmp")
    print("wrote", ", ".join(sorted(p.name for p in OUT.iterdir())))
