use std::path::PathBuf;

use photo_core::{
    AppController, AspectRatioLock, BlurRegionLayer, CoreError, CropAndStraighten, EditTool,
    GestureUpdate, ImportMode, LayerKind, LightAndColor, NormalizedRect, PhotoAdjustments,
    PhotoEditGraph, PlacedImageLayer, ResizeAnchor, TabViewState, EXPOSURE_EV_MAX,
    MIN_OVERLAY_SIZE, PROJECT_SCHEMA_VERSION, SOURCE_LAYER_ID, STRAIGHTEN_DEG_MAX,
};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds a minimal valid JPEG with SOF0 dimensions so crop aspect math can inspect real width/height.
fn jpeg_with_dimensions(width: u16, height: u16, tag: u8) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    // SOF0: precision(1) + height(2) + width(2) + components(1) + 3*3
    out.extend_from_slice(&[0xFF, 0xC0]);
    out.extend_from_slice(&17u16.to_be_bytes());
    out.push(8);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.push(3);
    out.extend_from_slice(&[1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    // Comment with tag for distinct SHA-256
    out.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x03, tag]);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

struct TestFixture {
    root: PathBuf,
    data_dir: PathBuf,
    project_id: String,
    photo_ids: Vec<String>,
    source_files: Vec<(PathBuf, Vec<u8>)>,
}

fn setup_project_with_photos(prefix: &str, count: u8) -> TestFixture {
    let root = temp_dir(prefix);
    let data_dir = root.join("data");
    let src_dir = root.join("photos");
    std::fs::create_dir_all(&src_dir).unwrap();

    let mut source_files = Vec::new();
    let mut paths = Vec::new();
    for i in 0..count {
        let p = src_dir.join(format!("ENG_{i:03}.jpg"));
        let bytes = jpeg_with_dimensions(6000, 4000, i);
        std::fs::write(&p, &bytes).unwrap();
        paths.push(p.clone());
        source_files.push((p, bytes));
    }

    let mut ctrl = AppController::new(&data_dir).unwrap();
    let project = ctrl.create_project("Milestone 2 Shoot").unwrap();
    let report = ctrl
        .import_photos(&paths, ImportMode::ReferenceInPlace)
        .unwrap();
    assert_eq!(report.imported.len(), count as usize);
    let photo_ids = report.imported.into_iter().map(|p| p.id).collect();
    TestFixture {
        root,
        data_dir,
        project_id: project.id,
        photo_ids,
        source_files,
    }
}

