#!/usr/bin/env bash
set -euo pipefail

# Reproducible local & CI verification script:
#   1. Clippy (-D warnings)
#   2. Full Rust test suite (core + FFI, and desktop when Qt 6 is installed)
#   3. UniFFI Swift & Kotlin binding drift check

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

WITH_DESKTOP="auto"
SKIP_DRIFT=0

for arg in "$@"; do
    case "$arg" in
        --with-desktop)
            WITH_DESKTOP="yes"
            ;;
        --core-only)
            WITH_DESKTOP="no"
            ;;
        --skip-drift)
            SKIP_DRIFT=1
            ;;
        -h|--help)
            echo "Usage: $0 [--with-desktop | --core-only] [--skip-drift]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

cd "$REPO_ROOT"

HAS_QT=0
if [ "$WITH_DESKTOP" = "yes" ]; then
    HAS_QT=1
elif [ "$WITH_DESKTOP" = "auto" ]; then
    if command -v qmake6 >/dev/null 2>&1 || command -v qmake >/dev/null 2>&1 || [ -n "${QMAKE:-}" ]; then
        HAS_QT=1
    fi
fi

if [ "$HAS_QT" -eq 1 ]; then
    CARGO_SCOPE=(--workspace)
    echo "==> CI scope: full workspace (photo-core + photo-ffi + photo-desktop)"
else
    CARGO_SCOPE=(-p photo-core -p photo-ffi)
    echo "==> CI scope: Rust backend (photo-core + photo-ffi; Qt6 not detected)"
fi

echo "==> Running cargo clippy..."
cargo clippy "${CARGO_SCOPE[@]}" --all-targets -- -D warnings

echo "==> Running cargo test..."
cargo test "${CARGO_SCOPE[@]}"

if [ "$SKIP_DRIFT" -eq 0 ]; then
    echo "==> Running FFI binding drift check..."
    "$SCRIPT_DIR/check-ffi-drift.sh"
fi

echo "==> All CI checks passed!"
