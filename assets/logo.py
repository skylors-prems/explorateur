"""Dessine le logo (dossier et éclair) à chaque taille, puis l'assemble en logo.ico."""
from pathlib import Path
import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter

HERE = Path(__file__).parent
SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]


def mix(a, b, t):
    return a + (b - a) * t


def ramp(n, stops, angle):
    """Dégradé linéaire. stops : [(position, 0xRRGGBB)], angle en degrés."""
    y, x = np.mgrid[0:n, 0:n] / (n - 1)
    a = np.radians(angle)
    t = x * np.cos(a) + y * np.sin(a)
    t = (t - t.min()) / (t.max() - t.min())
    at = [s[0] for s in stops]
    rgb = [np.interp(t, at, [(s[1] >> k) & 255 for s in stops]) for k in (16, 8, 0)]
    return Image.fromarray(np.dstack(rgb).astype("uint8"), "RGB")


def draw(size):
    small = size <= 32
    n = max(size * 8, 512)
    u = n / 256
    out = Image.new("RGBA", (n, n))

    def shape(paint):
        m = Image.new("L", (n, n))
        paint(ImageDraw.Draw(m))
        return m

    def box(d, x0, y0, x1, y1, r, fill=255):
        d.rounded_rectangle([x0 * u, y0 * u, x1 * u, y1 * u], r * u, fill=fill)

    def lay(mask, color, alpha=1.0):
        layer = color if isinstance(color, Image.Image) else Image.new("RGB", (n, n), color)
        layer = layer.convert("RGBA")
        layer.putalpha(mask.point(lambda v: int(v * alpha)))
        out.alpha_composite(layer)

    def blur(mask, r, dy=0):
        return ImageChops.offset(mask.filter(ImageFilter.GaussianBlur(r * u)), 0, int(dy * u))

    # Petites tailles : la forme remplit toute la place, sans détails.
    l, r, top, bottom = (4, 252, 24, 232) if small else (12, 244, 32, 226)
    fold = 92 if small else 98

    def back(d):
        box(d, l + 4, top + 22, r - 4, bottom - 6, 26)
        box(d, l + 4, top, l + 104, top + 70, 24)
        d.polygon([(x * u, y * u) for x, y in [(l + 82, top), (l + 126, top + 22), (l + 126, top + 50), (l + 60, top + 50)]], fill=255)

    lay(shape(back), ramp(n, [(0, 0x7A6CFF), (1, 0x3B2FB8)], 90))
    if not small:
        page = shape(lambda d: box(d, l + 26, top + 36, r - 26, bottom - 40, 12))
        lay(blur(page, 5, 1), "#1b1460", 0.45)
        lay(page, ramp(n, [(0, 0xFFFFFF), (0.35, 0xE3E6FF), (1, 0xC3C9FF)], 90))

    front = shape(lambda d: box(d, l, fold, r, bottom, 30))
    if not small:
        lay(ImageChops.multiply(blur(front, 7, -4), ImageChops.lighter(shape(back), shape(lambda d: box(d, l, fold, r, bottom, 30)))), "#160f55", 0.55)
    lay(front, ramp(n, [(0, 0xA9A4FF), (0.42, 0x7F7BFF), (0.78, 0x5B7CFF), (1, 0x38BDFF)], 52))
    # Reflet en haut du volet, ombre douce en bas.
    inner = shape(lambda d: box(d, l, fold + (5 if small else 3), r, bottom + 30, 30))
    lay(ImageChops.subtract(front, inner), "#ffffff", 0.55)
    glow = shape(lambda d: d.ellipse([(l - 30) * u, (fold - 96) * u, (r - 40) * u, (fold + 62) * u], fill=255))
    lay(ImageChops.multiply(blur(glow, 22), front), "#ffffff", 0.22)

    # L'éclair.
    k = 1.02 if small else 0.86
    cx, cy = 128, (fold + bottom) / 2
    points = [(17, -58), (-42, 11), (-7, 11), (-19, 58), (42, -13), (6, -13)]
    points = [((cx + x * k) * u, (cy + y * k) * u) for x, y in points]

    def bolt(d):
        d.polygon(points, fill=255)
        d.line(points + points[:2], fill=255, width=int(9 * k * u), joint="curve")
        for x, y in points:
            q = 4.5 * k * u
            d.ellipse([x - q, y - q, x + q, y + q], fill=255)

    mark = shape(bolt)
    if not small:
        lay(ImageChops.multiply(blur(mark, 16), front), "#ffffff", 0.55)
    lay(ImageChops.multiply(blur(mark, 5 if small else 4, 5), front), "#1c1a7a", 0.55)
    lay(mark, ramp(n, [(0, 0xFFFFFF), (0.55, 0xFFFFFF), (1, 0xD5E6FF)], 90))
    return out.resize((size, size), Image.LANCZOS)


if __name__ == "__main__":
    images = [draw(s) for s in SIZES]
    images[-1].save(HERE / "logo.ico", sizes=[(s, s) for s in SIZES], append_images=images[:-1])
    images[SIZES.index(128)].save(HERE / "logo.png")
