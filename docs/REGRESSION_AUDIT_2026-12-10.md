# Native regression check — 2026-12-10

Baseline: 6cea623. All three previous branches were merged. Linux failed the genuine Daily Mix pointer smoke; this check is preserved and separated from synthetic events.

- Fix cache replacement eviction and stale writes; cache YouTube fallback under its returned tier.
- Reset stale output device probes on pause.
- Store history liked state in the row model; test like/unlike updates.
- Move the Daily Mix menu to a window-level overlay. A headless Slint test now verifies queue selection, Escape and outside click dismissal; retain fresh-process X11 acceptance in CI.

Local Linux workspace tests before the menu change: 128 passed, 3 ignored (network). Additional menu test passed. Exact-head CI on Linux, Windows and macOS, physical-device behavior and visual parity are not yet verified. No release or production changes.
