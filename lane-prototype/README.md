# lane-prototype

Native Rust workspace for Lane with an egui/wgpu desktop client and a Slint client.
It is a sibling of the existing Electron, Tauri and Capacitor clients and does
not change or replace them. In Lane-Native, this workspace builds independently
of the web client; no checkout of the original application is required.

```
lane-core      account and library contracts, queue logic (reuses native/lane-queue), radio
lane-audio     EQ, granular pitch shifter, convolver reverb, limiter, engine
lane-platform  Lane account API, OS keyring, catalog HTTP, streaming audio output
lane-storage   versioned SQLite snapshots for local player state
lane-egui      egui/wgpu desktop shell, real account sign-in, global search and playback
lane-ui        Slint app: shell, library, covers, My Vibe, player, audio wiring
```

`lane-core/src/mixes.rs` also holds the Daily Mixes clustering ported from the
web client; the UI renders the fixture-based mixes in offline mode.

## Build and run

On Windows, Linux or macOS, run this command from `lane-prototype`.

```sh
cargo run --locked --release -p lane-egui -j 2
```

`bash run.sh --egui` also launches the egui client and builds it if needed.
`bash run.sh`, `bash run.sh --slint`, and
`cargo run --locked --release -p lane-ui -j 2` open the Slint client. Slint
remains the default during the desktop migration and supplies the Android
entry point.

The egui client opens the real account form or restores an existing session.
After sign-in, open global search with Ctrl+K or Command+K. Catalog tracks go
to the native player and queue. Library can import local audio to the same
device-local collection as Slint. The two desktop clients share the native
account session lock, so close one before starting the other.

For a credential-free GPU smoke, use `--gpu-smoke --screenshot sign-in.png`.
It renders the same sign-in layout and checks a wgpu framebuffer readback.
`--gpu-smoke-search lane-ui/assets/data/lane-fixture.wav --screenshot search.png`
opens a deterministic search for the bundled synthetic track. Click the
result to verify muted PCM submission through the native audio device.
Both modes use disposable state and leave the account store untouched.
"--smoke-position X Y" positions the test window before it is shown.

## Slint scenarios

The UI reads synthetic offline test assets from `lane-ui/assets` (generated covers and a generated WAV tone; a 1850-track liked fixture is generated in Rust at startup). Set `LANE_UI_ASSETS=/path/to/assets` to point
elsewhere.

On a normal desktop launch, sign in with an existing Lane account. On Linux,
session restoration uses the desktop's Secret Service; Windows and macOS use
their native credential stores. Liked Songs, playlists, history, statistics,
pins and Daily Mixes are read from Lane. Settings shows the account, its
privacy controls and synchronization status, and provides Sync now and Sign
out. Playback state is local and scoped to the account, and is checkpointed
every ten seconds when changed. Listening history uses actual submitted PCM
time and an account-scoped durable outbox. My Vibe queues can request more
tracks from the public Lane radio API when they run out.

`LANE_UI_OFFLINE=1 bash run.sh --slint` opens the previous fixture-based Home, library
and local search. The bundled Home catalog is fully synthetic. Private local snapshots must be supplied explicitly via `LANE_UI_HOME_SNAPSHOT` and must never be committed. No account is needed for fixture-based UI and playback
checks. In online mode, the public charts and search retain the existing Lane
and Audius catalog adapters. Start an Audius track to check playback on Linux
(CPAL / ALSA; PipeWire fallback). Remote audio is staged in a temporary file for seeking;
Lane's public YouTube AAC route and Invidious fallback may reject playback.
Set `LANE_CATALOG_API_URL` to override the public catalog origin. This setting
does not change where account credentials are sent.
For a short live check of both feeds, search, a cover and playback progress,
run `LANE_UI_SCENARIO=catalog-smoke bash run.sh --slint`.

The native client is still an experimental migration. CPAL opens the default output on Linux, Windows and macOS. Real devices and authenticated catalog playback require separate acceptance.

## Profiling hooks

All optional, via environment variables:

| Variable | Meaning |
|---|---|
| `LANE_UI_SCENARIO` | `idle`, `home-offscreen`, `library`, `scroll`, `cycles`, `fullscreen`, `playback`, `resize`, `hide` |
| `LANE_UI_DURATION_MS` | stop after this time and print final metrics |
| `LANE_UI_PROFILE` | print frame statistics and cache metrics |
| `LANE_UI_EMPTY` | run an empty window (shell-only baseline) |
| `LANE_UI_SCROLL_SECONDS` | seconds for one full grid pass in `scroll` / `cycles` |
| `LANE_UI_COVER_BUDGET_MB` | decoded cover LRU budget in MiB (default 16) |
| `LANE_UI_AUDIO_FILE` | audio file for playback scenarios |
| `LANE_UI_PIPEWIRE_TARGET` | Linux sink node name; profiling uses an isolated virtual sink |
| `LANE_UI_SCREENSHOT` | save a PNG of the window and exit |
| `LANE_UI_VIBE_TIMING` | print per-frame My Vibe render time |
| `LANE_UI_VIBE_SECTIONS` | print per-section My Vibe render time |
| `SLINT_DEBUG_PERFORMANCE` | Slint's own metrics, e.g. `refresh_lazy,console` |

