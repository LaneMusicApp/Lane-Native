#!/usr/bin/env bash
# Launch the Slint client by default while the egui desktop port is underway.
set -euo pipefail
cd "$(dirname "$0")"

package=lane-ui
case "${1:-}" in
    --egui) package=lane-egui; shift ;;
    --slint) shift ;;
esac
binary="${CARGO_TARGET_DIR:-target}/release/$package"
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) binary+=".exe" ;;
esac
if [[ ! -x "$binary" ]]; then
    cargo build --locked --release -p "$package" -j 2
fi

exec "$binary" "$@"
