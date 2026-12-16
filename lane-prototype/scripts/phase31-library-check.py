"""Verify settled Library view changes in the offline, two-system-collection fixture."""
from pathlib import Path
import sys

from PIL import Image, ImageChops


def foreground(path, box):
    with Image.open(path) as image:
        rgb = image.crop(box).convert("RGB")
        r, g, b = rgb.split()
        light = ImageChops.lighter(r, ImageChops.lighter(g, b))
        return sum(light.histogram()[32:])


def check(root):
    for size in ("1100x705", "1200x780", "1920x1200"):
        for state in ("playlists", "list"):
            # Exclude sidebar, toolbar, blank space and FAB. A click-only test
            # can still hit a fully transparent tile after the transition.
            box = (99, 120, 450, 245 if state == "list" else 330)
            name = f"{state}-{size}.png"
            reference = foreground(root / "electron" / name, box)
            actual = foreground(root / "after" / name, box)
            print(f"{name}: {actual} / {reference}")
            if reference < 1000 or not 0.65 * reference < actual < 1.35 * reference:
                raise SystemExit(f"Unexpected Library content after transition: {name}")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
