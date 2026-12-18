//! Milestone 7 controller APIs: AI detection cache & ingestion, crop/straighten projection,
//! multi-select state, and single-undo batch `BlurRegion` layer workflows.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use super::{active_photo_id_in_manifest, AppController};
use crate::cache::{ImageCache, ImageTier};
use crate::decoder::{DefaultImageDecoder, ImageDecoder, PixelFormat};
use crate::detection::{
    project_source_detection_to_canvas, BatchBlurOptions, BatchBlurResult, DetectedObjectInput,
    DetectionCache, DetectionProxyInput, DetectionRunReport, DetectorSignature,
    ObjectDetectorProvider, ProjectedDetection,
};
use crate::edit::PhotoEditGraph;
use crate::error::CoreError;
use crate::model::{BlurRegionLayer, DetectedObject, DetectedObjectKind, Layer, LayerKind};
use crate::render::{compute_safe_crop_transform, SafeCropTransform};

/// Self-contained proxy decode inputs so `photo-ffi` can generate the oriented proxy and run a
/// platform detector completely outside the `AppController` mutex.
#[derive(Debug, Clone)]
pub struct DetectionProxyResolution {
    pub photo_id: String,
    pub source_path: PathBuf,
    pub content_hash: String,
    pub image_cache: Arc<ImageCache>,
    pub detection_cache: Arc<DetectionCache>,
}

impl DetectionProxyResolution {
    /// Loads or generates the oriented proxy image for on-device AI inference without needing
    /// any controller lock.
    pub fn load_or_generate_proxy(&self) -> Result<DetectionProxyInput, CoreError> {
        let key = self
            .image_cache
            .key_for(&self.content_hash, ImageTier::Proxy);
        let (decoded, info) = match self.image_cache.get_or_load(&key, PixelFormat::Rgba8)? {
            Some(hit) => hit,
            None => {
                let options = self
                    .image_cache
                    .config()
                    .decode_options_for(ImageTier::Proxy, PixelFormat::Rgba8);
                let img = Arc::new(
                    DefaultImageDecoder::new().decode_file(&self.source_path, &options)?,
                );
                let info = self.image_cache.put(key, Arc::clone(&img))?;
                (img, info)
            }
        };

        Ok(DetectionProxyInput {
            photo_id: self.photo_id.clone(),
            content_hash: self.content_hash.clone(),
            width: decoded.width,
            height: decoded.height,
            pixel_format: decoded.pixel_format,
            pixels: decoded.pixels.clone(),
            disk_path: info.disk_path,
        })
    }
}

impl AppController {
    /// Returns a shared handle to the AI detection cache.
    pub fn detection_cache(&self) -> Arc<DetectionCache> {
        Arc::clone(&self.detection_cache)
    }

    /// Resolves lock-free inputs for generating a photo's oriented proxy and checking its cache.
    pub fn resolve_detection_proxy_inputs(
        &self,
        photo_id: &str,
    ) -> Result<DetectionProxyResolution, CoreError> {
        let (source_path, content_hash) = self.resolve_photo_source(photo_id)?;
        Ok(DetectionProxyResolution {
            photo_id: photo_id.to_string(),
            source_path,
            content_hash,
            image_cache: Arc::clone(&self.cache),
            detection_cache: Arc::clone(&self.detection_cache),
        })
    }

