"""Interleave 32 fixed Vibe frame pairs. Arguments: baseline, candidate, output directory."""
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys

from PIL import Image, ImageChops


def measure(binaries, out):
    out.mkdir(exist_ok=True, parents=True)
    timings = {name: [] for name in binaries}
    for i in range(32):
        pair = {}
        # Alternate which executable runs first. Measure the strand section
        # inside the renderer, excluding process startup, glow and PNG encoding.
        order = list(binaries)
        if i % 2 == 0:
            order.reverse()
        for side in order:
            frame = out / f"{side}-sample.png"
            log = subprocess.check_output(
                [binaries[side], "--vibe-frame", frame, str(i * .21), str(i % 7 / 8), str(i % 5 / 6)],
                env=dict(os.environ, ORYVA_UI_VIBE_SECTIONS="1", ORYVA_UI_VIBE_RENDER="layered"),
                text=True,
            )
            timings[side].append(int(re.search(r"strands us=(\d+)", log)[1]))
            with Image.open(frame) as image:
                # Exclude the changed bottom mask and its bilinear filter border.
                if image.size != (916, 470):
                    raise ValueError(f"Unexpected comparison frame: {image.size}")
                pair[side] = image.crop((0, 0, 916, 330))
        delta = ImageChops.difference(pair["before"], pair["after"])
        if any(hi for _, hi in delta.getextrema()):
            raise ValueError(f"Raster changed above the fade on frame {i}")
    (out / "strand.json").write_text(json.dumps(timings))
    for side, values in timings.items():
        print(side, "p50 us", statistics.median(values), "p95 us", sorted(values)[29])
    print("after faster", sum(b < a for a, b in zip(timings["before"], timings["after"])))


if __name__ == "__main__":
    before, after, output = map(Path, sys.argv[1:])
    measure({"before": before.resolve(), "after": after.resolve()}, output)
