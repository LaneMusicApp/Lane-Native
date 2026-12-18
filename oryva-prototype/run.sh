#!/usr/bin/env bash
# Launch the native Oryva client without recompiling when it is already built.
# Passes all arguments through to oryva-ui.
set -euo pipefail
cd "$(dirname "$0")"

binary="target/release/oryva-ui"
if [[ ! -x "$binary" ]]; then
    echo "oryva-ui is not built yet; building once (1 job, low memory mode)..."
    cargo build --release -p oryva-ui -j 1
fi

exec "$binary" "$@"
