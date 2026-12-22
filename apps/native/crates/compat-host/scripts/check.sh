#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../../.." && pwd)"
source "$ROOT/engine/env.sh"
cd "$ROOT/apps/native"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
case "${1:-test}" in
  build)
    cargo build -p pm-compat-host --features macos-probes --examples
    ;;
  test)
    cargo test -p pm-compat-host --lib
    cargo build -p pm-compat-host --features macos-probes --example offscreen-probe
    page="$(mktemp -d)"
    (cd js/compat && bun scripts/build-app.ts "$page")
    "$CARGO_TARGET_DIR/debug/examples/offscreen-probe" "$page/page.js"
    ;;
  *) echo 'Usage: check.sh [test|build]' >&2; exit 2 ;;
esac
