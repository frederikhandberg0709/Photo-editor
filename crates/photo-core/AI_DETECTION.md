# AI Detection Contract & Multi-Select Blur Workflow (`photo-core`, Milestone 7)

`photo-core` remains 100% pure Rust with zero ML runtime or UI framework dependencies. Native
frontends execute hardware-accelerated on-device object detection (Apple Neural Engine via Vision
and Core ML on iOS/iPadOS/macOS; ONNX/NNAPI on Android; ONNX/CoreML/DirectML on Desktop) on the
oriented proxy image and feed normalized detections into `photo-core`.

Code: `src/detection.rs` (model, persistent content-hash cache, crop/straighten projection),
`src/controller/detection.rs` (controller APIs & batch blur transactions), and
`crates/photo-ffi/src/lib.rs` (`PlatformObjectDetector` UniFFI callback interface & ingestion API).

## 1. Coordinate & Detection Model

- **Oriented source space:** All ingested `DetectedObject` boxes use normalized top-left-origin
  coordinates (`0.0..=1.0` in `x`, `y`, `width`, `height`) relative to the EXIF-oriented source
  photo (matching `ImageTier::Proxy` and `ImageTier::Thumbnail`).
- **Object kinds (`DetectedObjectKind`):** `Face`, `LicensePlate`, and `Custom(String)`.
- **Detector identity (`DetectorSignature`):** `(detector_id, detector_version)` — e.g.
  `("apple.vision.face", "vn-rev3")` and `("apple.coreml.plate", "plate-v1")`. Multiple detectors
  coexist cleanly on the same photo; upgrading `detector_version` for a given `detector_id`
  atomically supersedes older cached results for that detector without touching other detectors.

## 2. Persistent Content-Hash Detection Cache (`DetectionCache`)

- Stored in memory and atomically persisted under `<data_dir>/cache/detections/<content_hash>.json`.
- Keyed by `(photo.content_hash, detector_id, detector_version)`.
- Supports **negative caching** (a 0-detection result is cached so returning to a landscape photo
  never re-runs inference).
- Because detections live in oriented source space, adjusting crop, 90° rotation, straighten,
  exposure, or layers never invalidates the detection cache.

## 3. Two Ingestion Paths over `photo-ffi`

1. **Direct Push / Ingestion:**
   - Call `has_cached_detections(photo_id, detector_id, detector_version)` before running inference.
   - Fetch the oriented proxy via `prepare_detection_proxy(photo_id)` (runs proxy decode outside
     the controller lock and returns both RGBA8 pixels and optional cached JPEG `disk_path`).
   - Submit boxes via `submit_detections(photo_id, detector_id, detector_version, detections)`.
2. **Callback Interface (`PlatformObjectDetector`):**
   - Implement `PlatformObjectDetector` in Swift or Kotlin and pass it to
     `run_object_detector(photo_id, detector, force_rerun)`.
   - `photo-core` checks the cache first; on a miss, proxy decoding and `detect_objects` run
     completely outside the `AppController` mutex so interactive edits never block.

## 4. Crop & Straighten Alignment

`projected_detections(photo_id)` projects every cached source-space detection through the photo's
current `SafeCropTransform` (`quarter_turns` + safe-clamped `crop` + `straighten_deg`):

- `canvas_bounds`: axis-aligned bounding box in cropped canvas space `[0.0, 1.0]^2` (`None` if
  completely outside the crop frame).
- `oriented_bounds` + `rotation_deg`: exact oriented rectangle matching `BlurRegionLayer`'s
  clockwise rotation sign convention (`rotation_deg = straighten_deg`), or clipped visible AABB
  when partially intersecting the crop edge.
- `is_visible_in_crop`, `is_selected`, and `linked_blur_layer_id` give frontends everything needed
  to draw crisp canvas indicators without duplicating geometry logic.

## 5. Multi-Select to Batch Blur Workflow

- Selection APIs: `toggle_detection_selection`, `set_detection_selection`,
  `select_all_detections`, `select_all_by_kind` (additive union over visible detections),
  `clear_detection_selection`, `selected_detection_ids`.
- `create_blur_layers_from_selection(photo_id, border_radius, intensity, padding)`:
  - Expands each selected detection by fractional `padding` (`0.0..=1.0`) in source space,
    projects it through the current `SafeCropTransform`, and creates editable `BlurRegion` layers
    in a **single undoable transaction** (`"Blur Detected Objects"`).
  - Links each layer's `source_detection_id` to prevent duplicate blur layers on repeated applies
    (or updates existing linked layers in-place via `BatchBlurOptions::update_existing_linked`).
- `realign_detection_blur_layers(photo_id, padding)` re-projects existing linked blur layers if
  the user adjusts crop or straighten after applying blur (also a single undoable transaction).

## 6. Verification

- Core & pixel-alignment tests: `cargo test -p photo-core --test milestone7`
- FFI callback & workflow tests: `cargo test -p photo-ffi ffi_milestone7`
