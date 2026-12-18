"""Offline Weston comparison. Set ELECTRON_ROOT, AUDIT_OUT and WAYLAND_DISPLAY."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

import psutil

ROOT = Path(__file__).resolve().parents[1]
OUT = Path(os.environ["AUDIT_OUT"]).resolve()
ELECTRON = Path(os.environ["ELECTRON_ROOT"]).resolve()
OUT.mkdir(exist_ok=True, parents=True)


def sample(proc):
    cpu = rss = pss = uss = 0
    clients = {}
    for p in [proc, *proc.children(recursive=True)]:
        try:
            m = p.memory_full_info()
            rss += m.rss
            pss += m.pss
            uss += m.uss
            t = p.cpu_times()
            cpu += t.user + t.system
            for f in Path(f"/proc/{p.pid}/fdinfo").glob("*"):
                try:
                    fields = dict(line.split(":", 1) for line in f.read_text().splitlines() if ":" in line)
                    if "drm-client-id" in fields:
                        clients[fields["drm-client-id"]] = fields
                except OSError:
                    pass
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            pass
    def drm(key):
        values = [int(c[key].split()[0]) for c in clients.values() if key in c]
        return sum(values) if values else None
    render = 0
    for t in proc.threads():
        try:
            if Path(f"/proc/{proc.pid}/task/{t.id}/comm").read_text().startswith("oryva-vibe-rende"):
                render += t.user_time + t.system_time
        except OSError:
            pass
    return [cpu, rss, pss, uss, drm("drm-engine-render"), drm("drm-resident-system0"), render]


def run(client, size, page, count=1850, bench=False, soak=0):
    scenario = {"settings": "settings-screenshot", "profile": "profile-screenshot", "offscreen": "home-offscreen",
                "lyrics": "local-lyrics-screenshot", "fullscreen": "fullscreen",
                "scroll": "scroll"}.get(page, "idle")
    label = f"{client}-{page}-{size}-{count}"
    if soak:
        label += f"-soak-{soak}"
    with tempfile.TemporaryDirectory() as tmp, (OUT / f"{label}.log").open("w") as log:
        env = dict(PATH=os.environ["PATH"], HOME=tmp, LANG="en_US.UTF-8",
                   XDG_RUNTIME_DIR=os.environ["XDG_RUNTIME_DIR"],
                   WAYLAND_DISPLAY=os.environ["WAYLAND_DISPLAY"])
        if client == "electron":
            cmd = [ELECTRON / "node_modules/electron/dist/electron", "--ozone-platform=wayland",
                   ROOT / "scripts/phase4-electron.cjs"]
            env.update(SIZE=size, PAGE="liked" if page == "scroll" else page,
                       COUNT=str(count), ELECTRON_ROOT=str(ELECTRON), AUDIT_OUT=str(OUT),
                       HOLD="1806000" if soak else "10500" if bench else "0")
            if page == "scroll":
                env["SCROLL"] = "1"
        else:
            cmd = [ROOT / "target/release/oryva-native"]
            assets = ROOT / "oryva-ui/assets"
            if count != 1850:
                assets = Path(shutil.copytree(assets, Path(tmp) / "assets"))
                tracks = [dict(id=f"fixture-{i+1:04}", title=f"Fixture Track {i+1:04}",
                               artists=f"Fixture Artist {i%60+1}", durationMs=120000+i%13*10000,
                               playCount=i*17%173, coverUrl=f"https://example.invalid/fixture-cover-{i%25}.png")
                          for i in range(count)]
                (assets / "data/liked-tracks.json").write_text(json.dumps({"tracks": tracks}))
            env.update(ORYVA_UI_OFFLINE="1", ORYVA_UI_PROFILE="1", ORYVA_SLINT_DATA_DIR=tmp, ORYVA_UI_ASSETS=str(assets),
                       ORYVA_UI_HOME_SNAPSHOT=str(assets / "home-fixture"), ORYVA_UI_WINDOW_SIZE=size,
                       ORYVA_UI_SCENARIO=scenario, ORYVA_UI_PARITY="1", ORYVA_PARITY_PAGE=page,
                       ORYVA_UI_SCROLL_SECONDS="10", ORYVA_UI_DURATION_MS="11000" if bench else "2450")
            if not bench:
                env["ORYVA_UI_SCREENSHOT"] = str(OUT / f"{client}-{page}-{size}.png")
            if page == "mini":
                env.update(ORYVA_PARITY_PLAYER="1", ORYVA_PARITY_PAGE="liked")
        print(label, flush=True)
        start = time.monotonic()
        with subprocess.Popen(cmd, env=env, stdout=log, stderr=subprocess.STDOUT) as child:
            try:
                if bench:
                    proc = psutil.Process(child.pid)
                    with (OUT / f"{label}.jsonl").open("w") as trace:
                        while child.poll() is None and time.monotonic() - start < (1830 if soak else 25):
                            print(json.dumps([time.monotonic()-start, *sample(proc)]), file=trace, flush=True)
                            time.sleep(1 if soak else .25)
                if child.wait(timeout=20):
                    raise RuntimeError(label)
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == "__main__":
    if sys.argv[1] == "soak":
        for i in range(1, 4):
            run("electron", "1200x780", "home", bench=True, soak=i)
    elif sys.argv[1] == "bench":
        for page, count in [("home", 1850), ("liked", 1850), ("scroll", 1850), ("scroll", 10000)]:
            for client in ["electron", "native"]:
                run(client, "1200x780", page, count, True)
        run("native", "1200x780", "offscreen", 1850, True)
    else:
        for size in ["1100x705", "1200x780", "1920x1080", "1920x1200"]:
            for page in sys.argv[2:] or ["home", "liked", "library", "settings"]:
                run(sys.argv[1], size, page)
