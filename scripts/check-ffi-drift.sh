#!/usr/bin/env bash
set -euo pipefail

# Verifies that checked-in Swift and Kotlin UniFFI bindings match `crates/photo-ffi`.
# Works on macOS (.dylib) and Linux (.so).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

SWIFT_COMMITTED="$REPO_ROOT/apps/ios/Sources/Generated/PhotoFFI.swift"
KOTLIN_COMMITTED="$REPO_ROOT/apps/android/app/src/main/java/org/photoeditor/ffi/photo_ffi.kt"

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/photo-ffi-drift.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

cd "$REPO_ROOT"

echo "==> Building host photo-ffi for UniFFI drift check..."
cargo build -p photo-ffi --lib

HOST_LIB=""
for candidate in \
    "$REPO_ROOT/target/debug/libphoto_ffi.dylib" \
    "$REPO_ROOT/target/debug/libphoto_ffi.so" \
    "$REPO_ROOT/target/debug/photo_ffi.dll"; do
    if [ -f "$candidate" ]; then
        HOST_LIB="$candidate"
        break
    fi
done

if [ -z "$HOST_LIB" ]; then
    echo "Error: could not locate compiled host photo-ffi dynamic library in target/debug" >&2
    exit 1
fi

echo "==> Regenerating Swift and Kotlin bindings into temp staging dir..."
cargo run -p photo-ffi --features bindgen-cli --bin uniffi-bindgen -- \
    generate \
    --library "$HOST_LIB" \
    --language swift \
    --out-dir "$TMP_DIR/swift"

cargo run -p photo-ffi --features bindgen-cli --bin uniffi-bindgen -- \
    generate \
    --library "$HOST_LIB" \
    --language kotlin \
    --out-dir "$TMP_DIR/kotlin"

DRIFT=0

if [ ! -f "$SWIFT_COMMITTED" ]; then
    echo "DRIFT: missing checked-in Swift bindings at $SWIFT_COMMITTED" >&2
    DRIFT=1
elif ! diff -u "$SWIFT_COMMITTED" "$TMP_DIR/swift/PhotoFFI.swift" > "$TMP_DIR/swift.diff"; then
    echo "DRIFT: Swift UniFFI bindings are out of date ($SWIFT_COMMITTED)" >&2
    head -n 60 "$TMP_DIR/swift.diff" >&2
    DRIFT=1
else
    echo "  [OK] Swift bindings match crates/photo-ffi"
fi

KOTLIN_GENERATED="$TMP_DIR/kotlin/org/photoeditor/ffi/photo_ffi.kt"
if [ ! -f "$KOTLIN_COMMITTED" ]; then
    echo "DRIFT: missing checked-in Kotlin bindings at $KOTLIN_COMMITTED" >&2
    DRIFT=1
elif ! diff -u "$KOTLIN_COMMITTED" "$KOTLIN_GENERATED" > "$TMP_DIR/kotlin.diff"; then
    echo "DRIFT: Kotlin UniFFI bindings are out of date ($KOTLIN_COMMITTED)" >&2
    head -n 60 "$TMP_DIR/kotlin.diff" >&2
    DRIFT=1
else
    echo "  [OK] Kotlin bindings match crates/photo-ffi"
fi

if [ "$DRIFT" -ne 0 ]; then
    echo "" >&2
    echo "FFI binding drift detected! Regenerate bindings with:" >&2
    echo "  ./scripts/build-ffi-apple.sh --sim-only" >&2
    echo "  ./scripts/build-ffi-android.sh --bindings-only" >&2
    exit 1
fi

echo "==> Zero FFI binding drift detected."
