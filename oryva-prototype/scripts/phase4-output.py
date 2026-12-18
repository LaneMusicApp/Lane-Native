"""Time the synthetic Play pointer event to the first non-silent PipeWire monitor block."""
import array
import contextlib
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
name = f"oryva_monitor_{os.getpid()}"
with tempfile.TemporaryDirectory() as tmp, sp.Popen(
    ["pw-cli"], stdin=sp.PIPE, stdout=sp.DEVNULL, text=True
) as node, contextlib.ExitStack() as cleanup:
    cleanup.callback(node.terminate)
    node.stdin.write("create-node adapter { factory.name=support.null-audio-sink "
                     f"node.name={name} media.class=Audio/Sink audio.position=[ FL FR ] priority.session=1 }}\n")
    node.stdin.flush()
    for _ in range(50):
        if name in sp.check_output(["pw-cli", "ls", "Node"], text=True):
            break
        time.sleep(.1)
    else:
        raise RuntimeError("No isolated sink")
    config = Path(tmp) / "alsa.conf"
    config.write_text(f'pcm.!default {{ type pipewire playback_node "{name}" }}\n')
    env = dict(PATH=os.environ["PATH"], HOME=tmp, ORYVA_SLINT_DATA_DIR=tmp, ALSA_CONFIG_PATH=str(config),
               PIPEWIRE_RUNTIME_DIR=os.environ["XDG_RUNTIME_DIR"], XDG_RUNTIME_DIR=os.environ["AUDIT_RUNTIME"],
               WAYLAND_DISPLAY="audit", ORYVA_UI_OFFLINE="1", ORYVA_UI_WINDOW_SIZE="1200x780",
               ORYVA_UI_SCENARIO="audio-transport-smoke", ORYVA_PLAYBACK_DEBUG="1",
               ORYVA_UI_ASSETS=str(ROOT / "oryva-ui/assets"))
    if len(sys.argv) > 1:
        sp.run([sys.argv[1], "--ignored", "actual_output_transport", "--test-threads=1"], env=env, check=True)
    for run in range(3):
        with sp.Popen(["pw-record", "--target", name, "-P",
                       "{ stream.capture.sink=true node.dont-fallback=true }", "--raw",
                       "--format", "s16", "--channels", "2", "--rate", "48000", "-"],
                      stdout=sp.PIPE) as recorder:
            readings = []

            def monitor():
                while data := recorder.stdout.read(1920):
                    if max(array.array("h", data), default=0) > 100:
                        readings.append(time.monotonic())

            reader = threading.Thread(target=monitor)
            reader.start()
            click = None
            try:
                with sp.Popen([ROOT / "target/release/oryva-native"], env=env,
                              stdout=sp.PIPE, stderr=sp.STDOUT, text=True) as app:
                    for line in app.stdout:
                        if "stage=fixture_play" in line:
                            click = time.monotonic()
                        print(line.rstrip(), flush=True)
                    if app.wait() != 0:
                        raise RuntimeError("Transport smoke failed")
            finally:
                recorder.terminate()
                reader.join()
            if not readings or click is None or readings[0] <= click:
                raise RuntimeError("Missing or contaminated output")
            print(f"monitor run={run+1} play_to_output_ms={(readings[0]-click)*1000:.1f}", flush=True)
