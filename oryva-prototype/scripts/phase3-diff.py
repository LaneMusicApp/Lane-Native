"""Compare offline PNG triplets in electron/, before/ and after/ (Pillow)."""
import csv
import html
from pathlib import Path
import sys

from PIL import Image, ImageChops, ImageFilter


TABS = ("", "audio", "shortcuts", "appearance", "overlay", "youtube",
        "yandex", "spotify", "connect", "discord", "profile", "storage", "about")


def flatten(path):
    with Image.open(path) as image:
        # Match the browser canvas fixture. Native saves premultiplied layers
        # as a transparent PNG, not a capture of the opaque window.
        background = Image.new("RGBA", image.size, "#0a0a0a")
        return Image.alpha_composite(background, image.convert("RGBA")).convert("RGB")


def edges(image):
    return image.convert("L").filter(ImageFilter.FIND_EDGES).point(
        lambda value: 255 if value > 48 else 0
    ).crop((1, 1, image.width - 1, image.height - 1))


def compare(ref, image, dest):
    if ref.size != image.size:
        raise ValueError(f"{dest}: {ref.size} vs {image.size}")
    delta = ImageChops.difference(ref, image)
    delta.point(lambda value: min(255, value * 4)).save(dest, compress_level=2)
    red, green, blue = delta.split()
    histogram = ImageChops.lighter(red, ImageChops.lighter(green, blue)).histogram()
    count = sum(histogram)
    above = sum(histogram[17:]) / count
    p95 = 255
    total = 0
    for level, n in enumerate(histogram):
        total += n
        if total >= count * 0.95:
            p95 = level
            break
    # Symmetric contour mismatch with a one-pixel rasterization tolerance.
    a, b = edges(ref), edges(image)
    missing = ImageChops.subtract(a, b.filter(ImageFilter.MaxFilter(3)))
    extra = ImageChops.subtract(b, a.filter(ImageFilter.MaxFilter(3)))
    mismatch = (missing.histogram()[255] + extra.histogram()[255]) / max(
        1, a.histogram()[255] + b.histogram()[255])
    return round(above * 100, 2), p95, round(mismatch * 100, 2)


def report(root):
    (root / "diff").mkdir(exist_ok=True)
    gallery = ['<!doctype html><meta charset="utf-8"><title>Oryva Phase 3</title>',
               '<style>body{background:#151515;color:white;font:16px sans-serif}'
               'img{width:20%;vertical-align:top}</style>',
               '<h1>Electron · Native до · после · Δ до ×4 · Δ после ×4</h1>',
               '<p>Для каждого сравнения: % пикселей с Δmax &gt; 16, P95 Δmax, '
               '% несовпавших контуров ±1 px. Полные окна включают динамические данные.</p>']
    compared = set()
    with (root / "metrics.csv").open("w", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["case", "version", "pct_max_gt16", "p95_max", "pct_edge_mismatch"])
        for path in sorted((root / "electron").glob("*.png")):
            key = path.stem
            if key.startswith("tab"):
                tab, size = key.split("-", 1)
                name = TABS[int(tab[3:])]
                key = "settings" + ("-" + name if name else "") + "-screenshot-" + size
            versions = [root / side / (key + ".png") for side in ("before", "after")]
            if not all(p.is_file() for p in versions):
                print("Missing pair:", key)
                continue
            ref = flatten(path)
            compared.add(key)
            diffs = []
            scores = []
            for version in versions:
                side = version.parent.name
                dest = root / "diff" / f"{side}-{key}.png"
                score = compare(ref, flatten(version), dest)
                writer.writerow([key, side, *score])
                diffs.append(dest)
                scores.append(str(score))
            gallery.append(f"<h3>{html.escape(key)} — {' → '.join(scores)}</h3>")
            for image in [path, *versions, *diffs]:
                url = html.escape(str(image.relative_to(root)))
                gallery.append(f'<a href="{url}"><img loading="lazy" src="{url}"></a>')
    gallery.append("<h2>Native до / после — нет парного кадра Electron</h2>")
    for path in sorted((root / "before").glob("*.png")):
        after = root / "after" / path.name
        if path.stem in compared or not after.is_file():
            continue
        gallery.append(f"<h3>{html.escape(path.stem)}</h3>")
        for image in [path, after]:
            url = html.escape(str(image.relative_to(root)))
            gallery.append(f'<a href="{url}"><img loading="lazy" src="{url}"></a>')
    motion = root / "motion"
    if motion.is_dir():
        gallery.append("<h2>Серии кадров 1200×780</h2>"
                       "<p>Время относительно клика, в Native отдельный запуск на каждый кадр. "
                       "Не использовать как измерение FPS.</p>")
        for key, title in [("open", "Открытие"), ("close", "Закрытие"),
                           ("next", "Следующий трек"), ("tab", "Смена вкладки")]:
            frames = sorted(motion.glob(f"{key}-*-1200x780.png"), key=lambda p: int(p.stem.split("-")[1]))
            if not frames:
                continue
            gallery.append(f"<h3>{title}</h3>")
            if key == "next" and (root / "electron-motion").is_dir():
                gallery.append("<p>Перед сравнением проверьте номер трека: без аудиопотока "
                               "Electron может автоматически пропустить следующий трек.</p>")
            for folder, label in [("electron-motion", "Electron"), ("before-motion", "Native до"), ("motion", "Native после")]:
                row = [root / folder / frame.name for frame in frames]
                if not all(image.is_file() for image in row):
                    continue
                gallery.append(f"<h4>{label}</h4>")
                for image in row:
                    url = html.escape(str(image.relative_to(root)))
                    ms = int(image.stem.split("-")[1])
                    gallery.append(f'<a href="{url}"><img loading="lazy" src="{url}" title="{ms} мс"></a>')
    (root / "index.html").write_text("".join(gallery), encoding="utf-8")


if __name__ == "__main__":
    report(Path(sys.argv[1]))