With profiling enabled, the process prints `FIRST_FRAME_MS`, `FRAME_STATS`
(mean, p50/p95/p99/max) and `METRICS` lines (PSS, RSS, SwapPss, cover LRU
bytes and high-water mark, unique decoded covers, threads, playback position).
## Linux qualification (from the workspace directory)

Run an installed release binary using the included offline fixture:

```bash
LANE_UI_OFFLINE=1 LANE_UI_SCENARIO=cycles LANE_UI_DURATION_MS=200000 \
  LANE_UI_PROFILE=1 bash run.sh --slint 2>&1 | tee cycles.log

# Supply a long local audio file and an isolated PipeWire sink for playback.
LANE_UI_OFFLINE=1 LANE_UI_SCENARIO=playback LANE_UI_DURATION_MS=1800000 \
  LANE_UI_AUDIO_FILE=/absolute/path/to/long-audio.m4a \
  LANE_UI_PROFILE=1 bash run.sh --slint 2>&1 | tee playback.log
```

The previous external profiling helper scripts are not included in Lane-Native.
Use the printed metrics and Linux procfs (e.g. /proc/PID/smaps_rollup) for
resource measurements. The runtime checks require a desktop session and audio
sink; CI compilation does not validate real audio output.

## Resource architecture

- Covers are decoded by two background threads at the needed size
  (`logical size × scale factor`, rounded to a 64 px bucket up to 1024 px).
  Decode requests and completed results have separate queue limits (48 and
  2). The LRU has a byte budget; visible images and in-flight work can hold
  additional buffers. Async completions invalidate only the matching cover
  slot, with a retry notification after queue pressure. Rounded corners are
  decoded into alpha to avoid an offscreen render target per cover.
- The grid model is row-virtualized: `ListView` instantiates only visible rows,
  and the row model is rebuilt only when the column count changes.
- My Vibe is rasterized in Rust (tiny-skia) at most 900 px wide. Silk strands run
  at 20 FPS (native Canvas tier), with low-resolution glow and bloom refreshed
  at 10 Hz. Rendering pauses when off screen, covered by the fullscreen player,
  or hidden.
- Audio is streamed: Symphonia decodes packet by packet and PCM goes to the
  sink; a track is never loaded whole into memory.
- No browser engine, Node.js or JavaScript runtime is linked into the UI.

### Native playback parity checkpoint

- SoundCloud clear progressive MP3/AAC uses the original public track/transcoding contract, bounded discovery and playback resolution, provider rate-limit cooldown, and a validated CDN URL. HLS/Opus and cross-provider stand-ins are not yet supported; no preview or blocked stream is treated as a full track.
- Repeat-one reuses the already downloaded file and keeps one cumulative playback session with loop count. History delivery coalesces older revisions and retains unacknowledged snapshots across reconnects; local write failures retry while the app remains open.
- Physical device qualification, independent speed/pitch DSP, and the complete Electron source resolver remain outstanding. This patch does not change the public Electron release.


### Desktop audio and smoke checks (Windows, macOS, Linux)

CPAL opens the default device (ALSA on Linux, WASAPI on Windows, CoreAudio on macOS). Linux builds require ALSA development files (`alsa-lib-devel` on Fedora, `libasound2-dev` on Debian/Ubuntu). If CPAL cannot open the device, Linux falls back to `pw-cat`. To explicitly test that path, set `LANE_AUDIO_BACKEND=pipewire` or `LANE_UI_PIPEWIRE_TARGET`. Device changes, high-quality resampling, mobile output and physical latency qualification remain open.
Compile from a clean checkout: `cargo build --locked --release -p lane-ui`.

A built executable can test the actual device using a local audio file
with a known duration of at least five seconds:

```sh
./target/release/lane-ui --audio-smoke /path/to/track.wav
```

On Windows use `target/release/lane-ui.exe --audio-smoke C:\path\to\track.wav`.
The command checks output initialization, PCM progress, pause, seek and resume;
it reports `AUDIO_SMOKE_OK` or exits nonzero. It cannot certify actual audible
quality or hardware latency without listening/device measurements.

CI additionally runs the built UI in fixture-only offline mode, expects a
library window and orderly timer-driven exit. CI build and GUI smoke do not
replace tests on physical audio devices.
