# Remote audio transport hardening

- Parse explicit YouTube, Audius and SoundCloud identifiers separately; retain existing bare YouTube and legacy numeric SoundCloud identifiers.
- Accept only complete HTTP media responses within the existing byte limit; reject partial responses and mislabeled undecodable data. Validate that the selected audio stream yields PCM before caching or returning it. A first-packet probe does not establish full-file integrity.
- A corrupt legacy cache hit is treated as a miss, permitting a fresh download. Successful replacement retains account and quality isolation. YouTube quality fallback returns the actual selected quality.
- A retired cancelled download cannot publish into the current player even when Pause/Resume reuses the same queue session. At most three active or retiring workers are allowed; excess rapid skips coalesce to the latest pending request. Blocking network I/O still has bounded timeouts.
- Synthetic loopback HTTP tests exercise invalid preferred response, valid fallback, malformed and partial media rejection, and decoding. The Linux virtual-ALSA acceptance test also opens the downloaded and cached files through the real PCM transport.
- Full-file staging remains intentional for seekable playback. Progressive/range streaming, authenticated real provider acceptance and physical output devices remain separate gates. No production or Electron changes.
- Increased public catalog connection timeout from 3 to 8 seconds and request timeout from 6 to 15 seconds. Live read-only acceptance: weekly and all-time Oryva charts each returned 20 records after the change. The external Apple chart still timed out in this environment; this does not establish provider audio availability.
