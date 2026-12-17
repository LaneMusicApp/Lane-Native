# Oryva Native — Rust workspace

Native Rust workspace for Oryva with a Slint interface.
Existing crate names, executable names, file paths and environment variables are retained for compatibility.
It is a sibling of the existing Electron, Tauri and Capacitor clients and does
not change or replace them. In Oryva Native, this workspace builds independently
of the web client; no checkout of the original application is required.

```
lane-core      account and library contracts, queue logic (reuses native/lane-queue), radio
lane-audio     EQ, granular pitch shifter, convolver reverb, limiter, engine
lane-platform  Oryva account API, OS keyring, catalog HTTP, streaming audio output
lane-storage   versioned SQLite snapshots for local player state
lane-ui        Slint app: shell, library, covers, My Vibe, player, audio wiring
```

`lane-core/src/mixes.rs` also holds the Daily Mixes clustering ported from the
web client; the UI renders the fixture-based mixes in offline mode.

## Build and run

```bash
cargo build --locked --release -p lane-ui -j 2
```

`lane-ui` is still built for existing scripts. To use the same release from
any directory on Linux, run these commands from `lane-prototype/` with
`~/.local/bin` on `PATH`:

```sh
mkdir -p ~/.local/bin ~/.local/opt/lane-native
install -m 755 scripts/launch ~/.local/opt/lane-native/launch
ln -sfn "$(git rev-parse --path-format=absolute --git-common-dir)" ~/.local/opt/lane-native/repository
ln -sfn ../opt/lane-native/launch ~/.local/bin/lane-native
ln -sfn lane-native ~/.local/bin/oryva
ln -sfn lane-native ~/.local/bin/oryva-native
install -Dm644 lane-ui/ui/icons/oryva.png ~/.local/share/icons/hicolor/256x256/apps/oryva-native.png
install -Dm644 scripts/lane-native.desktop ~/.local/share/applications/lane-native.desktop
lane-native --which
lane-native --build
```

`lane-native` finds the **local `main` worktree** even outside Git and runs
`lane-prototype/target/release/lane-native` for that revision.
Run `lane-native --build` to build and launch explicitly from any directory.
Plain `lane-native` forwards arguments, preserves the caller's directory and
refuses missing or outdated releases instead of opening a legacy binary.
`lane-native --version` prints the revision and `lane-native --which` the path.
For an explicit rollback or development build use
`LANE_NATIVE_CHECKOUT=/path/to/checkout lane-native`.

Or launch the already-built binary without recompiling:

```bash
bash run.sh
```

The UI reads synthetic offline test assets from `lane-ui/assets` (generated covers and a generated WAV tone; a 1850-track liked fixture is generated in Rust at startup). Set `LANE_UI_ASSETS=/path/to/assets` to point
elsewhere.

On a normal desktop launch, sign in with an existing Oryva account. On Linux,
session restoration uses the desktop's Secret Service; Windows and macOS use
their native credential stores. Liked Songs, playlists, history, statistics,
pins and Daily Mixes are read from Oryva. The profile settings include sign-out.
Playback state is local and scoped to the account, and is checkpointed
every ten seconds when changed. Listening history uses actual submitted PCM
time and an account-scoped durable outbox. My Vibe queues can request more
tracks from the public Oryva radio API when they run out.

### Подключение Яндекса, YouTube и Spotify (desktop)

После входа в Oryva откройте **Настройки → Интеграции**, выберите сервис и
нажмите **Войти**. На Linux для сборки требуется WebKitGTK 4.1
(`libwebkit2gtk-4.1-dev` в Ubuntu, `webkit2gtk4.1-devel` в Fedora).

| Сервис | Вход |
|---|---|
| Spotify | Войдите в отдельном окне Spotify. WebView хранит сессию отдельно для каждого владельца Oryva. Импорт через Exportify CSV остаётся отдельной операцией. |
| Яндекс Музыка | Подтвердите доступ в окне Яндекс ID. Привязка синхронизируется с Oryva, после подключения можно импортировать понравившиеся треки. |
| YouTube | Зарегистрируйте **Desktop app** в [Google Cloud](https://console.cloud.google.com/auth/clients), включите YouTube Data API v3 и настройте экран согласия и тестовых пользователей. Положите JSON клиента в `~/.lane-native/youtube-client.json` (Windows: `%LOCALAPPDATA%\.lane-native\youtube-client.json`) или задайте `LANE_YOUTUBE_CLIENT_JSON` с путём к нему. Иначе при входе откроется выбор файла. Нажмите **Войти** и подтвердите доступ в системном браузере (PKCE, автоматический порт на `127.0.0.1`). Для настроенного входа по коду приоритет имеет регистрация **TVs and Limited Input devices**: `LANE_YOUTUBE_TV_CLIENT_ID` и `LANE_YOUTUBE_TV_CLIENT_SECRET` в окружении процесса. Реквизиты храните вне репозитория. |

Oryva Native использует локальную сессию Google для воспроизведения от имени аккаунта и чтения библиотеки без Electron. При включённой синхронизации загружаются собственные плейлисты и понравившиеся видео, а при доступности YouTube Music — также сохранённые списки. Изменения в YouTube не отправляются.

Для кода действует срок Google (до 30 минут), для локального перенаправления — три минуты. Сеансы Google сохраняются в системном
хранилище паролей отдельно для каждой пары «аккаунт Oryva — сервис».
**Выйти** на вкладке удаляет эту связь на устройстве. Для отзыва разрешения
у самого сервиса используйте настройки доступа в его аккаунте.
В группе YouTube можно независимо отключить воспроизведение через подключённый
аккаунт и предложение войти при `LOGIN_REQUIRED`. По умолчанию оба параметра
включены. При прямом запросе сначала используется подключённый аккаунт,
затем публичный доступ. Истёкший код заменяется автоматически до закрытия карточки.
Поддерживаются только прямые AAC-потоки. Работа с реальным аккаунтом требует проверки.

`LANE_UI_OFFLINE=1 bash run.sh` opens the previous fixture-based Home, library
and local search. The bundled Home catalog is fully synthetic. Private local snapshots must be supplied explicitly via `LANE_UI_HOME_SNAPSHOT` and must never be committed. No account is needed for fixture-based UI and playback
checks. In online mode, the public charts and search retain the existing Oryva
and Audius catalog adapters. Start an Audius track to check playback on Linux
(CPAL / ALSA; PipeWire fallback). Remote audio is staged in a temporary file for seeking;
Oryva's public YouTube AAC route and Invidious fallback may reject playback.
Set `LANE_CATALOG_API_URL` to override the public catalog origin. This setting
does not change where account credentials are sent.
For a short live check of both feeds, search, a cover and playback progress,
run `LANE_UI_SCENARIO=catalog-smoke bash run.sh`.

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
  LANE_UI_PROFILE=1 bash run.sh 2>&1 | tee cycles.log

# Supply a long local audio file and an isolated PipeWire sink for playback.
LANE_UI_OFFLINE=1 LANE_UI_SCENARIO=playback LANE_UI_DURATION_MS=1800000 \
  LANE_UI_AUDIO_FILE=/absolute/path/to/long-audio.m4a \
  LANE_UI_PROFILE=1 bash run.sh 2>&1 | tee playback.log
```

The previous external profiling helper scripts are not included in Oryva Native.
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
