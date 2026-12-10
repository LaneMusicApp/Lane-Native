# Native regression check — 2026-12-10

Baseline: 6cea623. All three previous branches were merged. Linux PR #3 failed the genuine Daily Mix pointer smoke; this check is preserved and separated from synthetic events.

- Fix cache replacement eviction and stale writes; cache YouTube fallback under its returned tier.
- Reset stale output device probes on pause.
- Store history liked state in the row model; test like/unlike updates.
- Run a dedicated fresh-process X11 menu acceptance test in CI; keep the cross-platform synthetic Home flow.

Local Linux workspace tests: 128 passed, 3 ignored (network). Exact-head CI on Linux, Windows and macOS, physical-device behavior and visual parity are not yet verified. No release or production changes.
