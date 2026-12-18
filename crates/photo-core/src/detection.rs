//! Platform-agnostic AI object detection model, content-hash cache, and crop/straighten
//! coordinate alignment (Milestone 7).
//!
//! Frontends run native hardware-accelerated detectors (Apple Neural Engine via Vision / Core ML,
//! ONNX / NNAPI on Android, ONNX / CoreML / DirectML on Desktop) on the oriented source proxy
//! image and ingest boxes into `photo-core`. `photo-core` owns caching, coordinate projection
//! through `CropAndStraighten`, multi-select state, and transactional batch `BlurRegion` creation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::decoder::PixelFormat;
use crate::edit::MIN_OVERLAY_SIZE;
use crate::error::CoreError;
use crate::model::{CropAndStraighten, DetectedObject, DetectedObjectKind, Layer, NormalizedRect};
use crate::render::{compute_safe_crop_transform, SafeCropTransform};
use crate::store::atomic_write_json;
use crate::PROJECT_SCHEMA_VERSION;

/// Minimum fractional padding added around a detected object box when creating blur layers.
pub const DETECTION_PADDING_MIN: f32 = 0.0;
/// Maximum fractional padding added around a detected object box when creating blur layers.
pub const DETECTION_PADDING_MAX: f32 = 1.0;
/// Minimum normalized width/height for a non-degenerate detection box.
pub const MIN_DETECTION_BOX_SIZE: f32 = 1e-4;

/// Identifies a specific platform detector and its model/revision version.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DetectorSignature {
    /// Unique detector identifier (e.g. `"apple.vision.face"`, `"apple.coreml.plate"`).
    pub detector_id: String,
    /// Model or revision version string (e.g. `"vn-rev3"`, `"plate-v1.0"`).
    pub detector_version: String,
}

impl DetectorSignature {
    pub fn new(
        detector_id: impl Into<String>,
        detector_version: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let detector_id = detector_id.into().trim().to_string();
        let detector_version = detector_version.into().trim().to_string();
        if detector_id.is_empty() {
            return Err(CoreError::InvalidArgument(
                "detector_id must not be empty".to_string(),
            ));
        }
        if detector_version.is_empty() {
            return Err(CoreError::InvalidArgument(
                "detector_version must not be empty".to_string(),
            ));
        }
        Ok(Self {
            detector_id,
            detector_version,
        })
    }
}

/// Raw object detection submitted by a platform detector on the oriented source proxy image.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedObjectInput {
    /// Optional caller-assigned detection ID. When `None` or empty, `photo-core` assigns a UUID.
    #[serde(default)]
    pub id: Option<String>,
    pub kind: DetectedObjectKind,
    /// Normalized bounding box in `[0.0, 1.0]^2` relative to the oriented source photo.
    pub bounding_box: NormalizedRect,
    /// Confidence score in `0.0..=1.0`.
    pub confidence: f32,
}

/// Oriented proxy image handed to a platform detector callback for on-device inference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionProxyInput {
    pub photo_id: String,
    pub content_hash: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    /// Interleaved 8-bit pixels in top-left origin orientation.
    pub pixels: Vec<u8>,
    /// Optional disk path of the cached oriented proxy JPEG (e.g. for Vision `VNImageRequestHandler(url:)`).
    pub disk_path: Option<PathBuf>,
}

/// Platform-agnostic trait implemented by native hardware detectors (Apple Neural Engine,
/// ONNX Runtime, NNAPI, or headless test mocks).
pub trait ObjectDetectorProvider: Send + Sync {
    fn detector_id(&self) -> String;
    fn detector_version(&self) -> String;
    fn detect_objects(
        &self,
        input: &DetectionProxyInput,
    ) -> Result<Vec<DetectedObjectInput>, CoreError>;
}

