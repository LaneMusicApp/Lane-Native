# Electron desktop playback parity follow-up (2026-12-11)

Reference: Electron/React main e88f753ffe4ad9a0bfa1f9ce0ae5b0eb3b27ef58.
Compared the current source, not a simultaneous image or live provider comparison.

| Original | Native change |
| --- | --- |
| SpeedPitchPicker, playerEngine setters | Six quick speed presets, speed ruler centered at 1x, 0.05 speed steps and 0.5 semitone pitch steps, link speed and pitch bidirectionally with original rounding, keep-across-tracks and reverb controls. Mini player panel anchored above its button instead of a center dialog. |
| streamResolver, youtubeStandIn, soundcloudStandIn | Primary provider failure may try up to three alternate recording candidates. Conservative match requires playable audio, same version/title/artist, close duration, and no duplicate ID. SoundCloud publisher artist is retained in credits. The original queue identity and account cache remain unchanged. |
| Direct source deadline and rate-limit handling | YouTube's public download path is bounded by a 20-second request budget. Cancellation is checked between requests and during transfer; explicit 429 and SoundCloud rate-limit errors stop the cascade rather than triggering more requests. |

The full-file staging path remains; a progressive source that can seek safely while
still downloading is not yet implemented. The original authenticated Liner
playback resolver and its request-signing contract, direct YouTube Opus,
320 kbps/lossless preference, full visual modes, lyrics provider picker and
Oryva Connect also remain open. No signing material, private track audio, account
session data, or production changes are included. Synthetic acceptance is separate
from actual provider and physical-device acceptance.
