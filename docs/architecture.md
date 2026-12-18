# Repository Architecture & Folder Structure

Photo-editor shares a single pure-Rust core across strictly separated native frontend applications, following the same workspace structure used in `HappyNotes` and `MusicPlayer`:

```text
Photo-editor/
├── Cargo.toml                     # Rust workspace: crates/* + apps/desktop
├── crates/
│   ├── photo-core/                # Pure-Rust core: projects, edits, layers, tabs, RAW/JPEG, IPTC, export
│   ├── photo-ffi/                 # UniFFI facade generating Swift & Kotlin bindings
│   └── photo-detect/              # (planned, Backend M9) Pure-Rust detection pre/post-processing
├── apps/
│   ├── desktop/                   # Qt 6 / QML desktop app (macOS, Windows, Linux) via cxx-qt
│   │   ├── qml/                   # Desktop QML UI
│   │   └── src/                   # Thin cxx-qt bridge over photo_core::AppController
│   ├── ios/                       # Universal native iOS/iPadOS UIKit app (Xcode project)
│   │   ├── Config/                # Base.xcconfig + gitignored Local.xcconfig
│   │   ├── Resources/             # Info.plist, Assets.xcassets
│   │   ├── PhotoEditor.xcodeproj
│   │   ├── Sources/
│   │   │   ├── Generated/         # Auto-generated UniFFI PhotoFFI.swift
│   │   │   ├── App/               # AppDelegate, SceneDelegate, root navigation
│   │   │   ├── Store/             # PhotoStore (owns PhotoController, FFI dispatch)
│   │   │   └── UI/                # Pure UIKit views, Metal/CI canvas, Liquid Glass chrome
│   │   ├── Tests/                 # XCTest unit tests
│   │   └── Frameworks/            # Gitignored PhotoFFI.xcframework
│   └── android/                   # Native Android Jetpack Compose (Material 3) app
│       ├── app/src/main/java/org/photoeditor/
│       │   ├── ffi/               # Auto-generated UniFFI photo_ffi.kt
│       │   └── ui/                # Jetpack Compose Material 3 screens
│       └── app/src/main/jniLibs/  # Gitignored libphoto_ffi.so per ABI
├── tools/
│   └── plate-model/               # (planned, Backend M9) Local-only plate model training & export
├── scripts/
│   ├── build-ffi-apple.sh         # Builds PhotoFFI.xcframework + Swift bindings (--with-macos ready)
│   └── build-ffi-android.sh       # Builds Android .so libs + Kotlin bindings
└── docs/
    ├── about.md                   # Product overview & feature list
    ├── AGENT.md                   # Agent & contributor rules
    ├── DESIGN.md                  # Visual & interaction design guide (Liquid Glass, tabs, ENG UX)
    ├── architecture.md            # This document
    ├── backend-milestones.md      # Rust backend milestone plan
    ├── license-plate-detection.md # Trained plate model & shared detection pipeline design
    └── ios-app-milestones.md      # iOS/iPadOS UIKit + Apple Neural Engine milestone plan
```

## Ownership Boundaries

| Layer | Owner | Responsibilities |
| --- | --- | --- |
| Domain model, non-destructive edit state, undo/redo | `crates/photo-core` | Projects, photo catalog, selects/flags, multi-photo tabs, general layer stack (source photo adjustments, blur regions, placed image overlays), crop & straighten geometry, IPTC caption/byline/credit metadata, newsroom export presets, project bundle serialization, and deterministic full-resolution image rendering/export. Zero UI toolkit dependencies. |
| Shared detection pipeline (planned, Backend M9) | `crates/photo-detect` | Model manifest, tiling, tensor preprocessing, output decoding, merge / NMS for trained detectors. Pure Rust, no ML runtime; inference is delegated to a `PlatformTensorRunner`. See [license-plate-detection.md](license-plate-detection.md). |
| Cross-language FFI contract | `crates/photo-ffi` | Thin UniFFI facade exposing `PhotoController`, session handles, strongly-typed DTOs, and platform callback traits (such as on-device AI object detection). Zero business logic. |
| Desktop shell | `apps/desktop` | Qt 6 / QML desktop UI (`cxx-qt`) for macOS, Windows, and Linux. Contains no iOS or Android code. |
| iOS & iPadOS shell | `apps/ios` | Universal pure-UIKit app (no SwiftUI) backed by `PhotoFFI.xcframework`. Owns touch/Pencil/trackpad gestures, Metal / Core Image interactive viewport rendering, Liquid Glass chrome, security-scoped file access (SD cards, USB drives, Files), and **Apple Neural Engine** object detection via Vision / Core ML. |
| Android shell | `apps/android` | Jetpack Compose (Material 3) app backed by `libphoto_ffi.so`, Storage Access Framework (SAF) import/export, and platform GPU/ML acceleration hooks. |
| Future macOS AppKit shell *(optional)* | `apps/macos` *(planned/optional)* | If we later add a native macOS AppKit frontend, it will consume the same `PhotoFFI.xcframework` (built via `./scripts/build-ffi-apple.sh --with-macos`) and share the Liquid Glass design language defined in [DESIGN.md](DESIGN.md). |

## Platform Acceleration & Determinism Contract

Interactive photo editing demands 60–120 fps responsiveness on mobile hardware while editorial newsroom delivery demands identical exported pixels across tablets and computers:

1. **Single source of truth for edit parameters:** Every adjustment (crop rect, straighten angle, exposure/contrast/highlights/shadows/white balance, blur region normalized geometry/radius/intensity, placed image normalized transform/opacity, visibility, z-order) is stored in `photo-core` using normalized image coordinates (`0.0..=1.0`) and documented mathematical formulas.
2. **Hardware-accelerated live preview:** Frontends (Metal / Core Image on iOS/iPadOS; Qt RHI / shaders on desktop; RenderEffect / Vulkan on Android) may render real-time interactive previews using the exact parameter model from `photo-core`, matched against golden reference images produced by `photo-core`'s CPU export pipeline.
3. **Authoritative export in Rust:** Single and batch JPEG export—including layer compositing, target dimensions, JPEG quality, color-profile handling, and IPTC metadata embedding—runs in `photo-core` so a project started on an iPad exports identically on macOS, Windows, or Linux.
4. **Native AI detection via platform providers:** On iOS/iPadOS (and future AppKit macOS), face and license-plate detection runs natively on the **Apple Neural Engine** (Vision / Core ML) and reports normalized bounding boxes + confidence + class labels into `photo-core` (or through a UniFFI callback / command). `photo-core` owns detection caching, multi-selection state, and converting selected detections into editable blur layers. For trained detectors (license plates from Backend Milestone 9), only inference is native: `photo-detect` prepares input tensors and decodes outputs in Rust, the platform runs the model (Core ML on the ANE on Apple platforms, ONNX Runtime from Rust on Desktop & Android) — see [license-plate-detection.md](license-plate-detection.md).

## Common Build Commands

```bash
# Run all Rust core, FFI, and desktop tests
cargo test --workspace

# Run desktop app (Qt 6 / QML)
cargo run -p photo-desktop

# Rebuild Apple XCFramework + Swift bindings for iOS/iPadOS
./scripts/build-ffi-apple.sh

# Rebuild Apple XCFramework including macOS slice (for future AppKit target)
./scripts/build-ffi-apple.sh --with-macos

# Rebuild Kotlin bindings + Android JNI libraries
./scripts/build-ffi-android.sh
```