/// A cached detection projected through the photo's current `CropAndStraighten` transform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectedDetection {
    pub detection: DetectedObject,
    /// Axis-aligned bounding box in current cropped/straightened canvas space `[0.0, 1.0]^2`.
    /// `None` when completely outside the crop frame.
    pub canvas_bounds: Option<NormalizedRect>,
    /// Oriented bounding box in canvas space aligned with `straighten_deg` (used when creating
    /// `BlurRegion` layers). `None` when completely outside the crop frame.
    pub oriented_bounds: Option<NormalizedRect>,
    /// Clockwise rotation in degrees aligned with `CropAndStraighten::straighten_deg`.
    pub rotation_deg: f32,
    /// `true` when at least part of the detected object lies inside the current crop frame.
    pub is_visible_in_crop: bool,
    /// `true` when currently selected in the multi-select workflow.
    pub is_selected: bool,
    /// ID of an existing `BlurRegion` layer linked to this detection via `source_detection_id`.
    pub linked_blur_layer_id: Option<String>,
}

/// Result returned when running a platform detector through `photo-core`'s cache-aware pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectionRunReport {
    pub photo_id: String,
    pub detector_id: String,
    pub detector_version: String,
    /// `true` when results were served from cache without invoking the platform detector.
    pub cache_hit: bool,
    /// Detections produced/cached by this detector.
    pub detector_objects: Vec<DetectedObject>,
    /// All projected detections currently active on this photo across all cached detectors.
    pub projected_detections: Vec<ProjectedDetection>,
}

/// Parameters controlling batch conversion of selected detections into `BlurRegion` layers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BatchBlurOptions {
    /// Corner radius (`0.0` sharp rectangle .. `1.0` pill/ellipse).
    pub border_radius: f32,
    /// Blur intensity (`0.0..=1.0`).
    pub intensity: f32,
    /// Fractional padding added to each side of the detected box (`0.0..=1.0`).
    pub padding: f32,
    /// Link each created layer to `source_detection_id` so duplicates are avoided.
    pub link_to_detection: bool,
    /// When `link_to_detection` is `true` and a linked blur layer already exists, update it
    /// in-place instead of skipping it.
    pub update_existing_linked: bool,
    /// Clear the photo's detection selection after creating blur layers.
    pub clear_selection_after: bool,
}

impl Default for BatchBlurOptions {
    fn default() -> Self {
        Self {
            border_radius: 1.0,
            intensity: 0.75,
            padding: 0.0,
            link_to_detection: true,
            update_existing_linked: false,
            clear_selection_after: true,
        }
    }
}

/// Summary returned after converting selected detections into editable `BlurRegion` layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchBlurResult {
    pub created_layers: Vec<Layer>,
    pub updated_layers: Vec<Layer>,
    pub skipped_duplicate_detection_ids: Vec<String>,
    pub skipped_outside_crop_detection_ids: Vec<String>,
}

/// Cached detections for a single `(photo_content_hash, detector_id)` slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectorCacheEntry {
    pub detector_id: String,
    pub detector_version: String,
    pub detected_unix_secs: i64,
    pub objects: Vec<DetectedObject>,
}

/// Persisted detection cache file per photo content hash (`<cache_dir>/detections/<hash>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PhotoDetectionCacheFile {
    schema_version: u32,
    content_hash: String,
    /// Keyed by `detector_id`. Updating a detector version replaces its previous slot cleanly.
    detectors: BTreeMap<String, DetectorCacheEntry>,
}

/// Thread-safe memory + optional disk cache of AI detections keyed by `(photo_content_hash,
/// detector_id, detector_version)`.
#[derive(Debug)]
pub struct DetectionCache {
    disk_dir: Option<PathBuf>,
    entries: RwLock<HashMap<String, PhotoDetectionCacheFile>>,
}

impl DetectionCache {
    pub fn new(disk_dir: Option<PathBuf>) -> Result<Self, CoreError> {
        if let Some(ref dir) = disk_dir {
            std::fs::create_dir_all(dir)?;
        }
        Ok(Self {
            disk_dir,
            entries: RwLock::new(HashMap::new()),
        })
    }

    /// Returns `true` if `content_hash` already has cached results for the exact
    /// `(detector_id, detector_version)` signature (including an empty 0-object result).
    pub fn has_cached(&self, content_hash: &str, signature: &DetectorSignature) -> bool {
        let Some(record) = self.load_record(content_hash) else {
            return false;
        };
        record
            .detectors
            .get(&signature.detector_id)
            .is_some_and(|e| e.detector_version == signature.detector_version)
    }

