# Photo-editor Agent & Contributor Guidance

Read these before writing code:
- **Product scope:** [about.md](about.md)
- **Visual & interaction design:** [DESIGN.md](DESIGN.md)
- **Architecture & boundaries:** [architecture.md](architecture.md)
- **Roadmaps:** [backend-milestones.md](backend-milestones.md) and [ios-app-milestones.md](ios-app-milestones.md)
- **Plate detection model & pipeline:** [license-plate-detection.md](license-plate-detection.md) (all training data and runs stay local; archive photos are never committed)

## Execution Order & Focus

1. **Rust backend first (`crates/photo-core` + `crates/photo-ffi`):** Keep all domain models, non-destructive edit state, layer stacks, tab state, IPTC metadata, project packaging, and JPEG export headless-testable via `cargo test` without any UI runtime.
2. **iOS / iPadOS second (`apps/ios`):** Pure **UIKit** (no SwiftUI) for deterministic 120 Hz scroll/zoom/gesture performance and full control over Metal/Core Image rendering and Liquid Glass chrome. Use the native **Apple Neural Engine** (Vision / Core ML) for face and license-plate detection.
3. **Desktop & Android shells:** Keep `apps/desktop` (Qt 6 / QML via `cxx-qt`) and `apps/android` (Jetpack Compose) compiling cleanly from day one, then layer feature parity once the backend and Apple targets stabilize. A native AppKit macOS app may be added later using the same `PhotoFFI` XCFramework.

## Ground Rules

- **No business logic in frontends.** Edit math, layer ordering, undo/redo history, tab state, project packaging, IPTC serialization, and export presets live in `photo-core`. Frontends translate user input into FFI/bridge calls and render the returned state.
- **Original photos are sacred.** Never modify or overwrite imported source RAW/JPEG files. All edits are non-destructive sidecar/project state.
- **UIKit only on iOS/iPadOS.** Do not introduce SwiftUI views or `UIHostingController`.
- **Clean, minimalistic, photo-first UI.** Follow [DESIGN.md](DESIGN.md). On iOS/iPadOS (and future AppKit macOS), use native Liquid Glass materials (`UIGlassEffect` / `UIGlassContainerEffect`; the minimum is iOS / iPadOS 27, with opaque high-contrast surfaces under Reduce Transparency) for floating chrome, toolbars, tabs, and collapsible inspectors—never obstruct or color-tint the photo canvas itself.
- **Multi-file editing via tabs.** Users must be able to keep multiple photos open in tabs and switch between them instantaneously without losing zoom level, active tool, or selection state.
- **Backward compatibility:** Not required before the 1.0 release. Keep schemas clean and versioned (`schema_version`) from the start so cross-platform project sharing stays predictable.
- **Verification per change:**
  - Any Rust change must pass `cargo test --workspace`.
  - Any FFI change must regenerate bindings cleanly (`./scripts/build-ffi-apple.sh --sim-only` and `./scripts/build-ffi-android.sh --bindings-only`) and keep platform shells building.
  - Any iOS change must build for the iOS Simulator via `xcodebuild` and pass `PhotoEditorTests`.
