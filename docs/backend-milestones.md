# Rust Backend Milestones

The Rust backend (`crates/photo-core` and `crates/photo-ffi`) is built **first**, before feature work on the UI shells begins. Every backend capability must be deterministic and headless-testable via `cargo test` without requiring UIKit, Qt, or Android runtimes.

See [about.md](about.md) for the full feature specification and [architecture.md](architecture.md) for repository boundaries.

---

## Ground Rules

- **Non-destructive by design:** Imported source photos (RAW and JPEG) are never modified. All edits live in versioned project metadata (`schema_version`) and asset references.
- **Normalized coordinate space:** Crop rectangles, blur regions, AI detection boxes, and placed-image transforms use normalized coordinates (`0.0..=1.0`) relative to the oriented source photo so edits transfer cleanly between iPad, iPhone, macOS, Windows, and Linux regardless of screen scale or preview resolution.
- **Single authoritative export renderer:** While frontends may use GPU shaders (Metal/Core Image on Apple, Qt RHI on desktop) for 120 Hz live preview, `photo-core` owns the canonical pixel pipeline and JPEG+IPTC export so identical projects export identically on every platform.
- **Zero UI dependencies in `photo-core`:** No UIKit, AppKit, Qt, or Android code. Platform capabilities (e.g., Apple Neural Engine object detection, OS trash/file pickers) cross the boundary via small trait/FFI hooks.

---

## Status at a Glance

Legend: ✅ implemented · 🟡 in progress · ⬜ not started

| # | Milestone | Status | Summary |
| --- | --- | --- | --- |
| 0 | Workspace & FFI Scaffold | ✅ | `photo-core`, `photo-ffi` (UniFFI), Apple/Android FFI scripts, runnable platform shells |
| 1 | Project Store, Catalog, Review & Tabs | ✅ | Project CRUD, photo import indexing, All/Selects filtering, multi-photo tab state |
| 2 | Non-Destructive Edit Graph, Layer Stack & Undo | ✅ | Source adjustments, Crop/Straighten, Blur regions, Placed images, layer reorder/visibility, transactional undo/redo |
| 3 | RAW & JPEG Decoding, Proxy & Thumbnail Pipeline | ✅ | Fast EXIF orientation, JPEG + RAW decoding, disk/memory thumbnail & preview proxy cache |
| 4 | Authoritative Rendering & Blur/Overlay Compositing | ✅ | Deterministic light/color math, crop/straighten resampling, rounded blur regions with configurable radius/intensity, PNG logo alpha compositing |
| 5 | IPTC Metadata & Newsroom JPEG Export | ✅ | Caption, byline, credit editing; IPTC/XMP embedding in exported JPEGs; newsroom presets; single & batch export with progress/cancellation |
| 6 | Cross-Platform Project Sharing & Portable Bundles | ✅ | Self-contained `.photoproject` package export/import carrying source photos, placed assets, layer stacks, selects, and captions |
| 7 | AI Detection Contract & Batch Blur Workflows | ✅ | Normalized detection model (faces, license plates), caching per photo, multi-select -> blur layer generation with shared radius/intensity |
| 8 | FFI Hardening, Performance & Concurrency | ✅ | Non-blocking background job queue (import, thumbnailing, export, packaging), lock contention audit, typed FFI errors, corrupt-file resilience, cross-platform CI & binding drift checks |
| 9 | Shared Detection Pipeline & Trained License-Plate Model | ⬜ | Pure-Rust `photo-detect` pre/post-processing, `PlatformTensorRunner` FFI contract, `ort` runner for Desktop & Android, locally trained plate model (ONNX + Core ML) |

---

## Milestone Details

### Milestone 0 — Workspace & FFI Scaffold (✅ Done)