    /// Returns the cached objects for a specific `(content_hash, detector_id, detector_version)`.
    pub fn get_for_detector(
        &self,
        content_hash: &str,
        signature: &DetectorSignature,
    ) -> Option<Vec<DetectedObject>> {
        let record = self.load_record(content_hash)?;
        let entry = record.detectors.get(&signature.detector_id)?;
        if entry.detector_version == signature.detector_version {
            Some(entry.objects.clone())
        } else {
            None
        }
    }

    /// Returns all cached objects across every detector cached for `content_hash`, sorted
    /// deterministically.
    pub fn get_all_for_photo(&self, content_hash: &str) -> Vec<DetectedObject> {
        let Some(record) = self.load_record(content_hash) else {
            return Vec::new();
        };
        let mut all: Vec<DetectedObject> = record
            .detectors
            .values()
            .flat_map(|e| e.objects.iter().cloned())
            .collect();
        sort_detected_objects(&mut all);
        all
    }

    /// Returns metadata about all detector versions currently cached for `content_hash`.
    pub fn cached_signatures(&self, content_hash: &str) -> Vec<DetectorSignature> {
        let Some(record) = self.load_record(content_hash) else {
            return Vec::new();
        };
        record
            .detectors
            .values()
            .map(|e| DetectorSignature {
                detector_id: e.detector_id.clone(),
                detector_version: e.detector_version.clone(),
            })
            .collect()
    }

