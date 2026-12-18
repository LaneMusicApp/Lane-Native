# Oryva Native: Linux settings and memory check, 12 December 2026

Release builds `ab8fde1` (combined settings and playback) and `bfad349`
(optimized), Rust 1.99.1, Linux 7.3.8 x86_64, headless Weston 15 with the
Mesa 26.2.8 GL renderer on Intel Iris Xe. Window 1100×705, scale 1, offline,
fresh profile per run, same bundled 1,850 synthetic tracks and Home snapshot.

## Results

MiB. Each pair is **before → after**, median of three runs. PSS apportions
shared pages; RSS counts them in full. Anonymous PSS excludes file-backed
pages and is useful for distinguishing buffer changes from code and library
mapping differences. SwapPss stayed at zero.

| Scenario | PSS | Sampled peak PSS | RSS | Anonymous PSS |
|---|---:|---:|---:|---:|
| Home, animated | 104.73 → 99.74 | 104.80 → 100.53 | 117.12 → 112.10 | 38.52 → 37.29 |
| Library, direct launch | 98.44 → 93.01 | 98.44 → 93.01 | 110.93 → 105.53 | 32.25 → 30.62 |
| Settings, scroll and switch tabs | 106.65 → 99.26 | 106.66 → 102.98 | 119.33 → 111.79 | 40.13 → 35.52 |

Settings had the largest change: −7.39 MiB process PSS, of which −4.61 MiB
was anonymous PSS. The full difference cannot be attributed solely to heap
changes. This short run does not establish long-term leak behavior, GPU
memory consumption, authenticated playback performance or an Electron comparison.

## Reproduction

From `oryva-prototype/`, build each revision with
`cargo build --locked --release -p oryva-ui -j 2`, saving the first executable
as `target/release/oryva-before` on the **same filesystem** as the second.
Use a private headless display:

```sh
weston --backend=headless-backend.so --renderer=gl --socket=oryva-measure-gl \
  --width=1600 --height=960 --idle-time=0
```

In another terminal:

```sh
env -u DISPLAY WAYLAND_DISPLAY=oryva-measure-gl python3 scripts/profile-memory.py \
  target/release/oryva-before target/release/oryva-ui
```

The script warms both executable files and alternates launch order. It reads
`/proc/<pid>/smaps_rollup` approximately every 100 ms. Settled values are
per-run medians from 2 seconds until the configured deadline (4.5 seconds
for Home and Library, 12 seconds for Settings). Peaks include startup.
Settings exercises real wheel events in both panes and eight tab selections;
incomplete runs fail. Only Oryva is sampled, not the compositor. An initial
comparison between tmpfs and Btrfs was discarded because executable mappings
were not comparable.

### Per-run samples

| Scenario | Build | Samples | PSS | Sampled peak PSS | RSS | Anonymous PSS |
|---|---|---:|---:|---:|---:|---:|
| Home | before | 45 | 103.81 | 103.91 | 116.25 | 37.81 |
| Home | after | 45 | 99.74 | 100.53 | 112.10 | 37.29 |
| Home | after | 45 | 101.38 | 101.41 | 113.77 | 38.71 |
| Home | before | 45 | 105.21 | 105.25 | 117.65 | 38.52 |
| Home | before | 45 | 104.73 | 104.80 | 117.12 | 38.64 |
| Home | after | 45 | 99.17 | 99.95 | 111.64 | 36.96 |
| Library | before | 45 | 98.22 | 98.22 | 110.73 | 32.25 |
| Library | after | 45 | 93.01 | 93.01 | 105.53 | 30.58 |
| Library | after | 45 | 93.25 | 93.25 | 105.61 | 30.74 |
| Library | before | 45 | 98.44 | 98.44 | 110.93 | 32.24 |
| Library | before | 45 | 98.78 | 98.78 | 111.10 | 32.29 |
| Library | after | 45 | 92.95 | 92.95 | 105.49 | 30.62 |
| Settings | before | 118 | 106.40 | 106.40 | 119.02 | 40.13 |
| Settings | after | 117 | 99.82 | 102.98 | 112.30 | 35.52 |
| Settings | after | 118 | 99.08 | 104.47 | 111.73 | 35.46 |
| Settings | before | 118 | 106.65 | 106.66 | 119.36 | 39.89 |
| Settings | before | 117 | 106.77 | 106.83 | 119.33 | 40.25 |
| Settings | after | 118 | 99.26 | 102.56 | 111.79 | 35.53 |
