# Native PCM transport follow-up

- Linux attempts CPAL/ALSA first (same bounded PCM path as WASAPI/CoreAudio); pw-cat remains an explicit or automatic startup fallback.
- Device initialization has per-session cancellation and a five-second timeout; cancelled workers cannot reopen the PipeWire fallback or publish state into another session.
- Synthetic WAV transport passed against a configured ALSA null device: actual open, PCM submission, pause, paused seek, resume, source switch and EOF. This is not a physical-speaker test.
- Linux CI also exercises the visible player controls with live PCM output, independently of callback-only layout tests. It uses isolated data and synthetic media only.
- No stable Electron or production changes. Authenticated catalog playback, physical devices, exact Electron comparison, independent speed/pitch, visual modes and Connect remain acceptance work.