    /// Sanitizes and stores detections for `(content_hash, signature)`, replacing any older
    /// cached version of `signature.detector_id` for this photo.
    pub fn put(
        &self,
        content_hash: &str,
        signature: &DetectorSignature,
        inputs: &[DetectedObjectInput],
    ) -> Result<Vec<DetectedObject>, CoreError> {
        let mut record = self.load_record(content_hash).unwrap_or_else(|| {
            PhotoDetectionCacheFile {
                schema_version: PROJECT_SCHEMA_VERSION,
                content_hash: content_hash.to_string(),
                detectors: BTreeMap::new(),
            }
        });

        // Reserve IDs already held by *other* detectors on the same photo to guarantee global
        // per-photo uniqueness.
        let mut used_ids: HashSet<String> = record
            .detectors
            .iter()
            .filter(|(det_id, _)| det_id.as_str() != signature.detector_id.as_str())
            .flat_map(|(_, entry)| entry.objects.iter().map(|o| o.id.clone()))
            .collect();

        let mut sanitized: Vec<DetectedObject> = Vec::with_capacity(inputs.len());
        for raw in inputs {
            let Some(bounding_box) = sanitize_detection_rect(raw.bounding_box) else {
                continue;
            };
            let confidence = if raw.confidence.is_finite() {
                raw.confidence.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut id = raw
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            if !used_ids.insert(id.clone()) {
                id = uuid::Uuid::new_v4().to_string();
                used_ids.insert(id.clone());
            }
            sanitized.push(DetectedObject {
                id,
                kind: raw.kind.clone().sanitized(),
                bounding_box,
                confidence,
                detector_id: signature.detector_id.clone(),
            });
        }
        sort_detected_objects(&mut sanitized);

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        record.detectors.insert(
            signature.detector_id.clone(),
            DetectorCacheEntry {
                detector_id: signature.detector_id.clone(),
                detector_version: signature.detector_version.clone(),
                detected_unix_secs: now_secs,
                objects: sanitized.clone(),
            },
        );

        self.save_record(&record)?;
        Ok(sanitized)
    }

    /// Clears cached detections for `content_hash` (either one `detector_id` or all detectors).
    pub fn clear_photo(
        &self,
        content_hash: &str,
        detector_id: Option<&str>,
    ) -> Result<bool, CoreError> {
        let Some(mut record) = self.load_record(content_hash) else {
            return Ok(false);
        };
        let removed = match detector_id {
            Some(det_id) => record.detectors.remove(det_id).is_some(),
            None => {
                let had = !record.detectors.is_empty();
                record.detectors.clear();
                had
            }
        };
        if !removed {
            return Ok(false);
        }

        if record.detectors.is_empty() {
            if let Ok(mut guard) = self.entries.write() {
                guard.remove(content_hash);
            }
            if let Some(path) = self.record_path(content_hash) {
                let _ = std::fs::remove_file(path);
            }
        } else {
            self.save_record(&record)?;
        }
        Ok(true)
    }

    /// Clears all in-memory and on-disk detection cache entries.
    pub fn clear_all(&self) -> Result<(), CoreError> {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
        if let Some(ref dir) = self.disk_dir {
            if dir.is_dir() {
                for entry in std::fs::read_dir(dir)?.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
        Ok(())
    }

    fn load_record(&self, content_hash: &str) -> Option<PhotoDetectionCacheFile> {
        if let Ok(guard) = self.entries.read() {
            if let Some(hit) = guard.get(content_hash) {
                return Some(hit.clone());
            }
        }
        let path = self.record_path(content_hash)?;
        let raw = std::fs::read_to_string(&path).ok()?;
        let parsed: PhotoDetectionCacheFile = serde_json::from_str(&raw).ok()?;
        if parsed.schema_version > PROJECT_SCHEMA_VERSION {
            return None;
        }
        if let Ok(mut guard) = self.entries.write() {
            guard.insert(content_hash.to_string(), parsed.clone());
        }
        Some(parsed)
    }

    fn save_record(&self, record: &PhotoDetectionCacheFile) -> Result<(), CoreError> {
        if let Some(path) = self.record_path(&record.content_hash) {
            atomic_write_json(&path, record)?;
        }
        if let Ok(mut guard) = self.entries.write() {
            guard.insert(record.content_hash.clone(), record.clone());
        }
        Ok(())
    }

    fn record_path(&self, content_hash: &str) -> Option<PathBuf> {
        let dir = self.disk_dir.as_ref()?;
        let safe: String = content_hash
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let file_stem = if safe.is_empty() { "unknown" } else { &safe };
        Some(dir.join(format!("{file_stem}.json")))
    }
}

/// Sanitizes a detection bounding box into `[0.0, 1.0]^2`, returning `None` if non-finite or
/// degenerate (`width < MIN_DETECTION_BOX_SIZE` or `height < MIN_DETECTION_BOX_SIZE`).
pub fn sanitize_detection_rect(rect: NormalizedRect) -> Option<NormalizedRect> {
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
    {
        return None;
    }
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    let x0 = rect.x.clamp(0.0, 1.0);
    let y0 = rect.y.clamp(0.0, 1.0);
    let x1 = (rect.x + rect.width).clamp(0.0, 1.0);
    let y1 = (rect.y + rect.height).clamp(0.0, 1.0);
    let w = x1 - x0;
    let h = y1 - y0;
    if w < MIN_DETECTION_BOX_SIZE || h < MIN_DETECTION_BOX_SIZE {
        return None;
    }
    Some(NormalizedRect {
        x: x0,
        y: y0,
        width: w,
        height: h,
    })
}

/// Expands a source-space detection rectangle by `padding` (fraction of box width/height on each
/// side, clamped to `0.0..=1.0`), clamped cleanly within `[0.0, 1.0]^2`.
pub fn pad_source_rect(rect: NormalizedRect, padding: f32) -> NormalizedRect {
    let p = if padding.is_finite() {
        padding.clamp(DETECTION_PADDING_MIN, DETECTION_PADDING_MAX)
    } else {
        0.0
    };
    let pad_x = rect.width * p;
    let pad_y = rect.height * p;
    let x0 = (rect.x - pad_x).clamp(0.0, 1.0);
    let y0 = (rect.y - pad_y).clamp(0.0, 1.0);
    let x1 = (rect.x + rect.width + pad_x).clamp(0.0, 1.0);
    let y1 = (rect.y + rect.height + pad_y).clamp(0.0, 1.0);
    NormalizedRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(MIN_DETECTION_BOX_SIZE),
        height: (y1 - y0).max(MIN_DETECTION_BOX_SIZE),
    }
}

/// Projects a source-space detection box (with optional fractional `padding`) through a photo's
/// resolved [`SafeCropTransform`], returning `(canvas_aabb, oriented_bounds, rotation_deg)`.
///
/// Returns `None` if the detection lies completely outside the cropped frame.
pub fn project_source_detection_to_canvas(
    transform: &SafeCropTransform,
    source_rect: NormalizedRect,
    padding: f32,
) -> Option<(NormalizedRect, NormalizedRect, f32)> {
    let padded = pad_source_rect(source_rect, padding);
    let canvas_aabb = transform.project_source_rect_to_canvas(padded)?;

    // Exact oriented projection matching `BlurRegionLayer::rotation_deg` (clockwise in Y-down).
    let scx = padded.x + padded.width * 0.5;
    let scy = padded.y + padded.height * 0.5;
    let (u_c, v_c) = transform.source_norm_to_canvas_norm(scx, scy);

    let sw_px = padded.width * transform.source_width.max(1) as f32;
    let sh_px = padded.height * transform.source_height.max(1) as f32;
    let (obj_w_px, obj_h_px) = if transform.quarter_turns % 2 == 1 {
        (sh_px, sw_px)
    } else {
        (sw_px, sh_px)
    };

    let w_norm = obj_w_px / transform.crop_width.max(1e-6);
    let h_norm = obj_h_px / transform.crop_height.max(1e-6);
    let ox = u_c - w_norm * 0.5;
    let oy = v_c - h_norm * 0.5;

    let eps = 1e-4;
    let fits_inside = ox >= -eps && oy >= -eps && ox + w_norm <= 1.0 + eps && oy + h_norm <= 1.0 + eps;

    if fits_inside {
        let clamped_x = ox.clamp(0.0, 1.0 - MIN_OVERLAY_SIZE);
        let clamped_y = oy.clamp(0.0, 1.0 - MIN_OVERLAY_SIZE);
        let clamped_w = w_norm.clamp(MIN_OVERLAY_SIZE, 1.0 - clamped_x);
        let clamped_h = h_norm.clamp(MIN_OVERLAY_SIZE, 1.0 - clamped_y);
        Some((
            canvas_aabb,
            NormalizedRect {
                x: clamped_x,
                y: clamped_y,
                width: clamped_w,
                height: clamped_h,
            },
            transform.straighten_deg,
        ))
    } else {
        // Partially clipped by crop edges: cover the exact visible AABB inside `[0, 1]^2`.
        let clamped_x = canvas_aabb.x.clamp(0.0, 1.0 - MIN_OVERLAY_SIZE);
        let clamped_y = canvas_aabb.y.clamp(0.0, 1.0 - MIN_OVERLAY_SIZE);
        let clamped_w = canvas_aabb.width.clamp(MIN_OVERLAY_SIZE, 1.0 - clamped_x);
        let clamped_h = canvas_aabb.height.clamp(MIN_OVERLAY_SIZE, 1.0 - clamped_y);
        Some((
            canvas_aabb,
            NormalizedRect {
                x: clamped_x,
                y: clamped_y,
                width: clamped_w,
                height: clamped_h,
            },
            0.0,
        ))
    }
}

/// Convenience wrapper projecting a source-space detection rectangle using raw dimensions and
/// `CropAndStraighten` geometry.
pub fn project_detection_rect(
    source_width: u32,
    source_height: u32,
    geometry: CropAndStraighten,
    source_rect: NormalizedRect,
    padding: f32,
) -> Option<(NormalizedRect, NormalizedRect, f32)> {
    let transform = compute_safe_crop_transform(source_width, source_height, geometry);
    project_source_detection_to_canvas(&transform, source_rect, padding)
}

fn sort_detected_objects(objects: &mut [DetectedObject]) {
    objects.sort_by(|a, b| {
        a.detector_id
            .cmp(&b.detector_id)
            .then_with(|| kind_order(&a.kind).cmp(&kind_order(&b.kind)))
            .then_with(|| a.bounding_box.y.total_cmp(&b.bounding_box.y))
            .then_with(|| a.bounding_box.x.total_cmp(&b.bounding_box.x))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn kind_order(kind: &DetectedObjectKind) -> (u8, &str) {
    match kind {
        DetectedObjectKind::Face => (0, ""),
        DetectedObjectKind::LicensePlate => (1, ""),
        DetectedObjectKind::Custom(s) => (2, s.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_cache_persists_per_content_hash_and_supersedes_versions() {
        let dir = std::env::temp_dir().join(format!("photo-det-cache-{}", uuid::Uuid::new_v4()));
        let cache = DetectionCache::new(Some(dir.clone())).unwrap();
        let sig_v1 = DetectorSignature::new("apple.vision.face", "rev2").unwrap();
        let sig_v2 = DetectorSignature::new("apple.vision.face", "rev3").unwrap();
        let plate_sig = DetectorSignature::new("apple.coreml.plate", "v1").unwrap();

        assert!(!cache.has_cached("abc123", &sig_v1));

        let stored = cache
            .put(
                "abc123",
                &sig_v1,
                &[
                    DetectedObjectInput {
                        id: Some("f1".into()),
                        kind: DetectedObjectKind::Face,
                        bounding_box: NormalizedRect {
                            x: 0.2,
                            y: 0.2,
                            width: 0.15,
                            height: 0.2,
                        },
                        confidence: 1.4, // clamped to 1.0
                    },
                    // Degenerate box should be filtered out.
                    DetectedObjectInput {
                        id: Some("bad".into()),
                        kind: DetectedObjectKind::Face,
                        bounding_box: NormalizedRect {
                            x: 0.1,
                            y: 0.1,
                            width: 0.0,
                            height: 0.1,
                        },
                        confidence: 0.9,
                    },
                ],
            )
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].confidence, 1.0);
        assert!(cache.has_cached("abc123", &sig_v1));
        assert!(!cache.has_cached("abc123", &sig_v2));

        // Add plate detector alongside face detector.
        cache
            .put(
                "abc123",
                &plate_sig,
                &[DetectedObjectInput {
                    id: Some("p1".into()),
                    kind: DetectedObjectKind::LicensePlate,
                    bounding_box: NormalizedRect {
                        x: 0.5,
                        y: 0.7,
                        width: 0.2,
                        height: 0.08,
                    },
                    confidence: 0.92,
                }],
            )
            .unwrap();

        // Reload in a fresh DetectionCache instance from disk.
        let cache2 = DetectionCache::new(Some(dir.clone())).unwrap();
        assert!(cache2.has_cached("abc123", &sig_v1));
        assert!(cache2.has_cached("abc123", &plate_sig));
        assert_eq!(cache2.get_all_for_photo("abc123").len(), 2);

        // Upgrading face detector to rev3 supersedes rev2 while keeping plate detector intact.
        cache2.put("abc123", &sig_v2, &[]).unwrap();
        assert!(!cache2.has_cached("abc123", &sig_v1));
        assert!(cache2.has_cached("abc123", &sig_v2)); // negative caching (0 faces) works!
        assert_eq!(cache2.get_all_for_photo("abc123").len(), 1);
        assert_eq!(cache2.get_all_for_photo("abc123")[0].id, "p1");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oriented_projection_preserves_center_size_and_angle_under_crop_rotate_straighten() {
        let geom = CropAndStraighten {
            crop: NormalizedRect {
                x: 0.1,
                y: 0.1,
                width: 0.8,
                height: 0.8,
            },
            straighten_deg: 15.0,
            quarter_turns: 1,
            aspect_ratio_lock: None,
        };
        let t = compute_safe_crop_transform(600, 400, geom);
        let src_box = NormalizedRect {
            x: 0.45,
            y: 0.45,
            width: 0.10,
            height: 0.10,
        };
        let (aabb, oriented, rot) =
            project_source_detection_to_canvas(&t, src_box, 0.0).expect("visible");
        assert!((rot - 15.0).abs() < 1e-5);

        let (expected_u, expected_v) = t.source_norm_to_canvas_norm(0.5, 0.5);
        let actual_u = oriented.x + oriented.width * 0.5;
        let actual_v = oriented.y + oriented.height * 0.5;
        assert!((actual_u - expected_u).abs() < 1e-4);
        assert!((actual_v - expected_v).abs() < 1e-4);
        assert!(aabb.width >= oriented.width * 0.99);
    }
}