**Deliverables**
- Cargo workspace (`Cargo.toml`) with `crates/photo-core`, `crates/photo-ffi`, and `apps/desktop`.
- Core domain model skeleton (`ProjectSummary`, `PhotoItem`, `TabState`, `Layer`, `PhotoAdjustments`, `IptcMetadata`, `ExportPreset`, `DetectedObject`) and `AppController` baseline in `photo-core`.
- UniFFI facade (`PhotoController`) in `photo-ffi` generating Swift (`PhotoFFI.swift` + `PhotoFFI.xcframework`) and Kotlin (`photo_ffi.kt` + `libphoto_ffi.so`).
- `scripts/build-ffi-apple.sh` (supporting `--sim-only`, `--device-only`, `--with-macos`, `--release`) and `scripts/build-ffi-android.sh`.

**Exit Criteria**
- `cargo test --workspace` passes cleanly.
- `./scripts/build-ffi-apple.sh --sim-only` and `./scripts/build-ffi-android.sh` generate bindings and binaries without error.

---

### Milestone 1 — Project Store, Catalog, Review & Multi-Photo Tabs (✅ Done)

**Deliverables**
- **Project persistence:** Create, open, rename, list recent projects (cover photo reference, photo count, select count, last edited timestamp), and delete projects stored cleanly on disk (SQLite or atomic JSON manifest + project directory).
- **Photo catalog & import:** Register imported RAW/JPEG files without copying or altering originals unless importing into a managed project bundle; track file hash/size, capture timestamp, EXIF dimensions, format (`RAW`/`JPEG`), and missing-file status.
- **Review & Selects:** Query photos filtered by `All` vs `Selects`, toggle `is_flagged` on single or multiple photos, and preserve last-viewed photo ID so Review and Edit share selection seamlessly.
- **Tab management:** Open, activate, reorder, close, and restore multiple open photo tabs per project. Each tab tracks `tab_id`, `photo_id`, `is_dirty`, and lightweight view metadata (e.g., last active tool) so users can edit multiple images side-by-side in tabs across sessions.
- **Revision counters:** Monotonic revision counters (`projects`, `catalog`, `tabs`, `active_photo`, `export_presets`) exposed through `photo-ffi` so frontends refresh only what changed.

**Exit Criteria**
- Creating a project, importing 500 fixture photos, flagging selects, opening 10 tabs, reordering/closing tabs, and reopening the project round-trips 100% in headless Rust tests.
- Zero original source files are modified during import or metadata updates.

---

### Milestone 2 — Non-Destructive Edit Graph, Layer Stack & Undo/Redo (✅ Done)

**Deliverables**
- **General Layer Stack per photo:**
  - Bottom `SourcePhoto` layer holding:
    - `CropAndStraighten`: normalized crop rectangle, straighten angle (`-45°..=+45°`), 90° rotation steps, optional aspect ratio lock.
    - `LightAndColor`: `exposure` (EV), `contrast`, `highlights`, `shadows`, `temperature` (Kelvin/normalized), `tint`.
  - Ordered overlay layers above the source photo:
    - `BlurRegion`: `id`, `name`, `visible`, normalized rect/shape, `border_radius` (`0.0..=1.0`, from sharp rectangle to pill/ellipse), `intensity` (`0.0..=1.0`), `rotation_deg`, optional `source_detection_id`.
    - `PlacedImage`: `id`, `name`, `visible`, asset reference (e.g., transparent PNG logo), normalized center/size, `aspect_locked` (default `true`), `rotation_deg`, `opacity` (`0.0..=1.0`).
- **Layer operations:** Add, rename, reorder (z-index), toggle visibility, update geometry/parameters, duplicate, and delete overlay layers.
- **Edit transactions & Undo/Redo:** Per-photo undo/redo stack with gesture coalescing (`begin_gesture` / `update_gesture` / `commit_gesture`) so dragging a slider or resizing a blur handle produces **one** undo entry. Reset-to-original action (also undoable).
- **Before/After snapshot support:** Instant read-only view of unedited source state vs. current layer stack without mutating history.

**Exit Criteria**
- Headless unit tests verify every layer operation, aspect-ratio-preserving resize, gesture coalescing, undo/redo branching, and JSON round-trip serialization.
- Schema includes explicit `schema_version` and validates clamped bounds on all numeric parameters.

