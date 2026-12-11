#!/usr/bin/env python3
"""Genera el icono de Super Stream y sus copias para la web y la documentación.

Una «S» hecha de dos corrientes que se cruzan (la señal que sale a todas las
plataformas a la vez), en degradado cian → magenta, sobre un cuadrado oscuro
redondeado con la rejilla de iconos de macOS. El punto rojo del final es el
«en directo».

Requiere Pillow.  Uso:
  ./scripts/make-icon.py            resources/AppIcon.icns, resources/windows/SuperStream.ico,
                                    docs/icon.png, web/img/icon.png, web/img/favicon.png
  ./scripts/make-icon.py out.png    sólo una vista previa a 1024 px
"""
import math
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

SIZE = 1024
SS = 2  # supersampling

CYAN = (34, 211, 238)
MAGENTA = (255, 46, 108)
VIOLET = (124, 92, 255)
LIVE = (255, 46, 108)
BG_TOP = (14, 22, 40)
BG_BOTTOM = (4, 7, 14)


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def gradient(size, top, bottom):
    """Degradado vertical como imagen RGB."""
    column = Image.new("RGB", (1, size))
    column.putdata([lerp(top, bottom, y / (size - 1)) for y in range(size)])
    return column.resize((size, size))


def s_curve(t):
    """Punto de la «S» para t∈[0,1], en coordenadas 0..1 del cuadrado del icono.

    Dos arcos de 250° enlazados por el centro con la misma tangente: el de
    arriba se recorre en un sentido y el de abajo en el otro."""
    r = 0.175
    sweep = math.radians(250)
    if t < 0.5:
        a = math.radians(340) - (t / 0.5) * sweep
        cx, cy = 0.5, 0.5 - r
        return cx + r * math.cos(a), cy + r * math.sin(a)
    a = math.radians(270) + ((t - 0.5) / 0.5) * sweep
    cx, cy = 0.5, 0.5 + r
    return cx + r * math.cos(a), cy + r * math.sin(a)


def color_at(t):
    """Cian al principio, violeta en medio, magenta al final."""
    return lerp(CYAN, VIOLET, t * 2) if t < 0.5 else lerp(VIOLET, MAGENTA, (t - 0.5) * 2)


def stroke_layer(size, width, taper=True, alpha=255):
    """La «S» pintada con su degradado a lo largo del trazo (RGBA)."""
    layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    steps = 600
    for i in range(steps + 1):
        t = i / steps
        x, y = s_curve(t)
        w = width
        if taper:
            edge = min(t, 1 - t) / 0.16
            w = width * (0.45 + 0.55 * min(1.0, edge))
        d.ellipse((x * size - w / 2, y * size - w / 2, x * size + w / 2, y * size + w / 2), fill=color_at(t) + (alpha,))
    return layer


def stroke_mask(size, width, taper=True):
    """Máscara de la «S»: un trazo grueso que se afina hacia los extremos."""
    mask = Image.new("L", (size, size), 0)
    d = ImageDraw.Draw(mask)
    steps = 400
    for i in range(steps + 1):
        t = i / steps
        x, y = s_curve(t)
        w = width
        if taper:
            edge = min(t, 1 - t) / 0.18
            w = width * (0.42 + 0.58 * min(1.0, edge))
        d.ellipse((x * size - w / 2, y * size - w / 2, x * size + w / 2, y * size + w / 2), fill=255)
    return mask


def draw() -> Image.Image:
    s = SIZE * SS
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))

    # Cuerpo: cuadrado redondeado de la rejilla de macOS (824 px con 100 de margen).
    body = Image.new("L", (s, s), 0)
    ImageDraw.Draw(body).rounded_rectangle((100 * SS, 100 * SS, 924 * SS - 1, 924 * SS - 1), radius=185 * SS, fill=255)
    bg = gradient(s, BG_TOP, BG_BOTTOM)
    img.paste(bg, (0, 0), body)

    # Un resplandor de color detrás de la S, muy difuso.
    glow = stroke_layer(s, 170 * SS, taper=False, alpha=150).filter(ImageFilter.GaussianBlur(75 * SS))
    img = Image.alpha_composite(img, glow)

    # La «S» con su degradado a lo largo del trazo.
    img = Image.alpha_composite(img, stroke_layer(s, 118 * SS))

    # Brillo interior: una línea fina y clara que recorre el trazo.
    hl = stroke_mask(s, 20 * SS).filter(ImageFilter.GaussianBlur(5 * SS))
    hl_layer = Image.new("RGBA", (s, s), (255, 255, 255, 0))
    hl_layer.putalpha(hl.point(lambda v: int(v * 0.5)))
    img = Image.alpha_composite(img, hl_layer)

    # Punto «en directo» al final de la S, con halo.
    x, y = s_curve(1.0)
    x, y = x * s, y * s
    dot = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    dd = ImageDraw.Draw(dot)
    r = 72 * SS
    dd.ellipse((x - r, y - r, x + r, y + r), fill=LIVE + (140,))
    dot = dot.filter(ImageFilter.GaussianBlur(28 * SS))
    img = Image.alpha_composite(img, dot)
    d = ImageDraw.Draw(img)
    r = 46 * SS
    d.ellipse((x - r, y - r, x + r, y + r), fill=BG_BOTTOM + (255,))
    r = 34 * SS
    d.ellipse((x - r, y - r, x + r, y + r), fill=LIVE + (255,))

    # Borde sutil del cuerpo.
    outline = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(outline).rounded_rectangle(
        (100 * SS, 100 * SS, 924 * SS - 1, 924 * SS - 1), radius=185 * SS, outline=(255, 255, 255, 28), width=5 * SS
    )
    img = Image.alpha_composite(img, outline)

    # Nada fuera del cuerpo.
    img.putalpha(Image.composite(img.getchannel("A"), Image.new("L", (s, s), 0), body))
    return img.resize((SIZE, SIZE), Image.LANCZOS)


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    master = draw()
    if len(sys.argv) > 1:  # vista previa: ./scripts/make-icon.py preview.png
        master.save(sys.argv[1])
        return
    master.resize((256, 256), Image.LANCZOS).save(root / "docs" / "icon.png")
    master.resize((256, 256), Image.LANCZOS).save(root / "web" / "img" / "icon.png")
    master.resize((64, 64), Image.LANCZOS).save(root / "web" / "img" / "favicon.png")
    out = root / "resources" / "AppIcon.icns"
    master.save(out, format="ICNS", sizes=[(16, 16), (32, 32), (64, 64), (128, 128), (256, 256), (512, 512), (1024, 1024)])
    windows_icon(master, root / "resources" / "windows" / "SuperStream.ico")
    print(f"Listo: {out}")


def windows_icon(master: Image.Image, out: Path) -> None:
    """Icono de Windows (.exe, instalador, accesos directos): sin el margen de la
    rejilla de macOS, que en Windows lo haría ver pequeño junto a los demás."""
    out.parent.mkdir(parents=True, exist_ok=True)
    body = master.crop((84, 84, SIZE - 84, SIZE - 84)).resize((256, 256), Image.LANCZOS)
    sizes = [(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (96, 96), (128, 128), (256, 256)]
    body.save(out, format="ICO", sizes=sizes)


if __name__ == "__main__":
    main()
