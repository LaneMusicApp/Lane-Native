# Lane-Native development rules

- Preserve existing Lane application behavior, account isolation, API contracts, visual layout and update channels. The stable Electron/React version remains a reference.
- For normal launches, use and recommend only `lane-native` from any directory. Do not instruct the user to change directories, run a binary by path, or use `cargo run`.
- Keep the default launcher on the local `main` checkout. Before reporting a desktop change as available, verify `lane-native --which` points to the release you tested. Never select a different worktree by build time alone.
- Build the Rust workspace with `cargo test --locked --workspace -j 2` and `cargo build --locked --release -p lane-ui -j 2` from `lane-prototype/`. Require Linux, Windows and macOS CI on the exact commit before promotion. Real audio devices and authenticated parity are separate acceptance tests.
- No production deployments, signing keys, password/token material, personal snapshots, downloaded copyrighted audio, or private account data in this repository. Use synthetic fixtures only.
- Maintain `lane-prototype/MIGRATION_PLAN.md`; code present is not equivalent to verified implementation.
- Avoid unrelated rewrites and preserve rollback paths.
