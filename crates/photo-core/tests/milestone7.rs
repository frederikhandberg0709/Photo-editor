//! Milestone 7 — AI Detection Contract & Multi-Select Blur Workflows.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use photo_core::{
    AppController, BatchBlurOptions, CoreError, CropAndStraighten, DecodedImage,
    DetectedObjectInput, DetectedObjectKind, DetectionProxyInput, ImportMode, LayerKind,
    NormalizedRect, ObjectDetectorProvider, PixelFormat, RenderOptions, ResampleFilter,
};

fn temp_test_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn encode_solid_jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((w * h * 3) as usize);
    for _ in 0..(w * h) {
        pixels.extend_from_slice(&rgb);
    }
    DecodedImage {
        width: w,
        height: h,
        pixel_format: PixelFormat::Rgb8,
        pixels,
        original_width: w,
        original_height: h,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    }
    .encode_jpeg(92)
    .expect("encode jpeg")
}

/// Paints a neutral gray background with high-contrast black/white checkerboards inside each
/// target rectangle (in normalized oriented source space `[0, 1]^2`) so blur alignment can be
/// verified directly at the pixel level after crop/rotate/straighten!
fn encode_checkerboard_targets_jpeg(w: u32, h: u32, targets: &[NormalizedRect]) -> Vec<u8> {
    let mut pixels = vec![128u8; (w * h * 3) as usize];
    for y in 0..h {
        let ny = (y as f32 + 0.5) / h as f32;
        for x in 0..w {
            let nx = (x as f32 + 0.5) / w as f32;
            let in_target = targets.iter().any(|r| {
                nx >= r.x && nx <= r.x + r.width && ny >= r.y && ny <= r.y + r.height
            });
            if in_target {
                let val = if ((x / 2) + (y / 2)) % 2 == 0 { 250 } else { 10 };
                let idx = ((y * w + x) * 3) as usize;
                pixels[idx] = val;
                pixels[idx + 1] = val;
                pixels[idx + 2] = val;
            }
        }
    }
    DecodedImage {
        width: w,
        height: h,
        pixel_format: PixelFormat::Rgb8,
        pixels,
        original_width: w,
        original_height: h,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    }
    .encode_jpeg(95)
    .expect("encode targets jpeg")
}

/// Computes pixel luminance standard deviation inside a circular neighborhood around `(u, v)`.
fn local_contrast_stddev(
    img: &photo_core::RenderedImage,
    u: f32,
    v: f32,
    radius_px: i32,
) -> f64 {
    let cx = (u * img.width as f32).round() as i32;
    let cy = (v * img.height as f32).round() as i32;
    let bpp = img.pixel_format.bytes_per_pixel();
    let mut samples = Vec::new();
    for dy in -radius_px..=radius_px {
        for dx in -radius_px..=radius_px {
            let x = cx + dx;
            let y = cy + dy;
            if x >= 0 && x < img.width as i32 && y >= 0 && y < img.height as i32 {
                let idx = ((y as u32 * img.width + x as u32) as usize) * bpp;
                samples.push(img.pixels[idx] as f64);
            }
        }
    }
    assert!(!samples.is_empty(), "empty sample window at ({u}, {v})");
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let var = samples
        .iter()
        .map(|s| {
            let d = s - mean;
            d * d
        })
        .sum::<f64>()
        / samples.len() as f64;
    var.sqrt()
}

struct MockCountingDetector {
    id: String,
    version: String,
    calls: Arc<AtomicUsize>,
    results: Vec<DetectedObjectInput>,
}

impl ObjectDetectorProvider for MockCountingDetector {
    fn detector_id(&self) -> String {
        self.id.clone()
    }

    fn detector_version(&self) -> String {
        self.version.clone()
    }

    fn detect_objects(
        &self,
        input: &DetectionProxyInput,
    ) -> Result<Vec<DetectedObjectInput>, CoreError> {
        assert!(input.width > 0 && input.height > 0);
        assert_eq!(
            input.pixels.len(),
            (input.width * input.height) as usize * input.pixel_format.bytes_per_pixel()
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.results.clone())
    }
}