---

### Milestone 3 — RAW & JPEG Decoding, Proxy & Thumbnail Pipeline (✅ Done)

**Deliverables**
- **Image decoder abstraction:**
  - Fast JPEG decoding with EXIF orientation normalization and ICC color-profile extraction.
  - Camera RAW decoding (DNG, CR2/CR3, NEF, ARW, RAF, ORF, RW2 — using embedded full-size/preview JPEG for rapid Review culling and full linear demosaicing for Edit/Export, using crates such as `rawler` / `image` / `zune-jpeg` evaluated for speed and iOS static-link compatibility).
- **Multi-tier disk & memory cache:**
  - Grid thumbnails (e.g., `320 px` long edge) for instant Review scrolling.
  - Interactive editing proxy (e.g., `2048 px` long edge) for responsive editing and AI detection input.
  - Cache eviction budget so mobile storage stays bounded.
- **Background decode worker:** Prioritized queue (visible thumbnails & active tab first) with cancellation when the user scrolls or switches tabs.

**Exit Criteria**
- Decoding fixtures covering baseline/progressive JPEG, EXIF-rotated photos, and sample RAW files (DNG + major camera RAWs) produces correctly oriented RGB/RGBA buffers with accurate dimensions.
- Generating thumbnails for 200 photos runs off the caller thread and respects cancellation.

---

### Milestone 4 — Authoritative Rendering & Layer Compositing Engine (✅ Done)

**Deliverables**
- **Canonical Light & Color pipeline:** Deterministic floating-point tone & color math for Exposure (EV stops), Contrast, Highlights recovery, Shadows lift, and White Balance (Temperature + Tint) with documented formulas so Apple Metal/Core Image live shaders match the Rust export output.
- **Crop & Straighten geometry:** Exact rotated-crop transform with high-quality resampling (Lanczos3 / Catmull-Rom) and automatic safe-bounds clamping so straightening never exposes empty black triangles.
- **Blur Region renderer:** High-quality Gaussian / separable blur masked to each visible `BlurRegion` with smooth `border_radius` SDF masking and configurable `intensity`.
- **Placed Image compositor:** Premultiplied alpha compositing of rotated/scaled PNG/JPEG overlays (logos, watermarks) honoring z-order, `visible`, and `opacity`.
- **Golden reference test suite:** Deterministic checksum / PSNR comparison tests verifying every adjustment, blur mask, and placed-logo combination.

**Exit Criteria**
- Full-resolution render of a 24 MP photo with crop, light/color adjustments, 5 blur regions, and 1 transparent PNG logo completes cleanly within memory targets and matches golden fixture snapshots.
- Exported render math is documented in `crates/photo-core` so iOS Metal/CI shader parity can be verified automatically (mean delta-E / PSNR threshold).

---

### Milestone 5 — IPTC Metadata & Newsroom JPEG Export (✅ Done)

**Deliverables**
- **IPTC metadata model per photo:** `caption` (Description / Abstract), `byline` (Creator), `credit` (Credit Line), plus optional headline/city/country/keywords extension fields. Support batch-applying byline/credit across selected photos.
- **IPTC / XMP / EXIF writer:** Embed UTF-8 IPTC IIM (APP13 Photoshop IRB) and synchronized XMP (`dc:description`, `dc:creator`, `photoshop:Credit`) into exported JPEGs while preserving camera EXIF capture date/model/lens (stripping or normalizing orientation tag after pixel rotation).
- **Newsroom Export Presets:** Built-in editable presets (e.g., *Wire Standard 2048px / Q85*, *Fast Field 1600px / Q80*, *Full Resolution / Q92*) + user custom presets persisted across restarts.
- **Single & Batch Export engine:** Resize to target max long-edge (never upscale unless requested), encode JPEG at preset quality, embed IPTC metadata, write atomically to destination, emit per-photo progress events, and support clean cancellation.

