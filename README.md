# Photo-editor

A clean, fast, non-destructive photo editing application for electronic news gathering (ENG) photographers working on deadline across desktop (macOS, Windows, Linux) and mobile (iOS/iPadOS and Android).

See [docs/about.md](docs/about.md) for the product overview and feature specification.

## Architecture at a Glance

Photo-editor shares a single pure-Rust backend across strictly separated native frontends:

- **`crates/photo-core`**: Pure-Rust domain model, non-destructive edit graph, layer stack, RAW/JPEG image pipeline, IPTC metadata embedding, project package serialization, newsroom JPEG export presets, multi-photo tab/session management, and AI detection contracts.
- **`crates/photo-ffi`**: UniFFI facade generating Swift (`PhotoFFI`) and Kotlin (`org.photoeditor.ffi`) bindings.
- **`apps/desktop`**: Cross-platform Qt 6 / QML desktop shell (`cxx-qt`) for macOS, Windows, and Linux. *(A native AppKit macOS shell may also be added in the future using the same `PhotoFFI` XCFramework with `--with-macos`.)*
- **`apps/ios`**: Universal pure-UIKit iOS/iPadOS app (no SwiftUI) backed by `PhotoFFI.xcframework`, Metal/Core Image GPU rendering, and the Apple Neural Engine (Vision / Core ML) for on-device face and license-plate detection.
- **`apps/android`**: Native Android Jetpack Compose (Material 3) app backed by `libphoto_ffi.so`.

## Documentation

- [Product Overview & Features](docs/about.md)
- [Architecture & Ownership Boundaries](docs/architecture.md)
- [Agent & Contributor Guidelines](docs/AGENT.md)
- [UI Design Guide (Liquid Glass & Multi-Platform)](docs/DESIGN.md)
- [Rust Backend Milestones](docs/backend-milestones.md)
- [iOS & iPadOS App Milestones](docs/ios-app-milestones.md)

## Quick Start

### 1. Rust core & FFI tests

```bash
cargo test --workspace
```

### 2. Desktop app (Qt 6 / QML via `cxx-qt`)

Requires Qt 6 (`qtbase`, `qtdeclarative`, `qtshadertools`) and CMake on your `PATH`.

```bash
cargo run -p photo-desktop
```

### 3. iOS & iPadOS app (UIKit + Xcode)

Requires Xcode and the Rust iOS targets (`rustup target add aarch64-apple-ios aarch64-apple-ios-sim`).

```bash
# Build Swift bindings + PhotoFFI.xcframework (simulator + device)
./scripts/build-ffi-apple.sh

# Open in Xcode (Xcode also runs build-ffi-apple.sh automatically per active SDK)
open apps/ios/PhotoEditor.xcodeproj
```

To install on a physical iPhone or iPad with a free Apple Personal Team, copy `apps/ios/Config/Local.xcconfig.example` to `apps/ios/Config/Local.xcconfig` and fill in your Team ID and unique bundle identifier.

### 4. Android app (Jetpack Compose)

Requires Android SDK, Android NDK, `cargo-ndk`, and Android Rust targets (`aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`).

```bash
# Build Kotlin bindings + Android JNI .so libraries
./scripts/build-ffi-android.sh

# Build debug APK
cd apps/android && ./gradlew assembleDebug
```
