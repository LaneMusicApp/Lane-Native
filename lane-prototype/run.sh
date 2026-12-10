#!/usr/bin/env bash
# Launch the native Lane client without recompiling when it is already built.
# Passes all arguments through to lane-ui.
set -euo pipefail
cd "$(dirname "$0")"

binary="target/release/lane-ui"
if [[ ! -x "$binary" ]]; then
    echo "lane-ui is not built yet; building once (1 job, low memory mode)..."
    cargo build --release -p lane-ui -j 1
fi

exec "$binary" "$@"