**Exit Criteria**
- Exported JPEGs pass round-trip verification with standard IPTC/XMP readers (including Unicode / accented journalist names and multi-line captions).
- Batch exporting 25 photos reports accurate progress, handles filename collisions safely, and leaves partial files cleaned up on cancellation.

Export pipeline, IIM/XMP/EXIF field mapping, collision policies, and cancellation semantics are documented in `crates/photo-core/EXPORT_METADATA.md`.

---

### Milestone 6 — Cross-Platform Project Sharing & Portable Bundles (✅ Done)

**Deliverables**
- **Portable project package format (`.photoproject` directory or `.photoproject.zip` archive):**
  - `manifest.json` (`schema_version`, project metadata, photo catalog, selects, open tabs, layer stacks, IPTC captions, export preset overrides).
  - `sources/` containing immutable copies (or hardlinks/verified references during staging) of the project's original RAW/JPEG files.
  - `assets/` containing placed overlay images (e.g., transparent PNG station logos) deduplicated by content hash.
- **Export & Import package commands:** Package a project for AirDrop/Files/USB handoff from iPad to macOS/Windows/Linux, and import a received package on any platform with integrity checks (SHA-256 verification, path-traversal protection).

**Exit Criteria**
- A project with RAW/JPEG photos, selects, crop/color edits, multiple blur regions, a placed PNG logo, and IPTC captions exports to a portable bundle and imports cleanly into a fresh workspace with zero lost edits or broken asset links.
- Security tests reject malicious archive paths (`../`) and report corrupt/missing source files gracefully.

Portable bundle layout, manifest schema, SHA-256 integrity checks, and security guarantees are documented in `crates/photo-core/PROJECT_PACKAGE.md`.

---

### Milestone 7 — AI Detection Contract & Multi-Select Blur Workflows (✅ Done)

**Deliverables**
- **Platform-agnostic AI detection model in `photo-core`:**
  - `DetectedObject`: `id`, `kind` (`Face`, `LicensePlate`, `Custom(String)`), normalized `bounding_box`, `confidence` (`0.0..=1.0`), `detector_id`.
  - Detection cache per photo (keyed by photo content hash + detector version) so returning to a photo or switching tabs doesn't re-run inference unnecessarily.
- **Platform detector callback / ingestion API in `photo-ffi`:**
  - Frontends run native hardware-accelerated detectors (e.g., **Apple Neural Engine** via Vision / Core ML on iOS/iPadOS & macOS; ONNX/NNAPI on Android; ONNX/CoreML/DirectML on Desktop) on the oriented proxy image and submit detected boxes to `photo-core`.
- **Multi-select to Blur Layer workflow:**
  - Toggle selection on multiple detected objects (`select_all_by_kind`, `toggle_detection_selection`, `clear_selection`).
  - `create_blur_layers_from_selection(border_radius, intensity, padding)` creates editable `BlurRegion` layers in a single undoable transaction, optionally linking each layer to its `source_detection_id` so duplicates are avoided.

**Exit Criteria**
- Submitting mock face & license-plate detections through `photo-ffi`, multi-selecting a subset, and applying blur creates accurately positioned `BlurRegion` layers with the chosen border radius and intensity in a single undo step.
- Detections remain aligned when source photo crop/straighten transforms are applied.

Detection schema, cache keying, callback/ingestion APIs, and crop/straighten projection math are documented in `crates/photo-core/AI_DETECTION.md`.

---

### Milestone 8 — FFI Hardening, Concurrency & Release Readiness (✅ Done)

**Deliverables**
- **Fine-grained locking & async job separation:** Ensure heavy background operations (RAW decoding, thumbnail generation, batch JPEG export, bundle zipping) never block interactive main-thread edit/tab/undo calls across `photo-ffi`.
- **Typed error propagation:** Every FFI error maps cleanly to actionable user-facing error variants (missing source file, unsupported RAW, disk full, invalid preset, corrupt package).
- **Corrupt-file & stress testing:** Fuzz/fixture tests for truncated JPEGs, malformed EXIF/IPTC, zero-byte files, missing overlay assets, and 1,000-photo projects.
- **Cross-platform CI readiness:** Reproducible `cargo test --workspace`, `clippy`, and FFI binding drift check.

