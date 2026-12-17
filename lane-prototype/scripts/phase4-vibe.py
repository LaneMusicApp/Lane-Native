"""Linux offline My Vibe A/B. Compare unclocked ALSA null with clocked CPAL.

Requires Weston GL, PipeWire with ALSA plugin, psutil. No microphone or
system output recording: capture only a temporary named virtual sink.
"""
import array
import contextlib
import math
import os
from pathlib import Path
import psutil
import re
import subprocess as sp
import tempfile
import time
import wave


ROOT = Path(__file__).resolve().parents[1]


@contextlib.contextmanager
def worker(command, **kwargs):
    with sp.Popen(command, **kwargs) as proc:
        try:
            yield proc
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except sp.TimeoutExpired:
                proc.kill()


def threads(process):
    values = {}
    for t in process.threads():
        try:
            name = Path(f"/proc/{process.pid}/task/{t.id}/comm").read_text().strip()
        except FileNotFoundError:
            continue
        values[t.id] = (name, t.user_time + t.system_time)
    return values


def measure(folder, mode, env):
    log = folder / f"{mode}.log"
    options = dict(env, LANE_SLINT_DATA_DIR=str(folder / mode),
                   ALSA_CONFIG_PATH=str(folder / f"{mode}.conf"),
                   LANE_UI_SCENARIO="idle" if mode == "idle" else "vibe-playback")
    with log.open("w") as stream, worker(
        [ROOT / "target/release/lane-native"], env=options, stdout=stream, stderr=sp.STDOUT
    ) as app:
        proc = psutil.Process(app.pid)
        time.sleep(3)
        before = threads(proc)
        start = time.monotonic()
        proc.cpu_percent()
        memory = []
        for _ in range(30):
            time.sleep(.2)
            m = proc.memory_full_info()
            memory.append((m.rss, m.pss, m.uss))
        total = proc.cpu_percent()
        elapsed = time.monotonic() - start
        cpu = {}
        for tid, (name, t) in threads(proc).items():
            if tid in before:
                cpu[name] = cpu.get(name, 0) + 100 * (t - before[tid][1]) / elapsed
        if app.wait(timeout=15):
            raise RuntimeError(log.read_text()[-1500:])
    text = log.read_text()
    if mode != "idle" and ("stage=first_pcm" not in text or "cpal_alsa_out" not in cpu):
        raise RuntimeError(f"Missing native PCM callback: {log}")
    print(mode, "CPU", total, "CPAL", round(cpu.get("cpal_alsa_out", 0), 2),
          "Vibe", round(cpu.get("lane-vibe-rende", 0), 2),
          "peak RSS/PSS/USS MiB", [round(max(col)/2**20, 1) for col in zip(*memory)],
          re.search(r"FRAME_STATS label=scenario-final .*", text)[0], flush=True)


def main():
    folder = Path(tempfile.mkdtemp(prefix="oryva-vibe-"))
    print(folder, flush=True)
    name = f"oryva_test_{os.getpid()}"
    assets = ROOT / "lane-ui/assets"
    env = dict(PATH=os.environ["PATH"], HOME=str(folder), XDG_RUNTIME_DIR=str(folder),
               PIPEWIRE_RUNTIME_DIR=os.environ["XDG_RUNTIME_DIR"], WAYLAND_DISPLAY="bench",
               LANE_UI_WINDOW_SIZE="1200x780", LANE_UI_OFFLINE="1", LANE_UI_PROFILE="1",
               LANE_UI_DURATION_MS="12000", LANE_PLAYBACK_DEBUG="1", LANE_UI_ASSETS=str(assets),
               LANE_UI_HOME_SNAPSHOT=str(assets / "home-fixture"), LANE_UI_AUDIO_FILE=str(folder / "tone.wav"))
    with wave.open(env["LANE_UI_AUDIO_FILE"], "wb") as wav:
        wav.setparams((2, 2, 48000, 0, "NONE", "NONE"))
        tone = array.array("h", (int(4096 * math.sin(math.tau * 110 * (i//2) / 48000)) for i in range(96000)))
        wav.writeframes(tone.tobytes() * 20)
    for mode in ("idle", "null"):
        (folder / f"{mode}.conf").write_text("pcm.!default { type null }\n")
    (folder / "paced.conf").write_text(f'pcm.!default {{ type pipewire playback_node "{name}" }}\n')
    with (folder / "weston.log").open("w") as log, worker(
        ["weston", "-B", "headless", "--renderer=gl", "--socket=bench",
         "--width=1600", "--height=1000", "--idle-time=0"], env=env, stderr=log
    ), worker(["pw-cli"], stdin=sp.PIPE, stdout=sp.DEVNULL, text=True) as node:
        node.stdin.write("create-node adapter { factory.name=support.null-audio-sink "
                         f"node.name={name} media.class=Audio/Sink audio.position=[ FL FR ] priority.session=1 }}\n")
        node.stdin.flush()
        for _ in range(50):
            if (folder / "bench").is_socket() and name in sp.check_output(["pw-cli", "ls", "Node"], text=True):
                break
            time.sleep(.1)
        else:
            raise RuntimeError("Missing Weston socket or virtual output")
        measure(folder, "idle", env)
        measure(folder, "null", env)
        with tempfile.TemporaryFile() as raw, worker([
            "pw-record", "--target", name, "-P", "{ stream.capture.sink=true node.dont-fallback=true }",
            "--raw", "--format", "s16", "--channels", "2", "--rate", "48000", "-"
        ], stdout=raw) as recorder:
            measure(folder, "paced", env)
            recorder.terminate()
            recorder.wait(timeout=3)
            raw.seek(0)
            samples = array.array("h", raw.read())[::2]
            # Require several seconds of coherent 110 Hz at the sink monitor.
            matches = 0
            for start in range(0, len(samples)-47999, 48000):
                block = samples[start:start+48000]
                amplitude = abs(sum(x * math.sin(math.tau * 110 * i / 48000) for i, x in enumerate(block))
                                + 1j * sum(x * math.cos(math.tau * 110 * i / 48000) for i, x in enumerate(block)))
                matches += amplitude / 24000 > 100
            print("110 Hz monitor blocks (1 s):", matches)
            if matches < 5:
                raise RuntimeError("Virtual output did not reproduce the test tone")


if __name__ == "__main__":
    main()
