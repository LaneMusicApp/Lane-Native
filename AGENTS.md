# Lane-Native development rules

- Preserve existing Lane application behavior, account isolation, API contracts, visual layout and update channels. The stable Electron/React version remains a reference.
- Build the Rust workspace with `cargo test --locked --workspace -j 2` and release builds for `lane-egui` and `lane-ui` (`cargo build --locked --release -p lane-egui -p lane-ui -j 2`) from `lane-prototype/`. Require Linux, Windows and macOS CI on the exact commit before promotion. Real audio devices and authenticated parity are separate acceptance tests.
- No production deployments, signing keys, password/token material, personal snapshots, downloaded copyrighted audio, or private account data in this repository. Use synthetic fixtures only.
- Maintain `lane-prototype/MIGRATION_PLAN.md`; code present is not equivalent to verified implementation.
- Avoid unrelated rewrites and preserve rollback paths.
