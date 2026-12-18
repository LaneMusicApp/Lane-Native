"""Linux offline acceptance runs. Use an isolated Weston socket, never a user profile."""
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

import psutil

root = Path(__file__).resolve().parents[1]
out = Path(tempfile.mkdtemp(prefix="oryva-phase2-"))
print(out, flush=True)
alsa = out / "asound.conf"
alsa.write_text("pcm.!default { type null }\n")
assets = root / "oryva-ui/assets"
env = dict(PATH=os.environ["PATH"], HOME=str(out), XDG_RUNTIME_DIR=str(out),
           WAYLAND_DISPLAY="test", LIBGL_ALWAYS_SOFTWARE="1", ORYVA_UI_OFFLINE="1",
           ALSA_CONFIG_PATH=str(alsa), ORYVA_UI_ASSETS=str(assets),
           ORYVA_UI_HOME_SNAPSHOT=str(assets / "home-fixture"))


def run(scenario, name, size="1200x780", duration=None, screenshot=False):
    profile = out / name
    profile.mkdir()
    options = dict(env, ORYVA_SLINT_DATA_DIR=str(profile), ORYVA_UI_SCENARIO=scenario,
                   ORYVA_UI_WINDOW_SIZE=size, ORYVA_PLAYBACK_DEBUG="1")
    if duration:
        options.update(ORYVA_UI_DURATION_MS=str(duration), ORYVA_UI_PROFILE="1")
    if screenshot:
        options.update(ORYVA_UI_SCREENSHOT=str(profile / "frame.png"))
    if scenario == "scroll":
        fixture = profile / "assets"
        shutil.copytree(assets, fixture)
        tracks = [dict(id=f"fixture-{i+1:04}", title=f"Fixture Track {i+1:04}",
                       artists=f"Fixture Artist {i%60+1}", durationMs=120000,
                       playCount=i%173, coverUrl=f"https://example.invalid/fixture-cover-{i%25}.png")
                  for i in range(2100)]
        (fixture / "data/liked-tracks.json").write_text(json.dumps({"tracks": tracks}))
        options.update(ORYVA_UI_ASSETS=str(fixture), ORYVA_UI_SCROLL_SECONDS="55")
    log = profile / "run.log"
    samples = []
    with log.open("w") as stream, subprocess.Popen(
        [root / "target/release/oryva-native"], env=options, stdout=stream, stderr=subprocess.STDOUT
    ) as proc:
        child = psutil.Process(proc.pid)
        start = time.monotonic()
        while proc.poll() is None:
            if time.monotonic() - start > 90:
                proc.kill()
                raise TimeoutError(name)
            try:
                mem = child.memory_full_info()
                samples.append((time.monotonic() - start, mem.rss, mem.pss))
            except psutil.NoSuchProcess:
                break
            time.sleep(.2)
    (profile / "memory.json").write_text(json.dumps(samples))
    text = log.read_text()
    if proc.returncode or (screenshot and not (profile / "frame.png").exists()):
        raise RuntimeError(f"{name}: {text[-1200:]}")
    if scenario.endswith("-smoke") and "SMOKE_OK" not in text:
        raise RuntimeError(f"{name} missing completion marker: {text[-1200:]}")
    print(name, *(line for line in text.splitlines() if "SMOKE_OK" in line or "FRAME_STATS" in line), flush=True)
    if scenario == "scroll":
        print("peak RSS MiB", max(row[1] for row in samples)/2**20,
              "PSS MiB at 10s/end", [round(row[2]/2**20, 2) for row in
                                     (next(row for row in samples if row[0] >= 10), samples[-1])])
    return text


def latency(text, stage):
    tail = text.split("stage=fixture_" + stage, 1)[1]
    start = int(re.search(r"monotonic_us=(\d+)", tail)[1])
    end = int(re.search(r"stage=first_pcm .*monotonic_us=(\d+)", tail)[1])
    return (end - start) / 1000


with (out / "weston.log").open("w") as stream, subprocess.Popen(
    ["weston", "-B", "headless", "--renderer=pixman", "--width=1600", "--height=960",
     "--socket=test", "--idle-time=0"], env=env, stdout=stream, stderr=subprocess.STDOUT
) as server:
    try:
        for _ in range(100):
            if (out / "test").is_socket():
                break
            time.sleep(.05)
        if "audio" in sys.argv:
            logs = [run("audio-transport-smoke", f"audio-{i}") for i in range(5)]
            for stage in ["play", "next"]:
                values = [latency(text, stage) for text in logs]
                print(stage, values, "median/max ms", statistics.median(values), max(values))
        if "ui" in sys.argv:
            for size in ["1200x780", "1100x705"]:
                for scenario in ["settings-peers-screenshot", "idle", "local-imported-screenshot"]:
                    run(scenario, scenario + size, size, 3500, True)
            for scenario in ["visible-smoke", "likes-smoke", "home-smoke", "global-search-smoke",
                             "playlist-search-smoke", "local-smoke", "settings-smoke"]:
                run(scenario, scenario)
        if "scroll" in sys.argv:
            run("scroll", "scroll", duration=60000)
    finally:
        server.terminate()