**Exit Criteria**
- Stress benchmark confirms interactive edit mutations remain `< 2 ms` even while a 50-photo batch export runs concurrently.
- Zero panics across corrupt-file test suite.

Lock hierarchy, coalescing background persistence, background job engines, typed error taxonomy, and CI/drift verification are documented in `crates/photo-core/CONCURRENCY_AND_HARDENING.md`.

---

### Milestone 9 — Shared Detection Pipeline & Trained License-Plate Model

**Dependency:** Milestone 7. Full design: [license-plate-detection.md](license-plate-detection.md).

The iOS text-recognizer fallback misses plates it cannot read (night and flash photos, blur, angles, distance, occlusion). This milestone replaces it with a trained plate detector whose pre- and post-processing is shared Rust, while each platform runs inference on its fastest hardware (Apple Neural Engine via Core ML on Apple platforms). Archive photos, labels and training runs stay on the local machine throughout.

**Deliverables**
- **A. Model spike with an ANE gate:** export pretrained RF-DETR, D-FINE and YOLOX (all Apache-2.0) candidates to ONNX + Core ML, check Neural Engine residency in Xcode's Core ML performance report on a physical iPhone, and measure latency for a full-frame pass and a tile pass. Pick the model and the default tile policy.
- **B. Local training pipeline (`tools/plate-model/`):**
  - B1. `uv`-managed Python 3.12 environment (PyTorch on MPS), telemetry and remote logging disabled; all data under `PLATE_DATA_DIR` (default `~/PlateDetection/`), never in the repository.
  - B2. Open Images V7 *Vehicle registration plate* base set, plus 300–1,000 archive photos weighted towards hard cases and plate-free negatives, labelled in a locally running Label Studio with pre-labels.
  - B3. Event-level train / validation / held-out archive test splits; fine-tuning with night, blur, glare, JPEG and scale augmentation.
  - B4. Export `LicensePlateDetector.onnx`, `LicensePlateDetector.mlpackage` (ML Program, `f16`, raw outputs) and `LicensePlateDetector.manifest.json` from the same weights, with an automated ONNX ↔ Core ML ↔ PyTorch parity check. Decide weight storage (Git LFS vs. local copy step).
- **C. `crates/photo-detect` (pure Rust, no ML runtime):** manifest parsing, pass planning (full frame + overlapping tiles), letterbox preprocessing to `f32`/`f16` NCHW, `detr` and `yolox` output decoding, cross-pass merge + class-aware NMS, conversion to normalized top-left `DetectedObject`s.
- **D. `photo-ffi` contract:** `TensorDto`, the `PlatformTensorRunner` callback interface and `run_tensor_detector(photo_id, manifest_json, runner, force_rerun)`, which shares `run_object_detector`'s caching and lock-free execution. Detector signature `plate.<model>` / `<model version>.<pipeline version>`. `PlatformObjectDetector` stays for box-returning detectors.
- **E. `ort` runner (`photo-ffi` feature `onnx`):** `OrtTensorRunner` with DirectML on Windows, CPU on Linux, NNAPI / XNNPACK on Android; enabled in the Desktop and Android builds, never linked on iOS.

**Exit Criteria**
- On the held-out archive test set: plate **recall ≥ 95 %** at IoU 0.5 with **precision ≥ 80 %**, reported per difficulty tag (night, distant, angled, occluded). The night accident photo that motivated this milestone (`DY 14205`) is detected.
- Core ML (ANE) and `ort` (CPU) results on the archive test set agree: matched boxes IoU ≥ 0.95, score Δ ≤ 0.03, and the same detections above threshold.
- `cargo test --workspace` decodes stored golden output tensors to the stored boxes without any ML runtime; `cargo test -p photo-ffi --features onnx` runs the ONNX model on synthetic plates.
- No archive photo, label or training output is tracked by git, and the training environment makes no network calls during labelling, training or evaluation.