#[test]
fn exit_criteria_multi_select_batch_blur_single_undo_and_duplicate_avoidance() {
    let root = temp_test_dir("photo-m7-batch-blur");
    let photo_path = root.join("CROWD_001.jpg");
    std::fs::write(&photo_path, encode_solid_jpeg(320, 240, [110, 120, 130])).unwrap();

    let mut ctrl = AppController::new(root.join("data")).unwrap();
    ctrl.create_project("Press Conference").unwrap();
    let imp = ctrl
        .import_photos(&[photo_path], ImportMode::ReferenceInPlace)
        .unwrap();
    let photo_id = imp.imported[0].id.clone();
    ctrl.open_tab(&photo_id).unwrap();

    // Submit face detections from Apple Vision + license plate & custom badge from Core ML.
    ctrl.submit_detections(
        &photo_id,
        "apple.vision.face",
        "vn-rev3",
        &[
            DetectedObjectInput {
                id: Some("face-1".into()),
                kind: DetectedObjectKind::Face,
                bounding_box: NormalizedRect {
                    x: 0.15,
                    y: 0.20,
                    width: 0.12,
                    height: 0.16,
                },
                confidence: 0.98,
            },
            DetectedObjectInput {
                id: Some("face-2".into()),
                kind: DetectedObjectKind::Face,
                bounding_box: NormalizedRect {
                    x: 0.45,
                    y: 0.22,
                    width: 0.14,
                    height: 0.18,
                },
                confidence: 0.95,
            },
            DetectedObjectInput {
                id: Some("face-3".into()),
                kind: DetectedObjectKind::Face,
                bounding_box: NormalizedRect {
                    x: 0.72,
                    y: 0.25,
                    width: 0.12,
                    height: 0.16,
                },
                confidence: 0.89,
            },
        ],
    )
    .unwrap();

    let projected = ctrl
        .submit_detections(
            &photo_id,
            "apple.coreml.plate",
            "plate-v1",
            &[
                DetectedObjectInput {
                    id: Some("plate-1".into()),
                    kind: DetectedObjectKind::LicensePlate,
                    bounding_box: NormalizedRect {
                        x: 0.30,
                        y: 0.75,
                        width: 0.20,
                        height: 0.08,
                    },
                    confidence: 0.94,
                },
                DetectedObjectInput {
                    id: Some("badge-1".into()),
                    kind: DetectedObjectKind::Custom(" Press Badge ".into()),
                    bounding_box: NormalizedRect {
                        x: 0.48,
                        y: 0.50,
                        width: 0.08,
                        height: 0.06,
                    },
                    confidence: 0.82,
                },
            ],
        )
        .unwrap();
    assert_eq!(projected.len(), 5);
    assert!(projected.iter().any(|p| {
        p.detection.id == "badge-1"
            && p.detection.kind == DetectedObjectKind::Custom("Press Badge".into())
    }));

    // Multi-select workflow: select all faces, add plates, toggle off face-2, verify subset.
    let sel_faces = ctrl
        .select_all_by_kind(&photo_id, &DetectedObjectKind::Face)
        .unwrap();
    assert_eq!(sel_faces, vec!["face-1", "face-2", "face-3"]);

    let sel_plus_plates = ctrl
        .select_all_by_kind(&photo_id, &DetectedObjectKind::LicensePlate)
        .unwrap();
    assert_eq!(sel_plus_plates, vec!["face-1", "face-2", "face-3", "plate-1"]);

    assert!(!ctrl.toggle_detection_selection(&photo_id, "face-2").unwrap());
    assert_eq!(
        ctrl.selected_detection_ids(&photo_id).unwrap(),
        vec!["face-1", "face-3", "plate-1"]
    );

    // Clear selection works cleanly.
    ctrl.clear_detection_selection(&photo_id).unwrap();
    assert!(ctrl.selected_detection_ids(&photo_id).unwrap().is_empty());

    // Re-select subset (face-1, face-3, plate-1) and apply batch blur with padding=0.10.
    ctrl.set_detection_selection(
        &photo_id,
        &["face-1".into(), "face-3".into(), "plate-1".into()],
    )
    .unwrap();

    let batch = ctrl
        .create_blur_layers_from_selection(&photo_id, 0.85, 0.80, 0.10)
        .unwrap();
    assert_eq!(batch.created_layers.len(), 3);
    assert!(batch.updated_layers.is_empty());
    assert!(batch.skipped_duplicate_detection_ids.is_empty());
    assert!(batch.skipped_outside_crop_detection_ids.is_empty());
    // Selection cleared automatically after apply.
    assert!(ctrl.selected_detection_ids(&photo_id).unwrap().is_empty());

    // Single undoable transaction!
    let hist = ctrl.history_state(&photo_id).unwrap();
    assert_eq!(hist.undo_count, 1);
    assert_eq!(hist.next_undo_label.as_deref(), Some("Blur Detected Objects"));

    // Verify exact padded coordinates, border_radius, intensity, and source_detection_id links.
    let graph = ctrl.get_edit_graph(&photo_id).unwrap();
    assert_eq!(graph.layers.len(), 4); // SourcePhoto + 3 BlurRegions
    let face1_layer = graph
        .layers
        .iter()
        .find_map(|l| match &l.kind {
            LayerKind::BlurRegion(b) if b.source_detection_id.as_deref() == Some("face-1") => {
                Some(b)
            }
            _ => None,
        })
        .expect("face-1 blur layer");
    assert!((face1_layer.border_radius - 0.85).abs() < 1e-6);
    assert!((face1_layer.intensity - 0.80).abs() < 1e-6);
    // face-1 was (0.15, 0.20, 0.12, 0.16); padding=0.10 expands each side by 0.012 / 0.016.
    assert!((face1_layer.bounds.x - 0.138).abs() < 1e-5);
    assert!((face1_layer.bounds.y - 0.184).abs() < 1e-5);
    assert!((face1_layer.bounds.width - 0.144).abs() < 1e-5);
    assert!((face1_layer.bounds.height - 0.192).abs() < 1e-5);

    // Projected detections now report `linked_blur_layer_id` for the 3 blurred objects.
    let proj_after = ctrl.projected_detections(&photo_id).unwrap();
    let linked_count = proj_after
        .iter()
        .filter(|p| p.linked_blur_layer_id.is_some())
        .count();
    assert_eq!(linked_count, 3);

    // Duplicate avoidance: selecting face-1 (already linked) + face-2 (new) only creates face-2!
    ctrl.set_detection_selection(&photo_id, &["face-1".into(), "face-2".into()])
        .unwrap();
    let batch2 = ctrl
        .create_blur_layers_from_selection(&photo_id, 1.0, 0.90, 0.0)
        .unwrap();
    assert_eq!(batch2.created_layers.len(), 1);
    assert_eq!(batch2.skipped_duplicate_detection_ids, vec!["face-1"]);
    assert_eq!(ctrl.get_edit_graph(&photo_id).unwrap().layers.len(), 5);
    assert_eq!(ctrl.history_state(&photo_id).unwrap().undo_count, 2);

    // Updating existing linked layers in-place when requested.
    ctrl.set_detection_selection(&photo_id, &["face-1".into()])
        .unwrap();
    let updated_batch = ctrl
        .create_blur_layers_from_selection_with_options(
            &photo_id,
            BatchBlurOptions {
                border_radius: 0.4,
                intensity: 0.95,
                padding: 0.0,
                link_to_detection: true,
                update_existing_linked: true,
                clear_selection_after: true,
            },
        )
        .unwrap();
    assert!(updated_batch.created_layers.is_empty());
    assert_eq!(updated_batch.updated_layers.len(), 1);
    assert_eq!(ctrl.get_edit_graph(&photo_id).unwrap().layers.len(), 5);

    // Single undo reverses each batch atomically!
    ctrl.undo(&photo_id).unwrap(); // undo update
    ctrl.undo(&photo_id).unwrap(); // undo face-2
    assert_eq!(ctrl.get_edit_graph(&photo_id).unwrap().layers.len(), 4);
    ctrl.undo(&photo_id).unwrap(); // undo initial 3-layer batch in ONE step!
    assert_eq!(ctrl.get_edit_graph(&photo_id).unwrap().layers.len(), 1);
    ctrl.redo(&photo_id).unwrap(); // redo restores all 3 layers in ONE step!
    assert_eq!(ctrl.get_edit_graph(&photo_id).unwrap().layers.len(), 4);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn exit_criteria_detections_remain_aligned_under_crop_rotate_and_straighten_pixel_verified() {
    let root = temp_test_dir("photo-m7-alignment");
    let (w, h) = (400u32, 300u32);

    // Paint two crisp high-contrast checkerboard targets in known oriented source space,
    // plus a third corner target that will be cropped out!
    let target_face = NormalizedRect {
        x: 0.28,
        y: 0.28,
        width: 0.16,
        height: 0.20,
    };
    let target_plate = NormalizedRect {
        x: 0.56,
        y: 0.58,
        width: 0.18,
        height: 0.12,
    };
    let target_offcrop = NormalizedRect {
        x: 0.01,
        y: 0.01,
        width: 0.05,
        height: 0.05,
    };

    let photo_path = root.join("TARGETS.jpg");
    std::fs::write(
        &photo_path,
        encode_checkerboard_targets_jpeg(w, h, &[target_face, target_plate, target_offcrop]),
    )
    .unwrap();

    let mut ctrl = AppController::new(root.join("data")).unwrap();
    ctrl.create_project("Alignment Shoot").unwrap();
    let imp = ctrl
        .import_photos(&[photo_path], ImportMode::ReferenceInPlace)
        .unwrap();
    let photo_id = imp.imported[0].id.clone();

    // Submit detections in oriented source coordinates.
    ctrl.submit_detections(
        &photo_id,
        "apple.vision.combined",
        "v1",
        &[
            DetectedObjectInput {
                id: Some("det-face".into()),
                kind: DetectedObjectKind::Face,
                bounding_box: target_face,
                confidence: 0.99,
            },
            DetectedObjectInput {
                id: Some("det-plate".into()),
                kind: DetectedObjectKind::LicensePlate,
                bounding_box: target_plate,
                confidence: 0.96,
            },
            DetectedObjectInput {
                id: Some("det-offcrop".into()),
                kind: DetectedObjectKind::Face,
                bounding_box: target_offcrop,
                confidence: 0.91,
            },
        ],
    )
    .unwrap();

    // Apply a demanding combined transform: tight crop + 90° CW rotation + 12° straighten!
    let geom = CropAndStraighten {
        crop: NormalizedRect {
            x: 0.12,
            y: 0.12,
            width: 0.76,
            height: 0.76,
        },
        straighten_deg: 12.0,
        quarter_turns: 1,
        aspect_ratio_lock: None,
    };
    ctrl.update_crop_and_straighten(&photo_id, geom).unwrap();

    // Verify off-crop detection is marked invisible while visible ones carry exact 12° alignment.
    let projected = ctrl.projected_detections(&photo_id).unwrap();
    let p_face = projected.iter().find(|p| p.detection.id == "det-face").unwrap();
    let p_plate = projected.iter().find(|p| p.detection.id == "det-plate").unwrap();
    let p_off = projected.iter().find(|p| p.detection.id == "det-offcrop").unwrap();

    assert!(p_face.is_visible_in_crop);
    assert!(p_plate.is_visible_in_crop);
    assert!(!p_off.is_visible_in_crop);
    assert!(p_off.canvas_bounds.is_none());
    assert!((p_face.rotation_deg - 12.0).abs() < 1e-5);
    assert!((p_plate.rotation_deg - 12.0).abs() < 1e-5);

    // `select_all_by_kind(Face)` only selects the visible face, skipping the cropped-out face!
    let selected_faces = ctrl
        .select_all_by_kind(&photo_id, &DetectedObjectKind::Face)
        .unwrap();
    assert_eq!(selected_faces, vec!["det-face"]);

    // Render cropped/straightened photo BEFORE applying blur.
    let render_opts = RenderOptions {
        pixel_format: PixelFormat::Rgb8,
        max_long_edge: None,
        resample_filter: ResampleFilter::Lanczos3,
        apply_edits: true,
    };
    let before_blur = ctrl.render_photo(&photo_id, &render_opts).unwrap();

    let face_center_u = p_face.oriented_bounds.unwrap().x + p_face.oriented_bounds.unwrap().width * 0.5;
    let face_center_v = p_face.oriented_bounds.unwrap().y + p_face.oriented_bounds.unwrap().height * 0.5;
    let plate_center_u = p_plate.oriented_bounds.unwrap().x + p_plate.oriented_bounds.unwrap().width * 0.5;
    let plate_center_v = p_plate.oriented_bounds.unwrap().y + p_plate.oriented_bounds.unwrap().height * 0.5;

    // Before blur, BOTH projected centers sit directly over the high-contrast checkerboards!
    let face_std_before = local_contrast_stddev(&before_blur, face_center_u, face_center_v, 6);
    let plate_std_before = local_contrast_stddev(&before_blur, plate_center_u, plate_center_v, 5);
    assert!(
        face_std_before > 45.0,
        "expected sharp checkerboard at projected face center ({face_center_u}, {face_center_v}), got stddev={face_std_before}"
    );
    assert!(
        plate_std_before > 45.0,
        "expected sharp checkerboard at projected plate center ({plate_center_u}, {plate_center_v}), got stddev={plate_std_before}"
    );

    // Select ONLY the face (leave plate unblurred!) and apply blur.
    let batch = ctrl
        .create_blur_layers_from_selection(&photo_id, 0.2, 0.90, 0.05)
        .unwrap();
    assert_eq!(batch.created_layers.len(), 1);

    let after_blur = ctrl.render_photo(&photo_id, &render_opts).unwrap();
    let face_std_after = local_contrast_stddev(&after_blur, face_center_u, face_center_v, 6);
    let plate_std_after = local_contrast_stddev(&after_blur, plate_center_u, plate_center_v, 5);

    // The blurred face checkerboard collapses to smooth gray while the unblurred plate stays crisp!
    assert!(
        face_std_after < 15.0,
        "expected blurred face center stddev < 15.0, got {face_std_after} (before={face_std_before})"
    );
    assert!(
        (plate_std_after - plate_std_before).abs() < 1.0,
        "unselected plate must remain sharp (before={plate_std_before}, after={plate_std_after})"
    );

    // Now change CropAndStraighten AFTER blur layers exist and call `realign_detection_blur_layers`.
    let geom2 = CropAndStraighten {
        crop: NormalizedRect {
            x: 0.15,
            y: 0.15,
            width: 0.72,
            height: 0.72,
        },
        straighten_deg: -10.0,
        quarter_turns: 2,
        aspect_ratio_lock: None,
    };
    ctrl.update_crop_and_straighten(&photo_id, geom2).unwrap();
    let realigned = ctrl.realign_detection_blur_layers(&photo_id, 0.05).unwrap();
    assert_eq!(realigned.len(), 1);

    let proj2 = ctrl.projected_detections(&photo_id).unwrap();
    let p_face2 = proj2.iter().find(|p| p.detection.id == "det-face").unwrap();
    let fu2 = p_face2.oriented_bounds.unwrap().x + p_face2.oriented_bounds.unwrap().width * 0.5;
    let fv2 = p_face2.oriented_bounds.unwrap().y + p_face2.oriented_bounds.unwrap().height * 0.5;
    let after_realign = ctrl.render_photo(&photo_id, &render_opts).unwrap();
    let face_std_realigned = local_contrast_stddev(&after_realign, fu2, fv2, 6);
    assert!(
        face_std_realigned < 15.0,
        "realigned blur layer should blur rotated/cropped face center, got stddev={face_std_realigned}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn detection_cache_avoids_redundant_inference_across_tabs_and_restarts() {
    let root = temp_test_dir("photo-m7-cache");
    let p1 = root.join("IMG_1.jpg");
    let p2 = root.join("IMG_2.jpg");
    std::fs::write(&p1, encode_solid_jpeg(240, 160, [200, 100, 50])).unwrap();
    std::fs::write(&p2, encode_solid_jpeg(240, 160, [50, 100, 200])).unwrap();

    let data_dir = root.join("data");
    let mut ctrl = AppController::new(&data_dir).unwrap();
    let proj = ctrl.create_project("Cache Test").unwrap();
    let imp = ctrl
        .import_photos(&[p1, p2], ImportMode::ReferenceInPlace)
        .unwrap();
    let id1 = imp.imported[0].id.clone();
    let id2 = imp.imported[1].id.clone();
    let t1 = ctrl.open_tab(&id1).unwrap();
    let t2 = ctrl.open_tab(&id2).unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let face_v1 = MockCountingDetector {
        id: "apple.vision.face".into(),
        version: "rev3".into(),
        calls: Arc::clone(&calls),
        results: vec![DetectedObjectInput {
            id: Some("f1".into()),
            kind: DetectedObjectKind::Face,
            bounding_box: NormalizedRect {
                x: 0.3,
                y: 0.3,
                width: 0.2,
                height: 0.2,
            },
            confidence: 0.97,
        }],
    };

    // First run on photo 1 -> cache miss, runs inference.
    let run1 = ctrl.run_object_detector(&id1, &face_v1, false).unwrap();
    assert!(!run1.cache_hit);
    assert_eq!(run1.detector_objects.len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(ctrl
        .has_cached_detections(&id1, "apple.vision.face", "rev3")
        .unwrap());

    // Switch to tab 2, run empty detector (negative caching!).
    ctrl.activate_tab(&t2.id).unwrap();
    let empty_detector = MockCountingDetector {
        id: "apple.vision.face".into(),
        version: "rev3".into(),
        calls: Arc::clone(&calls),
        results: Vec::new(),
    };
    let run2 = ctrl.run_object_detector(&id2, &empty_detector, false).unwrap();
    assert!(!run2.cache_hit);
    assert!(run2.detector_objects.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Re-running on photo 2 hits negative cache (0 objects, 0 extra calls).
    let run2_again = ctrl.run_object_detector(&id2, &empty_detector, false).unwrap();
    assert!(run2_again.cache_hit);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Switch back to tab 1 -> cache hit, zero extra inference!
    ctrl.activate_tab(&t1.id).unwrap();
    let run1_cached = ctrl.run_object_detector(&id1, &face_v1, false).unwrap();
    assert!(run1_cached.cache_hit);
    assert_eq!(run1_cached.detector_objects.len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Restart controller from disk -> still a cache hit!
    drop(ctrl);
    let mut ctrl2 = AppController::new(&data_dir).unwrap();
    ctrl2.open_project(&proj.id).unwrap();
    let run1_after_restart = ctrl2.run_object_detector(&id1, &face_v1, false).unwrap();
    assert!(run1_after_restart.cache_hit);
    assert_eq!(run1_after_restart.detector_objects[0].id, "f1");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Upgrading detector version -> cache miss, replaces old version cleanly.
    let face_v2 = MockCountingDetector {
        id: "apple.vision.face".into(),
        version: "rev4".into(),
        calls: Arc::clone(&calls),
        results: vec![DetectedObjectInput {
            id: Some("f1-v4".into()),
            kind: DetectedObjectKind::Face,
            bounding_box: NormalizedRect {
                x: 0.31,
                y: 0.31,
                width: 0.2,
                height: 0.2,
            },
            confidence: 0.99,
        }],
    };
    let run_v2 = ctrl2.run_object_detector(&id1, &face_v2, false).unwrap();
    assert!(!run_v2.cache_hit);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(ctrl2.detections_for_photo(&id1).unwrap().len(), 1);
    assert_eq!(ctrl2.detections_for_photo(&id1).unwrap()[0].id, "f1-v4");

    // `force_rerun = true` bypasses cache on demand.
    let forced = ctrl2.run_object_detector(&id1, &face_v2, true).unwrap();
    assert!(!forced.cache_hit);
    assert_eq!(calls.load(Ordering::SeqCst), 4);

    let _ = std::fs::remove_dir_all(&root);
}
