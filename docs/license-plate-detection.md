# License-Plate Detection: Trained Model & Shared Pipeline

Design for replacing the iOS text-recognizer plate fallback with a trained object detector whose
pre- and post-processing is shared Rust, while inference still runs on each platform's fastest
hardware (the **Apple Neural Engine** on iOS / iPadOS / macOS).

Roadmap entries: [Backend Milestone 9](backend-milestones.md#milestone-9--shared-detection-pipeline--trained-license-plate-model)
and [iOS Milestone 10](ios-app-milestones.md#milestone-10--core-ml-tensor-runner-for-the-trained-plate-model).

---

## 1. Why

iOS Milestone 7 shipped without a plate model (none with a redistribution-friendly license was
available), so plates come from Vision's text recognizer: short upper-case alphanumeric strings
with a digit (`detector_version` `vision-text-1`). It misses plates it cannot *read*, which are
the plates a newsroom still has to blur:

- **Night / flash photos.** On a typical accident photo (silver Peugeot, Danish plate `DY 14205`,
  lit by flash at night) the `.fast` recognizer returns **no text at all**; `.accurate` reads the
  plate with confidence 1.0. Switching levels fixes that photo, but not the class of problem.
- **Unreadable plates:** motion blur, steep angles, distance, dirt, glare, partial occlusion.
- **Plates without text-like proportions** (cropped, two-line plates, motorcycles).

A detector trained on plate *appearance* (shape, reflective border, EU band, position on a car)
finds these regardless of legibility.

## 2. Ground Rules

- **Everything stays local.** Archive photos, labels, training runs, checkpoints and evaluation
  reports never leave the machine: no cloud labelling (Roboflow, etc.), no cloud GPUs, no remote
  experiment trackers (W&B, Comet, MLflow servers), no telemetry. Library telemetry is switched off
  explicitly in the training environment. Downloading public data and pretrained weights is fine.
- **Archive photos are never committed.** They live outside the repository (default
  `~/PlateDetection/`, overridable with `PLATE_DATA_DIR`). Repo tests use synthetic plates and
  stored model output tensors only.
- **`photo-core` keeps zero ML runtime dependencies** (as in `crates/photo-core/AI_DETECTION.md`).
  The pure-Rust pipeline lives in a new crate; the ONNX Runtime binding is a separate,
  feature-gated crate that iOS never links.
- **Missing a plate is worse than a false positive.** The user deselects a wrong box with one tap,
  but an unblurred plate ships. Recall on our own photos is the headline metric.
- **Permissive licenses only** for model code and pretrained weights (Apache-2.0 / MIT / BSD).
  No AGPL (rules out Ultralytics YOLOv5/v8/v11).

## 3. Architecture

```
 Rust (shared: photo-core + photo-detect)
 ───────────────────────────────────────────────────────────────────────
   oriented proxy ─▶ plan passes (full frame + tiles) ─▶ preprocess
                                                             │ input tensors
                                                             ▼
                                             ┌── PlatformTensorRunner ──┐
                                             │ Apple: Swift MLModel,    │
                                             │   computeUnits = .all    │
                                             │   → Apple Neural Engine  │
                                             │ Desktop / Android:       │
                                             │   Rust ort (DirectML,    │
                                             │   CPU, NNAPI, XNNPACK)   │
                                             └────────────┬─────────────┘
                                                          │ raw output tensors
                                                          ▼
   detection cache ◀─ boxes ◀─ merge tiles / NMS ◀─ score filter ◀─ decode
```

### 3.1 What is shared (Rust)

New crate **`crates/photo-detect`**: pure Rust, no ML runtime, headless-testable.

| Stage | Responsibility |
| --- | --- |
| Manifest | Parses the model manifest (§4): input size, layout, normalization, output names, decode format, class labels, thresholds, model version. |
| Plan | Full-frame pass always; an overlapping tile grid when the proxy is large relative to the model input (small / distant plates). Tile count is bounded by the manifest's latency budget. |
| Preprocess | Resize + letterbox each pass from the oriented proxy (RGBA8 / RGB8), normalize, emit `f32` NCHW (or `f16` when the manifest asks). |
| Decode | `detr` format (boxes + logits per query, no NMS needed within a pass) and `yolox` format (grid decode + objectness). Selected by the manifest, so swapping models does not touch code. |
| Merge | Map each pass back to proxy coordinates, drop boxes cut by tile edges when a fuller copy exists, class-aware NMS across passes, minimum size / aspect sanity checks. |
| Output | `DetectedObject`s in `photo-core`'s normalized top-left space, with confidence and kind `LicensePlate`. |

`photo-ffi` gains (behind no feature) the tensor contract and the runner-driven entry point; the
`ort` runner is behind the `onnx` feature.

### 3.2 What each platform does

Only *run these tensors through the model*:

```rust
#[uniffi::export(callback_interface)]
pub trait PlatformTensorRunner: Send + Sync {
    /// Stable id of the backend, e.g. "coreml", "ort-directml" (logging & diagnostics only).
    fn backend_id(&self) -> String;
    /// Runs one inference. `inputs` / outputs are named per the model manifest.
    fn run(&self, inputs: Vec<TensorDto>) -> Result<Vec<TensorDto>, PhotoFfiError>;
}

pub struct TensorDto {
    pub name: String,
    pub shape: Vec<u32>,
    pub element_type: TensorElementTypeDto, // F32 | F16
    pub data: Vec<u8>,                       // little-endian, row-major
}
```

```rust
impl PhotoController {
    /// Cache check → proxy → photo-detect plan & preprocess → runner.run (per pass) →
    /// decode & merge → submit to the detection cache. Runs outside controller locks,
    /// like `run_object_detector`.
    pub fn run_tensor_detector(
        &self,
        photo_id: String,
        manifest_json: String,
        runner: Box<dyn PlatformTensorRunner>,
        force_rerun: bool,
    ) -> Result<DetectionRunReportDto, PhotoFfiError>;
}
```

- **Apple:** Swift loads `LicensePlateDetector.mlmodelc` (`MLModelConfiguration.computeUnits =
  .all`), wraps each input in an `MLMultiArray`, calls `prediction(from:)`, and hands the output
  arrays back. No Vision, no decoding in Swift. Roughly 50 lines.
- **Desktop & Android:** `photo-ffi`'s `onnx` feature provides an `OrtTensorRunner` in Rust
  (DirectML on Windows, CPU on Linux, Core ML EP or CPU on a future non-native macOS build,
  NNAPI / XNNPACK on Android), so those shells need no inference code at all.

The existing `PlatformObjectDetector` interface stays for detectors that return boxes directly
(Vision faces, the text fallback).

### 3.3 Detector identity & caching

- `detector_id`: `plate.<model-name>` (e.g. `plate.rfdetr-n`); `detector_version`:
  `<model version>.<pipeline version>` from the manifest and `photo-detect`. A new model or a
  changed pipeline supersedes cached results; per-backend numeric differences (ANE `f16` vs CPU
  `f32`) do not change the version.
- The text fallback keeps id `apple.plate` / version `vision-text-1` and runs only when no model is
  bundled. When a model is present, Detect mode shows the model's plates only.

## 4. Model Artifacts

One training run produces, from the same weights:

| File | Used by | Notes |
| --- | --- | --- |
| `LicensePlateDetector.onnx` | Desktop, Android, Rust golden tests | Canonical export. Opset pinned in the manifest. |
| `LicensePlateDetector.mlpackage` | iOS / iPadOS / macOS | `coremltools` ML Program, `f16` weights, **raw outputs** (no Core ML NMS pipeline), `MLMultiArray` inputs. Version metadata = model version. |
| `LicensePlateDetector.manifest.json` | All platforms | Input name / size / layout / normalization, output names and decode format, labels, score threshold, tile policy, model version, training-data card. |

The manifest is bundled next to each model (`apps/ios/Resources/Models` for iOS). How the weight
files reach the repository (Git LFS vs. a local build step that copies from `PLATE_DATA_DIR`) is
decided in step B4 below.

## 5. Model Choice

Candidates, all permissive:

| Model | License | For | Against |
| --- | --- | --- | --- |
| **RF-DETR** (nano / small) | Apache-2.0 | Strong small-object accuracy, easy fine-tuning, no NMS within a pass | Deformable attention may not run on the ANE (falls back to GPU / CPU) |
| **D-FINE** (n / s) | Apache-2.0 | Accurate, small | Same attention concern as RF-DETR |
| **YOLOX** (nano / tiny / s) | Apache-2.0 | Pure convolutions → maps fully onto the ANE; well-understood Core ML export | Older; needs NMS (done in Rust anyway) |

The choice is made by a **spike with an ANE gate** (step A), not up front: a model only qualifies
if Xcode's Core ML performance report shows it running (almost) entirely on the Neural Engine on
a physical iPhone and it meets the latency budget. Verify the exact license of the checkpoint
variant being downloaded at that time.

## 6. Training Pipeline (local)

Lives in `tools/plate-model/` (Python, managed with `uv`, Python 3.12, PyTorch on Apple Silicon
MPS). Scripts only; all data and outputs go to `PLATE_DATA_DIR`.

1. **Public data:** Open Images V7 *Vehicle registration plate* boxes (annotations CC BY 4.0) as
   the base training set.
2. **Archive data:** 300–1,000 of our own photos, weighted towards hard cases (night, flash glare,
   angled, distant, partially hidden, motorcycles, two-line plates) plus photos **without** plates
   (signage, jerseys, number boards) as negatives.
3. **Labelling:** Label Studio running locally (`localhost`, data on disk). Pre-labels from the
   current text fallback and later from model checkpoints; every box is checked by a person.
4. **Splits:** a held-out **archive test set** (never trained on, never used for threshold tuning)
   and a validation set for tuning. Split by event / shoot, not by photo, so near-duplicate frames
   don't leak.
5. **Fine-tune** from the pretrained checkpoint; augmentations for night, blur, glare, JPEG
   quality and scale.
6. **Export** ONNX + Core ML + manifest; **parity check** that both formats match the PyTorch
   model on the validation set (box IoU ≥ 0.98, score Δ ≤ 0.02).
7. **Report:** recall / precision per difficulty tag on the archive test set, written to
   `PLATE_DATA_DIR/reports/`.

Telemetry and remote logging are disabled in `tools/plate-model/.env.example`
(e.g. `WANDB_MODE=disabled`, `HF_HUB_DISABLE_TELEMETRY=1`, and the equivalent for any library
introduced).

## 7. Testing

- **`photo-detect` unit tests:** manifest parsing, tile planning, letterbox round-trips, decode of
  both formats, merge / NMS, coordinate conversion. No model needed.
- **Golden decode tests:** raw output tensors from the reference ONNX model on synthetic fixtures
  are stored in the repo (small `.npy`/binary files); `cargo test` decodes them and compares to
  stored boxes. Headless, no runtime.
- **`ort` runner tests** (`--features onnx`): run the bundled ONNX model on synthetic plates.
- **iOS tests:** the Core ML runner on rendered plates in the Simulator; on device, ANE latency
  and parity with the ONNX reference.
- **Archive evaluation** (local only, reads `PLATE_DATA_DIR`): the same test set through every
  backend; results must agree within tolerance.

## 8. Open Questions

- Weight storage: Git LFS in this repo, or a local build step copying from `PLATE_DATA_DIR`.
- Tile policy defaults: tile size / overlap vs. the latency budget, measured in step A.
- Faces: the same pipeline can later host a face / head model for profile and helmeted faces that
  Vision misses. Out of scope here.
