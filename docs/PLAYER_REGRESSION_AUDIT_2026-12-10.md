# Player regression follow-up — 2026-12-10

- Accurate seek discards decoder preroll, resets the Linux PCM pipe after buffered playback and interrupts sink drain when a new seek arrives.
- Fullscreen queue remains in fullscreen; its row context menu is window-level. Fullscreen mute and player artist navigation are wired, including the lyrics tab.
- Headless pointer acceptance exercises mini play/pause, next, previous, artist, volume popup, fullscreen seek/mute, fullscreen queue row selection, drag, context removal and back.
- Synthetic WAV test checks decoded samples, paused seek, gain and submitted time. Workspace: 132 passed, 3 ignored (network).

Physical audio output, exact visual comparison against Electron and the remaining speed/pitch and Connect functionality are separate acceptance work. No stable release or production changes.