    /// Returns `true` if `photo_id` already has cached detections for `(detector_id, detector_version)`.
    pub fn has_cached_detections(
        &self,
        photo_id: &str,
        detector_id: &str,
        detector_version: &str,
    ) -> Result<bool, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        let sig = DetectorSignature::new(detector_id, detector_version)?;
        Ok(self.detection_cache.has_cached(&hash, &sig))
    }

    /// Lists all `(detector_id, detector_version)` entries currently cached for `photo_id`.
    pub fn cached_detector_signatures(
        &self,
        photo_id: &str,
    ) -> Result<Vec<DetectorSignature>, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        Ok(self.detection_cache.cached_signatures(&hash))
    }

    /// Returns all raw source-space cached detections for `photo_id` across all cached detectors.
    pub fn detections_for_photo(&self, photo_id: &str) -> Result<Vec<DetectedObject>, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        Ok(self.detection_cache.get_all_for_photo(&hash))
    }

    /// Loads or generates the oriented proxy image for `photo_id` so a frontend can run its native
    /// detector (e.g. Apple Neural Engine / ONNX) and submit results via [`Self::submit_detections`].
    pub fn prepare_detection_proxy(
        &self,
        photo_id: &str,
    ) -> Result<DetectionProxyInput, CoreError> {
        self.resolve_detection_proxy_inputs(photo_id)?
            .load_or_generate_proxy()
    }

    /// Reconciles in-memory detection selections and bumps `active_photo` revision after
    /// `DetectionCache::put` or `DetectionCache::clear_photo` ran outside controller locks.
    pub fn sync_detection_selections_for_photo(
        &mut self,
        photo_id: &str,
        content_hash: &str,
        bump_revision: bool,
    ) {
        let valid_ids: HashSet<String> = self
            .detection_cache
            .get_all_for_photo(content_hash)
            .into_iter()
            .map(|d| d.id)
            .collect();
        if let Some(sel) = self.detection_selections.get_mut(photo_id) {
            sel.retain(|id| valid_ids.contains(id));
            if sel.is_empty() {
                self.detection_selections.remove(photo_id);
            }
        }
        if bump_revision {
            self.bump_active_photo_revision_if_matches(photo_id);
        }
    }

    /// Clears all in-memory detection selections (used after lock-free `DetectionCache::clear_all`).
    pub fn clear_all_detection_selections(&mut self) {
        self.detection_selections.clear();
        if self.active_project.is_some() {
            self.revisions.active_photo += 1;
        }
    }

    /// Ingests detected objects produced by a platform detector on the oriented proxy image,
    /// caching them by `(photo.content_hash, detector_id, detector_version)` and returning all
    /// projected detections for `photo_id`.
    pub fn submit_detections(
        &mut self,
        photo_id: &str,
        detector_id: &str,
        detector_version: &str,
        detections: &[DetectedObjectInput],
    ) -> Result<Vec<ProjectedDetection>, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        let sig = DetectorSignature::new(detector_id, detector_version)?;
        let _ = self.detection_cache.put(&hash, &sig, detections)?;
        self.sync_detection_selections_for_photo(photo_id, &hash, true);
        self.projected_detections(photo_id)
    }

    /// Runs a platform [`ObjectDetectorProvider`] against `photo_id`, serving directly from the
    /// content-hash + detector-version cache unless `force_rerun` is `true`.
    pub fn run_object_detector(
        &mut self,
        photo_id: &str,
        detector: &dyn ObjectDetectorProvider,
        force_rerun: bool,
    ) -> Result<DetectionRunReport, CoreError> {
        let sig = DetectorSignature::new(detector.detector_id(), detector.detector_version())?;
        let resolution = self.resolve_detection_proxy_inputs(photo_id)?;

        if !force_rerun {
            if let Some(cached) = self
                .detection_cache
                .get_for_detector(&resolution.content_hash, &sig)
            {
                let projected = self.projected_detections(photo_id)?;
                return Ok(DetectionRunReport {
                    photo_id: photo_id.to_string(),
                    detector_id: sig.detector_id,
                    detector_version: sig.detector_version,
                    cache_hit: true,
                    detector_objects: cached,
                    projected_detections: projected,
                });
            }
        }

        let proxy = resolution.load_or_generate_proxy()?;
        let raw_inputs = detector.detect_objects(&proxy)?;
        let projected = self.submit_detections(
            photo_id,
            &sig.detector_id,
            &sig.detector_version,
            &raw_inputs,
        )?;
        let detector_objects = self
            .detection_cache
            .get_for_detector(&resolution.content_hash, &sig)
            .unwrap_or_default();

        Ok(DetectionRunReport {
            photo_id: photo_id.to_string(),
            detector_id: sig.detector_id,
            detector_version: sig.detector_version,
            cache_hit: false,
            detector_objects,
            projected_detections: projected,
        })
    }

    /// Clears cached detections for `photo_id` (one `detector_id` or all detectors if `None`).
    pub fn clear_detections(
        &mut self,
        photo_id: &str,
        detector_id: Option<&str>,
    ) -> Result<bool, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        let removed = self.detection_cache.clear_photo(&hash, detector_id)?;
        if removed {
            let remaining: HashSet<String> = self
                .detection_cache
                .get_all_for_photo(&hash)
                .into_iter()
                .map(|d| d.id)
                .collect();
            if let Some(sel) = self.detection_selections.get_mut(photo_id) {
                sel.retain(|id| remaining.contains(id));
                if sel.is_empty() {
                    self.detection_selections.remove(photo_id);
                }
            }
            self.bump_active_photo_revision_if_matches(photo_id);
        }
        Ok(removed)
    }

    /// Clears all in-memory and on-disk AI detection caches across the workspace.
    pub fn clear_all_detection_caches(&mut self) -> Result<(), CoreError> {
        self.detection_cache.clear_all()?;
        self.detection_selections.clear();
        if self.active_project.is_some() {
            self.revisions.active_photo += 1;
        }
        Ok(())
    }

    /// Projects all cached detections for `photo_id` through its current `CropAndStraighten`
    /// transform so canvas indicators and blur layers stay aligned with crop/rotate/straighten.
    pub fn projected_detections(
        &self,
        photo_id: &str,
    ) -> Result<Vec<ProjectedDetection>, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        let objects = self.detection_cache.get_all_for_photo(&hash);
        let transform = self.resolve_photo_crop_transform(photo_id)?;
        let graph = self.get_edit_graph(photo_id)?;
        let selected = self.detection_selections.get(photo_id);

        let linked_by_detection: HashMap<&str, &str> = graph
            .layers
            .iter()
            .filter_map(|layer| match &layer.kind {
                LayerKind::BlurRegion(blur) => blur
                    .source_detection_id
                    .as_deref()
                    .map(|det_id| (det_id, layer.id.as_str())),
                _ => None,
            })
            .collect();

        Ok(objects
            .into_iter()
            .map(|det| {
                let projected =
                    project_source_detection_to_canvas(&transform, det.bounding_box, 0.0);
                let (canvas_bounds, oriented_bounds, rotation_deg, is_visible_in_crop) =
                    match projected {
                        Some((aabb, oriented, rot)) => (Some(aabb), Some(oriented), rot, true),
                        None => (None, None, transform.straighten_deg, false),
                    };
                let is_selected = selected.is_some_and(|s| s.contains(&det.id));
                let linked_blur_layer_id = linked_by_detection
                    .get(det.id.as_str())
                    .map(|id| (*id).to_string());
                ProjectedDetection {
                    detection: det,
                    canvas_bounds,
                    oriented_bounds,
                    rotation_deg,
                    is_visible_in_crop,
                    is_selected,
                    linked_blur_layer_id,
                }
            })
            .collect())
    }

    // -------------------------------------------------------------------------
    // Multi-select workflow
    // -------------------------------------------------------------------------

    /// Toggles multi-selection of `detection_id` on `photo_id`, returning its new selected state.
    pub fn toggle_detection_selection(
        &mut self,
        photo_id: &str,
        detection_id: &str,
    ) -> Result<bool, CoreError> {
        let objects = self.detections_for_photo(photo_id)?;
        if !objects.iter().any(|d| d.id == detection_id) {
            return Err(CoreError::NotFound(format!(
                "detection not found on photo '{photo_id}': {detection_id}"
            )));
        }
        let set = self
            .detection_selections
            .entry(photo_id.to_string())
            .or_default();
        let now_selected = if set.contains(detection_id) {
            set.remove(detection_id);
            false
        } else {
            set.insert(detection_id.to_string());
            true
        };
        if set.is_empty() {
            self.detection_selections.remove(photo_id);
        }
        self.bump_active_photo_revision_if_matches(photo_id);
        Ok(now_selected)
    }

    /// Replaces the selected detection IDs on `photo_id` (validating every ID exists).
    pub fn set_detection_selection(
        &mut self,
        photo_id: &str,
        detection_ids: &[String],
    ) -> Result<Vec<String>, CoreError> {
        let objects = self.detections_for_photo(photo_id)?;
        let valid: HashSet<&str> = objects.iter().map(|d| d.id.as_str()).collect();
        let mut next: HashSet<String> = HashSet::with_capacity(detection_ids.len());
        for id in detection_ids {
            if !valid.contains(id.as_str()) {
                return Err(CoreError::NotFound(format!(
                    "detection not found on photo '{photo_id}': {id}"
                )));
            }
            next.insert(id.clone());
        }
        if next.is_empty() {
            self.detection_selections.remove(photo_id);
        } else {
            self.detection_selections.insert(photo_id.to_string(), next);
        }
        self.bump_active_photo_revision_if_matches(photo_id);
        self.selected_detection_ids(photo_id)
    }

    /// Selects all detections currently visible inside the crop frame on `photo_id`.
    pub fn select_all_detections(&mut self, photo_id: &str) -> Result<Vec<String>, CoreError> {
        let projected = self.projected_detections(photo_id)?;
        let set = self
            .detection_selections
            .entry(photo_id.to_string())
            .or_default();
        for item in projected {
            if item.is_visible_in_crop {
                set.insert(item.detection.id);
            }
        }
        if set.is_empty() {
            self.detection_selections.remove(photo_id);
        }
        self.bump_active_photo_revision_if_matches(photo_id);
        self.selected_detection_ids(photo_id)
    }

    /// Adds all visible detections of `kind` (e.g. `Face`, `LicensePlate`, `Custom(...)`) to
    /// `photo_id`'s multi-selection and returns the sorted list of selected detection IDs.
    pub fn select_all_by_kind(
        &mut self,
        photo_id: &str,
        kind: &DetectedObjectKind,
    ) -> Result<Vec<String>, CoreError> {
        let target = kind.clone().sanitized();
        let projected = self.projected_detections(photo_id)?;
        let set = self
            .detection_selections
            .entry(photo_id.to_string())
            .or_default();
        for item in projected {
            if item.is_visible_in_crop && item.detection.kind == target {
                set.insert(item.detection.id);
            }
        }
        if set.is_empty() {
            self.detection_selections.remove(photo_id);
        }
        self.bump_active_photo_revision_if_matches(photo_id);
        self.selected_detection_ids(photo_id)
    }

    /// Clears all selected detections on `photo_id`.
    pub fn clear_detection_selection(&mut self, photo_id: &str) -> Result<(), CoreError> {
        let _ = self.resolve_photo_source(photo_id)?;
        if self.detection_selections.remove(photo_id).is_some() {
            self.bump_active_photo_revision_if_matches(photo_id);
        }
        Ok(())
    }

    /// Returns the sorted list of currently selected detection IDs for `photo_id`.
    pub fn selected_detection_ids(&self, photo_id: &str) -> Result<Vec<String>, CoreError> {
        let _ = self.resolve_photo_source(photo_id)?;
        let mut ids: Vec<String> = self
            .detection_selections
            .get(photo_id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        ids.sort();
        Ok(ids)
    }

    // -------------------------------------------------------------------------
    // Batch Blur Layer generation (single undoable transaction)
    // -------------------------------------------------------------------------

    /// Converts all currently selected detections on `photo_id` into editable `BlurRegion` layers
    /// in a **single undoable transaction**, linking each layer via `source_detection_id` so
    /// duplicates are avoided and clearing the selection afterward.
    pub fn create_blur_layers_from_selection(
        &mut self,
        photo_id: &str,
        border_radius: f32,
        intensity: f32,
        padding: f32,
    ) -> Result<BatchBlurResult, CoreError> {
        self.create_blur_layers_from_selection_with_options(
            photo_id,
            BatchBlurOptions {
                border_radius,
                intensity,
                padding,
                link_to_detection: true,
                update_existing_linked: false,
                clear_selection_after: true,
            },
        )
    }

    /// Configurable variant of [`Self::create_blur_layers_from_selection`].
    pub fn create_blur_layers_from_selection_with_options(
        &mut self,
        photo_id: &str,
        options: BatchBlurOptions,
    ) -> Result<BatchBlurResult, CoreError> {
        let selected_set = self
            .detection_selections
            .get(photo_id)
            .cloned()
            .unwrap_or_default();
        if selected_set.is_empty() {
            let _ = self.resolve_photo_source(photo_id)?;
            return Ok(BatchBlurResult {
                created_layers: Vec::new(),
                updated_layers: Vec::new(),
                skipped_duplicate_detection_ids: Vec::new(),
                skipped_outside_crop_detection_ids: Vec::new(),
            });
        }

        let all_objects = self.detections_for_photo(photo_id)?;
        let selected_objects: Vec<DetectedObject> = all_objects
            .into_iter()
            .filter(|d| selected_set.contains(&d.id))
            .collect();
        let transform = self.resolve_photo_crop_transform(photo_id)?;

        let result = self.apply_edit_mutation(photo_id, "Blur Detected Objects", |graph, _| {
            apply_batch_blur_to_graph(graph, &selected_objects, &transform, options)
        })?;

        if options.clear_selection_after && self.detection_selections.remove(photo_id).is_some() {
            self.bump_active_photo_revision_if_matches(photo_id);
        }

        Ok(result)
    }

    /// Re-projects every existing `BlurRegion` layer on `photo_id` whose `source_detection_id`
    /// matches a cached detection through the photo's current `CropAndStraighten` transform in a
    /// single undoable transaction.
    pub fn realign_detection_blur_layers(
        &mut self,
        photo_id: &str,
        padding: f32,
    ) -> Result<Vec<Layer>, CoreError> {
        let objects: HashMap<String, DetectedObject> = self
            .detections_for_photo(photo_id)?
            .into_iter()
            .map(|d| (d.id.clone(), d))
            .collect();
        let transform = self.resolve_photo_crop_transform(photo_id)?;

        self.apply_edit_mutation(photo_id, "Realign Detection Blur Layers", |graph, _| {
            let mut updated = Vec::new();
            let target_ids: Vec<(String, String)> = graph
                .layers
                .iter()
                .filter_map(|l| match &l.kind {
                    LayerKind::BlurRegion(b) => b
                        .source_detection_id
                        .as_ref()
                        .map(|det_id| (l.id.clone(), det_id.clone())),
                    _ => None,
                })
                .collect();

            for (layer_id, det_id) in target_ids {
                let Some(det) = objects.get(&det_id) else {
                    continue;
                };
                let Some((_, oriented_bounds, rotation_deg)) =
                    project_source_detection_to_canvas(&transform, det.bounding_box, padding)
                else {
                    continue;
                };
                let existing = match graph.layer(&layer_id).map(|l| &l.kind) {
                    Some(LayerKind::BlurRegion(b)) => b.clone(),
                    _ => continue,
                };
                let next = BlurRegionLayer {
                    bounds: oriented_bounds,
                    rotation_deg,
                    ..existing
                };
                let layer = graph.update_blur_region(&layer_id, next)?;
                updated.push(layer);
            }
            Ok(updated)
        })
    }

    fn resolve_photo_crop_transform(
        &self,
        photo_id: &str,
    ) -> Result<SafeCropTransform, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let photo = manifest
            .photos
            .iter()
            .find(|p| p.id == photo_id)
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
        let geometry = manifest
            .photo_edits
            .get(photo_id)
            .map(|g| g.source_adjustments().geometry)
            .unwrap_or_default();

        let (w, h) = if photo.width > 0 && photo.height > 0 {
            (photo.width, photo.height)
        } else {
            (1000, 1000)
        };
        Ok(compute_safe_crop_transform(w, h, geometry))
    }

    fn bump_active_photo_revision_if_matches(&mut self, photo_id: &str) {
        let is_active = self
            .active_project
            .as_ref()
            .and_then(active_photo_id_in_manifest)
            .is_some_and(|id| id == photo_id);
        if is_active {
            self.revisions.active_photo += 1;
        }
    }
}

