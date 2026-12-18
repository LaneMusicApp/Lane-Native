#!/usr/bin/env python3
"""Compare offline Oryva release builds on Linux, using isolated synthetic data."""
import argparse
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
SCENARIOS = {"idle": 4500, "library": 4500, "settings-profile": 12000}


def measure(binary, scenario):
    duration = SCENARIOS[scenario]
    with tempfile.TemporaryDirectory() as profile, tempfile.TemporaryFile() as log:
        env = {k: v for k, v in os.environ.items() if not k.startswith("ORYVA_")}
        env.update(
            ORYVA_UI_ASSETS=str(ROOT / "oryva-ui/assets"),
            ORYVA_UI_HOME_SNAPSHOT=str(ROOT / "oryva-ui/assets/home-fixture"),
            ORYVA_UI_PROFILE="1", ORYVA_UI_OFFLINE="1", ORYVA_SLINT_DATA_DIR=profile,
            ORYVA_UI_WINDOW_SIZE="1100x705", ORYVA_UI_SCENARIO=scenario,
            ORYVA_UI_DURATION_MS=str(duration),
        )
        start = time.monotonic()
        samples = []
        with subprocess.Popen([binary], env=env, stdout=log, stderr=log) as proc:
            rollup = Path(f"/proc/{proc.pid}/smaps_rollup")
            try:
                while proc.poll() is None:
                    elapsed = time.monotonic() - start
                    if elapsed > duration / 1000 + 15:
                        raise TimeoutError(scenario)
                    try:
                        metrics = dict(re.findall(r"^(Pss|Rss|SwapPss|Pss_Anon):\s+(\d+)", rollup.read_text(), re.M))
                    except (FileNotFoundError, ProcessLookupError):
                        break
                    if metrics:
                        samples.append((elapsed, *(int(metrics[k]) / 1024 for k in ("Pss", "Rss", "SwapPss", "Pss_Anon"))))
                    time.sleep(0.1)
                proc.wait(timeout=2)
            except BaseException:
                proc.kill()
                raise
        log.seek(0)
        output = log.read().decode(errors="replace")
        if (proc.returncode or "METRICS label=final" not in output or "FIXTURE tracks=1850 " not in output
                or (scenario == "settings-profile" and "SETTINGS_PROFILE_OK" not in output)):
            raise RuntimeError(f"{scenario} failed: {output[-1800:]}")
        # Compare the same settled window, including scrolling and tab changes.
        settled = [s for s in samples if 2 <= s[0] <= duration / 1000]
        if not settled:
            raise RuntimeError("No memory samples; check access to /proc/pid/smaps_rollup")
        return (statistics.median(s[1] for s in settled), max(s[1] for s in samples),
                statistics.median(s[2] for s in settled), max(s[3] for s in samples),
                statistics.median(s[4] for s in settled), len(samples))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    if len({path.stat().st_dev for path in args.binaries}) > 1:
        parser.error("Use binaries on the same filesystem: mapping tmpfs and disk files can skew PSS.")
    # Warm both executable files equally before timing their first launch.
    for path in args.binaries:
        with path.open("rb") as binary:
            while binary.read(1024 * 1024):
                pass
    print("MiB: scenario, binary, run, settled PSS, sampled peak PSS, settled RSS, peak SwapPss, settled anonymous PSS, samples")
    for scenario in SCENARIOS:
        results = {path.resolve(): [] for path in args.binaries}
        for run in range(args.runs):
            for path in (reversed(results) if run % 2 else results):
                row = measure(path, scenario)
                results[path].append(row)
                print(scenario, path, run + 1, *(f"{v:.2f}" for v in row), flush=True)
        for path, rows in results.items():
            print(scenario, path, "median", *(f"{statistics.median(c):.2f}" for c in zip(*rows)), flush=True)


if __name__ == "__main__":
    main()
