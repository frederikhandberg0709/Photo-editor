#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

PROFILE="debug"
CARGO_PROFILE_FLAG=""
BINDINGS_ONLY=0
ANDROID_API="${ANDROID_API:-26}"

for arg in "$@"; do
    case "$arg" in
        --release)
            PROFILE="release"
            CARGO_PROFILE_FLAG="--release"
            ;;
        --bindings-only)
            BINDINGS_ONLY=1
            ;;
        -h|--help)
            echo "Usage: $0 [--release] [--bindings-only]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

OUT_KOTLIN_DIR="$REPO_ROOT/apps/android/app/src/main/java"
OUT_JNILIBS_DIR="$REPO_ROOT/apps/android/app/src/main/jniLibs"

mkdir -p "$OUT_KOTLIN_DIR" "$OUT_JNILIBS_DIR"
cd "$REPO_ROOT"

echo "==> Building host photo-ffi for UniFFI metadata extraction..."
cargo build -p photo-ffi --lib

HOST_LIB="$REPO_ROOT/target/debug/libphoto_ffi.dylib"
if [ ! -f "$HOST_LIB" ]; then
    HOST_LIB="$REPO_ROOT/target/debug/libphoto_ffi.so"
fi

echo "==> Generating Kotlin bindings via uniffi-bindgen..."
cargo run -p photo-ffi --features bindgen-cli --bin uniffi-bindgen -- \
    generate \
    --library "$HOST_LIB" \
    --language kotlin \
    --out-dir "$OUT_KOTLIN_DIR"

if [ "$BINDINGS_ONLY" -eq 0 ]; then
    if ! command -v cargo-ndk >/dev/null 2>&1; then
        echo "Error: cargo-ndk not found (pass --bindings-only to skip Android .so compilation)." >&2
        echo "Install with: cargo install cargo-ndk" >&2
        echo "And add targets: rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android" >&2
        exit 1
    fi

    if [ -z "${ANDROID_NDK_HOME:-}" ]; then
        for candidate in /opt/homebrew/share/android-ndk /usr/local/share/android-ndk; do
            if [ -d "$candidate" ]; then
                export ANDROID_NDK_HOME="$candidate"
                break
            fi
        done
    fi

    echo "==> Building Android JNI libraries via cargo-ndk ($PROFILE, API $ANDROID_API)..."
    cargo ndk \
        -t arm64-v8a \
        -t armeabi-v7a \
        -t x86_64 \
        --platform "$ANDROID_API" \
        -o "$OUT_JNILIBS_DIR" \
        build -p photo-ffi --lib $CARGO_PROFILE_FLAG
fi

echo ""
echo "Done!"
echo "  Kotlin bindings: $OUT_KOTLIN_DIR/org/photoeditor/ffi/"
if [ "$BINDINGS_ONLY" -eq 0 ]; then
    echo "  JNI libraries:   $OUT_JNILIBS_DIR/"
fi