fn apply_batch_blur_to_graph(
    graph: &mut PhotoEditGraph,
    selected_objects: &[DetectedObject],
    transform: &SafeCropTransform,
    options: BatchBlurOptions,
) -> Result<BatchBlurResult, CoreError> {
    let mut created_layers = Vec::new();
    let mut updated_layers = Vec::new();
    let mut skipped_duplicate_detection_ids = Vec::new();
    let mut skipped_outside_crop_detection_ids = Vec::new();

    // Index existing linked blur layers by `source_detection_id`.
    let mut linked_layer_ids: HashMap<String, String> = graph
        .layers
        .iter()
        .filter_map(|layer| match &layer.kind {
            LayerKind::BlurRegion(blur) => blur
                .source_detection_id
                .as_ref()
                .map(|det_id| (det_id.clone(), layer.id.clone())),
            _ => None,
        })
        .collect();

    // Count existing blur layers by label prefix for readable sequential naming.
    let mut next_index_by_label: HashMap<String, usize> = HashMap::new();
    for layer in &graph.layers {
        if matches!(layer.kind, LayerKind::BlurRegion(_)) {
            if let Some(prefix) = layer.name.rsplit_once(" Blur ").map(|(p, _)| p) {
                *next_index_by_label.entry(prefix.to_string()).or_insert(0) += 1;
            }
        }
    }

    for det in selected_objects {
        let Some((_, oriented_bounds, rotation_deg)) =
            project_source_detection_to_canvas(transform, det.bounding_box, options.padding)
        else {
            skipped_outside_crop_detection_ids.push(det.id.clone());
            continue;
        };

        let blur = BlurRegionLayer {
            bounds: oriented_bounds,
            border_radius: options.border_radius,
            intensity: options.intensity,
            rotation_deg,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: if options.link_to_detection {
                Some(det.id.clone())
            } else {
                None
            },
        };

        if options.link_to_detection {
            if let Some(existing_layer_id) = linked_layer_ids.get(&det.id).cloned() {
                if options.update_existing_linked {
                    let layer = graph.update_blur_region(&existing_layer_id, blur)?;
                    updated_layers.push(layer);
                } else {
                    skipped_duplicate_detection_ids.push(det.id.clone());
                }
                continue;
            }
        }

        let label = det.kind.display_label();
        let counter = next_index_by_label.entry(label.to_string()).or_insert(0);
        *counter += 1;
        let layer_name = format!("{label} Blur {counter}");

        let created = graph.add_blur_region(Some(&layer_name), blur);
        if options.link_to_detection {
            linked_layer_ids.insert(det.id.clone(), created.id.clone());
        }
        created_layers.push(created);
    }

    Ok(BatchBlurResult {
        created_layers,
        updated_layers,
        skipped_duplicate_detection_ids,
        skipped_outside_crop_detection_ids,
    })
}