#[test]
fn every_layer_operation_and_source_layer_protections() {
    let TestFixture {
        root,
        data_dir,
        project_id,
        photo_ids,
        source_files,
    } = setup_project_with_photos("photo-m2-layers", 1);
    let photo_id = &photo_ids[0];

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.open_project(&project_id).unwrap();
    let tab = ctrl.open_tab(photo_id).unwrap();

    // Unedited photo starts with only the bottom SourcePhoto layer.
    let initial = ctrl.get_edit_graph(photo_id).unwrap();
    assert_eq!(initial.schema_version, PROJECT_SCHEMA_VERSION);
    assert_eq!(initial.layers.len(), 1);
    assert_eq!(initial.layers[0].id, SOURCE_LAYER_ID);
    assert!(initial.is_unedited());

    // Source layer operations are protected against overlay-only mutations.
    assert!(matches!(
        ctrl.rename_layer(photo_id, SOURCE_LAYER_ID, "Renamed"),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.toggle_layer_visibility(photo_id, SOURCE_LAYER_ID),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.set_layer_visible(photo_id, SOURCE_LAYER_ID, false),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.duplicate_layer(photo_id, SOURCE_LAYER_ID),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.delete_layer(photo_id, SOURCE_LAYER_ID),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.move_overlay_layer(photo_id, SOURCE_LAYER_ID, 0.1, 0.1),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.resize_overlay_layer(photo_id, SOURCE_LAYER_ID, 0.5, 0.5, ResizeAnchor::Center),
        Err(CoreError::InvalidArgument(_))
    ));

    // Add BlurRegion #1 (with default auto-name) and PlacedImage #2.
    let blur1 = ctrl
        .add_blur_region(
            photo_id,
            None,
            BlurRegionLayer {
                bounds: NormalizedRect::new(0.2, 0.25, 0.15, 0.18),
                border_radius: 1.0,
                intensity: 0.85,
                rotation_deg: 10.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: Some("face-01".to_string()),
            },
        )
        .unwrap();
    assert_eq!(blur1.name, "Blur 1");
    assert!(blur1.visible);

    let logo = ctrl
        .add_placed_image(
            photo_id,
            Some("Channel 9 Logo"),
            PlacedImageLayer {
                asset_path: "assets/channel9.png".to_string(),
                bounds: NormalizedRect::new(0.75, 0.8, 0.2, 0.1),
                rotation_deg: 0.0,
                opacity: 0.9,
                aspect_locked: true,
            },
        )
        .unwrap();
    assert_eq!(logo.name, "Channel 9 Logo");

    // Path traversal or empty asset_path is rejected.
    assert!(matches!(
        ctrl.add_placed_image(
            photo_id,
            None,
            PlacedImageLayer {
                asset_path: "../etc/passwd".to_string(),
                bounds: NormalizedRect::new(0.1, 0.1, 0.2, 0.2),
                rotation_deg: 0.0,
                opacity: 1.0,
                aspect_locked: true,
            },
        ),
        Err(CoreError::InvalidArgument(_))
    ));

    // Rename blur1.
    let renamed = ctrl.rename_layer(photo_id, &blur1.id, "Bystander Face").unwrap();
    assert_eq!(renamed.name, "Bystander Face");
    assert!(matches!(
        ctrl.rename_layer(photo_id, &blur1.id, "   "),
        Err(CoreError::InvalidArgument(_))
    ));

    // Toggle and explicitly set visibility.
    let hidden = ctrl.toggle_layer_visibility(photo_id, &blur1.id).unwrap();
    assert!(!hidden.visible);
    let shown = ctrl.set_layer_visible(photo_id, &blur1.id, true).unwrap();
    assert!(shown.visible);

    // Update blur parameters & move overlay.
    let updated_blur = ctrl
        .update_blur_region(
            photo_id,
            &blur1.id,
            BlurRegionLayer {
                bounds: NormalizedRect::new(0.3, 0.3, 0.2, 0.2),
                border_radius: 0.5,
                intensity: 0.6,
                rotation_deg: -15.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: Some("face-01".to_string()),
            },
        )
        .unwrap();
    let moved_blur = ctrl.move_overlay_layer(photo_id, &blur1.id, 0.1, -0.05).unwrap();
    match (&updated_blur.kind, &moved_blur.kind) {
        (LayerKind::BlurRegion(b1), LayerKind::BlurRegion(b2)) => {
            assert_eq!(b1.intensity, 0.6);
            assert!((b2.bounds.x - 0.4).abs() < 1e-6);
            assert!((b2.bounds.y - 0.25).abs() < 1e-6);
            assert_eq!(b2.bounds.width, 0.2);
            assert_eq!(b2.bounds.height, 0.2);
        }
        _ => panic!("expected BlurRegion"),
    }

    // Duplicate blur1 -> inserted right above blur1 with fresh ID and detached source_detection_id.
    let dup = ctrl.duplicate_layer(photo_id, &blur1.id).unwrap();
    assert_ne!(dup.id, blur1.id);
    assert_eq!(dup.name, "Bystander Face Copy");
    if let LayerKind::BlurRegion(b) = &dup.kind {
        assert_eq!(b.source_detection_id, None);
    } else {
        panic!("expected BlurRegion duplicate");
    }

    // Current overlay order (bottom to top): [blur1, dup, logo].
    let graph = ctrl.get_edit_graph(photo_id).unwrap();
    let ids: Vec<&str> = graph.overlay_layers().iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, vec![blur1.id.as_str(), dup.id.as_str(), logo.id.as_str()]);

    // Reorder logo (index 2) to index 0 (directly above SourcePhoto).
    let reordered = ctrl.reorder_layer(photo_id, &logo.id, 0).unwrap();
    let ids_after: Vec<&str> = reordered
        .overlay_layers()
        .iter()
        .map(|l| l.id.as_str())
        .collect();
    assert_eq!(
        ids_after,
        vec![logo.id.as_str(), blur1.id.as_str(), dup.id.as_str()]
    );
    // Out of bounds reorder fails cleanly.
    assert!(matches!(
        ctrl.reorder_layer(photo_id, &logo.id, 10),
        Err(CoreError::InvalidArgument(_))
    ));

    // Select `dup` in the tab view state, then delete `dup` -> tab's selected_layer_id clears.
    ctrl.update_tab_view_state(
        &tab.id,
        TabViewState {
            active_tool: EditTool::Blur,
            zoom_scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            selected_layer_id: Some(dup.id.clone()),
        },
    )
    .unwrap();
    let after_del = ctrl.delete_layer(photo_id, &dup.id).unwrap();
    assert_eq!(after_del.overlay_layers().len(), 2);
    assert_eq!(ctrl.active_tab().unwrap().view_state.selected_layer_id, None);

    // Photo is flagged as edited and tab is marked dirty.
    assert!(ctrl.get_photo(photo_id).unwrap().has_edits);
    assert!(ctrl.active_tab().unwrap().is_dirty);

    // Zero source files were modified.
    for (path, bytes) in &source_files {
        assert_eq!(&std::fs::read(path).unwrap(), bytes);
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn aspect_ratio_preserving_resize_for_placed_images_and_locked_crop() {
    let TestFixture {
        root,
        data_dir,
        project_id,
        photo_ids,
        ..
    } = setup_project_with_photos("photo-m2-aspect", 1);
    let photo_id = &photo_ids[0];

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.open_project(&project_id).unwrap();

    // Add 2:1 aspect-locked placed logo.
    let logo = ctrl
        .add_placed_image(
            photo_id,
            Some("Watermark"),
            PlacedImageLayer {
                asset_path: "assets/watermark.png".to_string(),
                bounds: NormalizedRect::new(0.4, 0.4, 0.2, 0.1),
                rotation_deg: 0.0,
                opacity: 1.0,
                aspect_locked: true,
            },
        )
        .unwrap();

    // Resize via corner handle with non-proportional target -> preserves exact 2:1 ratio & pins TopLeft.
    let resized = ctrl
        .resize_overlay_layer(photo_id, &logo.id, 0.4, 0.35, ResizeAnchor::TopLeft)
        .unwrap();
    if let LayerKind::PlacedImage(p) = resized.kind {
        assert!((p.bounds.x - 0.4).abs() < 1e-5);
        assert!((p.bounds.y - 0.4).abs() < 1e-5);
        assert!(((p.bounds.width / p.bounds.height) - 2.0).abs() < 1e-5);
        assert!(p.bounds.x + p.bounds.width <= 1.0 + 1e-5);
        assert!(p.bounds.y + p.bounds.height <= 1.0 + 1e-5);
    } else {
        panic!("expected PlacedImage");
    }

    // Resize via update_placed_image while aspect_locked remains true -> ratio still preserved.
    let updated = ctrl
        .update_placed_image(
            photo_id,
            &logo.id,
            PlacedImageLayer {
                asset_path: "assets/watermark.png".to_string(),
                bounds: NormalizedRect::new(0.4, 0.4, 0.5, 0.1),
                rotation_deg: 12.0,
                opacity: 0.75,
                aspect_locked: true,
            },
        )
        .unwrap();
    if let LayerKind::PlacedImage(p) = updated.kind {
        assert!(((p.bounds.width / p.bounds.height) - 2.0).abs() < 1e-5);
        assert_eq!(p.rotation_deg, 12.0);
        assert_eq!(p.opacity, 0.75);
    } else {
        panic!("expected PlacedImage");
    }

    // Bounds that already keep the locked ratio are taken exactly as given (an anchored
    // handle drag near the edge must not be shifted by re-fitting).
    let near_edge = ctrl
        .update_placed_image(
            photo_id,
            &logo.id,
            PlacedImageLayer {
                asset_path: "assets/watermark.png".to_string(),
                bounds: NormalizedRect::new(0.7, 0.5, 0.3, 0.15),
                rotation_deg: 12.0,
                opacity: 0.75,
                aspect_locked: true,
            },
        )
        .unwrap();
    if let LayerKind::PlacedImage(p) = near_edge.kind {
        assert!((p.bounds.x - 0.7).abs() < 1e-5);
        assert!((p.bounds.y - 0.5).abs() < 1e-5);
        assert!((p.bounds.width - 0.3).abs() < 1e-5);
        assert!((p.bounds.height - 0.15).abs() < 1e-5);
    } else {
        panic!("expected PlacedImage");
    }

    // Unlock aspect ratio -> allows free non-proportional resize.
    ctrl.update_placed_image(
        photo_id,
        &logo.id,
        PlacedImageLayer {
            asset_path: "assets/watermark.png".to_string(),
            bounds: NormalizedRect::new(0.1, 0.1, 0.3, 0.3),
            rotation_deg: 0.0,
            opacity: 1.0,
            aspect_locked: false,
        },
    )
    .unwrap();
    let free = ctrl
        .resize_overlay_layer(photo_id, &logo.id, 0.5, 0.15, ResizeAnchor::TopLeft)
        .unwrap();
    if let LayerKind::PlacedImage(p) = free.kind {
        assert!((p.bounds.width - 0.5).abs() < 1e-5);
        assert!((p.bounds.height - 0.15).abs() < 1e-5);
    } else {
        panic!("expected PlacedImage");
    }

    // Crop aspect ratio lock on 6000x4000 (3:2) photo -> Square (1:1 in pixels) means
    // normalized width/height = 1.0 / 1.5 = 2/3!
    let squared = ctrl
        .set_crop_aspect_ratio_lock(photo_id, Some(AspectRatioLock::Square))
        .unwrap();
    let crop = squared.source_adjustments().geometry.crop;
    assert!(((crop.width * 6000.0) - (crop.height * 4000.0)).abs() < 1.0);

    // Resizing locked crop preserves 1:1 pixel squareness.
    let resized_crop = ctrl
        .resize_crop(photo_id, 0.4, 0.9, ResizeAnchor::Center)
        .unwrap()
        .source_adjustments()
        .geometry
        .crop;
    assert!(((resized_crop.width * 6000.0) - (resized_crop.height * 4000.0)).abs() < 1.0);

    // Quarter-turn rotation steps wrap cleanly 0..=3.
    let rot1 = ctrl.rotate_photo_quarter_turn(photo_id, true).unwrap();
    assert_eq!(rot1.source_adjustments().geometry.quarter_turns, 1);
    let rot0 = ctrl.rotate_photo_quarter_turn(photo_id, false).unwrap();
    assert_eq!(rot0.source_adjustments().geometry.quarter_turns, 0);
    // Turning back restores the exact framing.
    let back = rot0.source_adjustments().geometry.crop;
    assert!((back.x - resized_crop.x).abs() < 1e-5 && (back.y - resized_crop.y).abs() < 1e-5);
    assert!((back.width - resized_crop.width).abs() < 1e-5);
    assert!((back.height - resized_crop.height).abs() < 1e-5);

    // The crop and a fixed aspect lock turn with the image: a 3:2 landscape crop of the
    // left-top region becomes a 2:3 portrait crop of the same pixels (now at the top-right).
    let geometry = CropAndStraighten {
        crop: NormalizedRect::new(0.0, 0.0, 0.5, 0.25),
        straighten_deg: 3.0,
        quarter_turns: 0,
        aspect_ratio_lock: Some(AspectRatioLock::Ratio3x2),
    };
    ctrl.update_crop_and_straighten(photo_id, geometry).unwrap();
    let turned = ctrl
        .rotate_photo_quarter_turn(photo_id, true)
        .unwrap()
        .source_adjustments()
        .geometry;
    assert_eq!(turned.quarter_turns, 1);
    assert_eq!(turned.straighten_deg, 3.0);
    assert!((turned.crop.x - 0.75).abs() < 1e-6 && turned.crop.y.abs() < 1e-6);
    assert!((turned.crop.width - 0.25).abs() < 1e-6 && (turned.crop.height - 0.5).abs() < 1e-6);
    assert_eq!(
        turned.aspect_ratio_lock,
        Some(AspectRatioLock::Custom {
            width: 2.0,
            height: 3.0
        })
    );
    let untouched = ctrl
        .rotate_photo_quarter_turn(photo_id, false)
        .unwrap()
        .source_adjustments()
        .geometry;
    assert_eq!(untouched.crop, geometry.crop);
    assert_eq!(untouched.aspect_ratio_lock, Some(AspectRatioLock::Ratio3x2));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn gesture_coalescing_undo_redo_branching_reset_and_before_after() {
    let TestFixture {
        root,
        data_dir,
        project_id,
        photo_ids,
        ..
    } = setup_project_with_photos("photo-m2-history", 2);
    let photo_a = &photo_ids[0];
    let photo_b = &photo_ids[1];

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.open_project(&project_id).unwrap();
    ctrl.open_tab(photo_a).unwrap();

    // 1. Gesture coalescing: 20 rapid exposure updates produce ONE undo entry.
    let gesture_id = ctrl.begin_gesture(photo_a, "Exposure Slider").unwrap();
    assert!(!gesture_id.is_empty());
    assert!(ctrl.history_state(photo_a).unwrap().has_active_gesture);

    // Starting a second gesture while one is active fails cleanly.
    assert!(matches!(
        ctrl.begin_gesture(photo_a, "Overlap"),
        Err(CoreError::InvalidArgument(_))
    ));

    for step in 1..=20 {
        let ev = (step as f32) * 0.1;
        ctrl.update_gesture(
            photo_a,
            GestureUpdate::LightAndColor(LightAndColor {
                exposure_ev: ev,
                ..Default::default()
            }),
        )
        .unwrap();
    }
    // Live edit state is already updated before commit.
    assert!((ctrl.get_edit_graph(photo_a).unwrap().source_adjustments().light_and_color.exposure_ev - 2.0).abs() < 1e-5);
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 0);

    // Commit records exactly 1 undo entry.
    assert!(ctrl.commit_gesture(photo_a).unwrap());
    let h1 = ctrl.history_state(photo_a).unwrap();
    assert!(!h1.has_active_gesture);
    assert!(h1.can_undo);
    assert!(!h1.can_redo);
    assert_eq!(h1.undo_count, 1);
    assert_eq!(h1.next_undo_label.as_deref(), Some("Exposure Slider"));

    // 2. Gesture coalescing for resizing a blur region handle.
    let blur = ctrl
        .add_blur_region(
            photo_a,
            Some("Plate"),
            BlurRegionLayer {
                bounds: NormalizedRect::new(0.3, 0.6, 0.2, 0.08),
                border_radius: 0.2,
                intensity: 0.9,
                rotation_deg: 0.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: None,
            },
        )
        .unwrap();
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 2);

    ctrl.begin_gesture(photo_a, "Resize Blur").unwrap();
    for i in 1..=10 {
        ctrl.update_gesture(
            photo_a,
            GestureUpdate::ResizeLayer {
                layer_id: blur.id.clone(),
                target_width: 0.2 + (i as f32) * 0.02,
                target_height: 0.08 + (i as f32) * 0.005,
                anchor: ResizeAnchor::TopLeft,
            },
        )
        .unwrap();
    }
    assert!(ctrl.commit_gesture(photo_a).unwrap());
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 3);

    // 3. Cancel gesture reverts live state without touching undo/redo history.
    ctrl.begin_gesture(photo_a, "Canceled Drag").unwrap();
    ctrl.update_gesture(
        photo_a,
        GestureUpdate::LightAndColor(LightAndColor {
            exposure_ev: -4.0,
            ..Default::default()
        }),
    )
    .unwrap();
    let canceled = ctrl.cancel_gesture(photo_a).unwrap();
    assert!((canceled.source_adjustments().light_and_color.exposure_ev - 2.0).abs() < 1e-5);
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 3);

    // 4. Before/After snapshot is strictly read-only and does not mutate history or revisions.
    let rev_before = ctrl.revisions();
    let hist_before = ctrl.history_state(photo_a).unwrap();
    let snap = ctrl.get_before_after_snapshot(photo_a).unwrap();
    assert!(snap.has_edits);
    assert!(snap.before.is_unedited());
    assert_eq!(snap.after, ctrl.get_edit_graph(photo_a).unwrap());
    assert_eq!(ctrl.revisions(), rev_before);
    assert_eq!(ctrl.history_state(photo_a).unwrap(), hist_before);

    // 5. Undo/Redo branching:
    // Undo "Resize Blur" -> undo_count=2, redo_count=1.
    let after_undo1 = ctrl.undo(photo_a).unwrap().expect("should undo resize");
    if let LayerKind::BlurRegion(b) = &after_undo1.overlay_layers()[0].kind {
        assert!((b.bounds.width - 0.2).abs() < 1e-5);
    } else {
        panic!("expected blur");
    }
    assert_eq!(ctrl.history_state(photo_a).unwrap().redo_count, 1);

    // No-op gesture does NOT clear redo stack.
    ctrl.begin_gesture(photo_a, "No-Op").unwrap();
    assert!(!ctrl.commit_gesture(photo_a).unwrap());
    assert_eq!(ctrl.history_state(photo_a).unwrap().redo_count, 1);

    // New edit branches history and clears redo stack!
    ctrl.update_light_and_color(
        photo_a,
        LightAndColor {
            exposure_ev: 2.0,
            contrast: 0.35,
            ..Default::default()
        },
    )
    .unwrap();
    let h_branched = ctrl.history_state(photo_a).unwrap();
    assert!(!h_branched.can_redo);
    assert_eq!(h_branched.redo_count, 0);
    assert_eq!(h_branched.undo_count, 3);

    // 6. Per-photo isolation: editing photo_b leaves photo_a's history completely untouched.
    ctrl.update_light_and_color(
        photo_b,
        LightAndColor {
            temperature: -0.5,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ctrl.history_state(photo_b).unwrap().undo_count, 1);
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 3);
    assert!(ctrl.undo(photo_b).unwrap().unwrap().is_unedited());
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 3);

    // 7. Reset-to-original is a single undoable transaction.
    let reset_graph = ctrl.reset_photo_edits(photo_a).unwrap();
    assert!(reset_graph.is_unedited());
    assert!(!ctrl.get_photo(photo_a).unwrap().has_edits);
    assert!(!ctrl.get_before_after_snapshot(photo_a).unwrap().has_edits);
    assert_eq!(ctrl.history_state(photo_a).unwrap().undo_count, 4);
    assert_eq!(
        ctrl.history_state(photo_a).unwrap().next_undo_label.as_deref(),
        Some("Reset to Original")
    );

    // Undoing reset restores all source adjustments + overlay layers.
    let restored = ctrl.undo(photo_a).unwrap().expect("undo reset");
    assert!(!restored.is_unedited());
    assert_eq!(restored.overlay_layers().len(), 1);
    assert!((restored.source_adjustments().light_and_color.contrast - 0.35).abs() < 1e-5);
    assert!(ctrl.get_photo(photo_a).unwrap().has_edits);

    // Redoing reset brings it back to unedited.
    let re_reset = ctrl.redo(photo_a).unwrap().expect("redo reset");
    assert!(re_reset.is_unedited());

    // Undo reset again, then undo all the way back to initial state; extra undo returns Ok(None).
    ctrl.undo(photo_a).unwrap();
    ctrl.undo(photo_a).unwrap();
    ctrl.undo(photo_a).unwrap();
    let back_to_zero = ctrl.undo(photo_a).unwrap().unwrap();
    assert!(back_to_zero.is_unedited());
    assert_eq!(ctrl.undo(photo_a).unwrap(), None);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn persistence_json_roundtrip_and_bounds_validation_across_reopen() {
    let TestFixture {
        root,
        data_dir,
        project_id,
        photo_ids,
        source_files,
    } = setup_project_with_photos("photo-m2-persist", 1);
    let photo_id = &photo_ids[0];

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.open_project(&project_id).unwrap();

    // Apply out-of-bounds values and verify strict clamping.
    let adjusted = ctrl
        .update_source_adjustments(
            photo_id,
            PhotoAdjustments {
                geometry: CropAndStraighten {
                    crop: NormalizedRect::new(-0.2, 0.1, 1.5, 0.8),
                    straighten_deg: 90.0,
                    quarter_turns: 5,
                    aspect_ratio_lock: Some(AspectRatioLock::Ratio16x9),
                },
                light_and_color: LightAndColor {
                    exposure_ev: 12.0,
                    contrast: -3.0,
                    highlights: 0.4,
                    shadows: 0.6,
                    temperature: -0.25,
                    tint: 0.15,
                },
            },
        )
        .unwrap();
    assert_eq!(adjusted.source_adjustments().light_and_color.exposure_ev, EXPOSURE_EV_MAX);
    assert_eq!(adjusted.source_adjustments().geometry.straighten_deg, STRAIGHTEN_DEG_MAX);
    assert_eq!(adjusted.source_adjustments().geometry.quarter_turns, 1);

    ctrl.add_blur_region(
        photo_id,
        Some("Face"),
        BlurRegionLayer {
            bounds: NormalizedRect::new(0.25, 0.25, 0.0001, 0.2),
            border_radius: 2.0,
            intensity: 0.8,
            rotation_deg: 405.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: Some("det-99".to_string()),
        },
    )
    .unwrap();

    ctrl.add_placed_image(
        photo_id,
        Some("Logo"),
        PlacedImageLayer {
            asset_path: "assets/news.png".to_string(),
            bounds: NormalizedRect::new(0.8, 0.85, 0.15, 0.1),
            rotation_deg: -10.0,
            opacity: 0.9,
            aspect_locked: true,
        },
    )
    .unwrap();

    let saved_graph = ctrl.get_edit_graph(photo_id).unwrap();
    if let LayerKind::BlurRegion(b) = &saved_graph.overlay_layers()[0].kind {
        assert_eq!(b.bounds.width, MIN_OVERLAY_SIZE);
        assert_eq!(b.border_radius, 1.0);
        assert_eq!(b.rotation_deg, 45.0);
    } else {
        panic!("expected BlurRegion");
    }

    // Standalone JSON round-trip check.
    let json = saved_graph.to_json().unwrap();
    let parsed = PhotoEditGraph::from_json(&json).unwrap();
    assert_eq!(parsed, saved_graph);

    // Full disk round-trip via fresh AppController.
    let mut reopened = AppController::new(&data_dir).unwrap();
    reopened.open_project(&project_id).unwrap();
    assert!(reopened.get_photo(photo_id).unwrap().has_edits);
    assert_eq!(reopened.get_edit_graph(photo_id).unwrap(), saved_graph);

    // Tamper manifest with future edit graph schema_version -> rejected cleanly on open_project.
    let manifest_path = data_dir
        .join("projects")
        .join(&project_id)
        .join("manifest.json");
    let mut manifest_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest_json["photo_edits"][photo_id]["schema_version"] =
        serde_json::json!(PROJECT_SCHEMA_VERSION + 5);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    assert!(matches!(
        reopened.open_project(&project_id),
        Err(CoreError::UnsupportedSchemaVersion { found, supported })
            if found == PROJECT_SCHEMA_VERSION + 5 && supported == PROJECT_SCHEMA_VERSION
    ));

    // Verify original source file remained untouched.
    for (path, bytes) in &source_files {
        assert_eq!(&std::fs::read(path).unwrap(), bytes);
    }

    let _ = std::fs::remove_dir_all(&root);
}
