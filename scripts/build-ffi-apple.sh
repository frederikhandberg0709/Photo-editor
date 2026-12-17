#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

PROFILE="debug"
CARGO_PROFILE_FLAG=""
BUILD_DEVICE=1
BUILD_SIM=1
BUILD_MACOS=0

for arg in "$@"; do
    case "$arg" in
        --release)
            PROFILE="release"
            CARGO_PROFILE_FLAG="--release"
            ;;
        --sim-only)
            BUILD_DEVICE=0
            BUILD_SIM=1
            ;;
        --device-only)
            BUILD_DEVICE=1
            BUILD_SIM=0
            ;;
        --with-macos)
            BUILD_MACOS=1
            ;;
        -h|--help)
            echo "Usage: $0 [--release] [--sim-only] [--device-only] [--with-macos]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-17.0}"

OUT_SWIFT_DIR="$REPO_ROOT/apps/ios/Sources/Generated"
OUT_FRAMEWORK_DIR="$REPO_ROOT/apps/ios/Frameworks"
STAGING_DIR="$REPO_ROOT/target/ffi-apple-staging"
HEADERS_DIR="$STAGING_DIR/headers"

rm -rf "$STAGING_DIR"
mkdir -p "$OUT_SWIFT_DIR" "$OUT_FRAMEWORK_DIR" "$HEADERS_DIR"

cd "$REPO_ROOT"

echo "==> Building host photo-ffi for UniFFI metadata extraction..."
cargo build -p photo-ffi --lib

HOST_LIB="$REPO_ROOT/target/debug/libphoto_ffi.dylib"
if [ ! -f "$HOST_LIB" ]; then
    HOST_LIB="$REPO_ROOT/target/debug/libphoto_ffi.so"
fi

echo "==> Generating Swift bindings via uniffi-bindgen..."
cargo run -p photo-ffi --features bindgen-cli --bin uniffi-bindgen -- \
    generate \
    --library "$HOST_LIB" \
    --language swift \
    --out-dir "$STAGING_DIR/swift"

cp "$STAGING_DIR/swift/PhotoFFI.swift" "$OUT_SWIFT_DIR/PhotoFFI.swift"
cp "$STAGING_DIR/swift/photo_ffiFFI.h" "$HEADERS_DIR/photo_ffiFFI.h"
cp "$STAGING_DIR/swift/photo_ffiFFI.modulemap" "$HEADERS_DIR/module.modulemap"

XCFRAMEWORK_ARGS=()

if [ "$BUILD_DEVICE" -eq 1 ]; then
    echo "==> Building photo-ffi for aarch64-apple-ios ($PROFILE)..."
    cargo build -p photo-ffi --lib --target aarch64-apple-ios $CARGO_PROFILE_FLAG
    XCFRAMEWORK_ARGS+=(
        -library "$REPO_ROOT/target/aarch64-apple-ios/$PROFILE/libphoto_ffi.a"
        -headers "$HEADERS_DIR"
    )
fi

if [ "$BUILD_SIM" -eq 1 ]; then
    echo "==> Building photo-ffi for aarch64-apple-ios-sim ($PROFILE)..."
    cargo build -p photo-ffi --lib --target aarch64-apple-ios-sim $CARGO_PROFILE_FLAG
    XCFRAMEWORK_ARGS+=(
        -library "$REPO_ROOT/target/aarch64-apple-ios-sim/$PROFILE/libphoto_ffi.a"
        -headers "$HEADERS_DIR"
    )
fi

if [ "$BUILD_MACOS" -eq 1 ]; then
    echo "==> Building photo-ffi for aarch64-apple-darwin ($PROFILE)..."
    cargo build -p photo-ffi --lib --target aarch64-apple-darwin $CARGO_PROFILE_FLAG
    XCFRAMEWORK_ARGS+=(
        -library "$REPO_ROOT/target/aarch64-apple-darwin/$PROFILE/libphoto_ffi.a"
        -headers "$HEADERS_DIR"
    )
fi

XCFRAMEWORK_PATH="$OUT_FRAMEWORK_DIR/PhotoFFI.xcframework"
rm -rf "$XCFRAMEWORK_PATH"

echo "==> Packaging $XCFRAMEWORK_PATH..."
xcodebuild -create-xcframework "${XCFRAMEWORK_ARGS[@]}" -output "$XCFRAMEWORK_PATH"

echo ""
echo "Done!"
echo "  Swift bindings: $OUT_SWIFT_DIR/PhotoFFI.swift"
echo "  XCFramework:    $XCFRAMEWORK_PATH"
