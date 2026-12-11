# Native playback rate and pitch

The prior desktop parity audit identified an inactive Speed and pitch control.
This change connects the control in the bottom and fullscreen players to the
desktop PCM worker, using the MIT-licensed Rust Signalsmith Stretch port
(audio-stretch 0.1.0; license in third-party/audio-stretch-MIT.txt).

- Speed 0.5x–2x, independent pitch -12 to +12 semitones, link pitch to speed,
  reset, and account-scoped keep-across-tracks preference. Normal speed and
  pitch bypass the DSP entirely. The existing volume/transport geometry is
  preserved.
- Decoder source time and submitted PCM time remain distinct. Seek discards
  previous DSP state; new sources receive the current preferences. The delayed
  tail is emitted before EOF; no source files are modified.
- Synthetic tone tests verify duration and pitch, including independent and
  linked modes. The 15-second WAV decoder fixture produces 7.5 seconds of PCM
  at 2x while its source timeline ends at 15 seconds. Headless UI clicks test
  both speed controls and existing volume/queue/transport controls.
- Still needs physical device listening, performance profiling with DSP enabled,
  authenticated provider acceptance, exact Electron layout/interaction
  comparison, and exact-commit Linux/Windows/macOS CI before promotion.
- Progressive streaming, full provider/quality parity, Connect and additional
  fullscreen rendering modes remain open. No Electron or production changes.
