//! Milestone 5 — IPTC Metadata & Newsroom JPEG Export.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use photo_core::export::exif::build_exif_app1_payload;
use photo_core::export::jpeg::{splice_metadata_segments, JpegSegment};
use photo_core::{
    read_jpeg_metadata, sha256_hex, AppController, CaptureExif, CoreError, CropAndStraighten,
    ExportCollisionPolicy, ExportEventKind, ExportItemStatus, ExportOutcome, ExportPreset,
    ImportMode, IptcMetadata, IptcMetadataPatch, NormalizedRect, PhotoFilter,
};

fn temp_test_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn camera_capture() -> CaptureExif {
    CaptureExif {
        make: Some("NIKON CORPORATION".into()),
        model: Some("NIKON Z 9".into()),
        lens_make: Some("Nikon".into()),
        lens_model: Some("NIKKOR Z 24-120mm f/4 S".into()),
        date_time: Some("2026:12:18 10:15:00".into()),
        date_time_original: Some("2026:12:18 09:30:15".into()),
        date_time_digitized: Some("2026:12:18 09:30:15".into()),
        offset_time_original: Some("+01:00".into()),
        exposure_time: Some((1, 1000)),
        f_number: Some((40, 10)),
        iso: Some(1600),
        focal_length: Some((85, 1)),
    }
}

/// Writes a camera-style JPEG (`width` x `height` stored pixels) with EXIF `orientation`
/// and capture metadata. A saturated red block marks the stored top-left corner.
fn write_source_jpeg(
    path: &Path,
    width: u32,
    height: u32,
    orientation: u16,
    capture: &CaptureExif,
) {
    let mut pixels = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            if x < width / 4 && y < height / 4 {
                pixels.extend_from_slice(&[230, 20, 20]);
            } else {
                let v = ((x + y) * 255 / (width + height)) as u8;
                pixels.extend_from_slice(&[v / 3, v, 255 - v]);
            }
        }
    }
    let mut base = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut base, 92);
    image::ImageEncoder::write_image(
        encoder,
        &pixels,
        width,
        height,
        image::ExtendedColorType::Rgb8,
    )
    .unwrap();

    let mut exif = build_exif_app1_payload(capture, width, height, "Camera Firmware 1.0");
    // Patch IFD0 Orientation (big-endian SHORT entry `01 12 00 03 00000001 <value>`).
    let pattern = [0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01];
    let pos = exif
        .windows(8)
        .position(|w| w == pattern)
        .expect("orientation entry");
    exif[pos + 8..pos + 10].copy_from_slice(&orientation.to_be_bytes());

    let jpeg = splice_metadata_segments(&base, &[JpegSegment::new(0xE1, exif)]).unwrap();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, jpeg).unwrap();
}

fn jpg_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn newsroom_metadata() -> IptcMetadata {
    IptcMetadata {
        caption: "  Demonstrators gather outside Christiansborg <Folketinget> in Copenhagen.\r\n\
                  Police estimate 5,000 \"peaceful\" participants & counting.\r\n\r\n\
                  Third paragraph — with em dash and ‘quotes’.  "
            .into(),
        byline: "Søren Ægidius Østergård".into(),
        credit: "Ritzau Scanpix / Agence France-Presse".into(),
        headline: "Mass protest in København".into(),
        city: "København".into(),
        country: "Danmark".into(),
        keywords: vec![
            "politik".into(),
            " Politik ".into(), // case-insensitive duplicate removed
            "demonstration".into(),
            "東京".into(),
        ],
    }
}

fn setup_project(name: &str, sources: &[PathBuf]) -> (AppController, PathBuf, Vec<String>) {
    let root = temp_test_dir(name);
    let mut ctrl = AppController::new(root.join("data")).unwrap();
    ctrl.create_project("Election Night").unwrap();
    let report = ctrl
        .import_photos(sources, ImportMode::ReferenceInPlace)
        .unwrap();
    assert_eq!(report.imported.len(), sources.len(), "{report:?}");
    let ids = report.imported.iter().map(|p| p.id.clone()).collect();
    (ctrl, root, ids)
}

#[test]
fn iptc_metadata_editing_batch_apply_and_persistence() {
    let root = temp_test_dir("m5-iptc-edit");
    let sources: Vec<PathBuf> = (0..4)
        .map(|i| {
            let p = root.join(format!("src/IMG_{i:04}.jpg"));
            write_source_jpeg(&p, 64, 48, 1, &camera_capture());
            p
        })
        .collect();
    let (mut ctrl, data_root, ids) = setup_project("m5-iptc-ctrl", &sources);

    // Single-photo edit is normalized (CRLF, trailing spaces, duplicate keywords).
    let rev0 = ctrl.revisions();
    let updated = ctrl
        .update_photo_metadata(&ids[0], newsroom_metadata())
        .unwrap();
    let m = &updated.metadata;
    assert!(m.caption.starts_with("Demonstrators gather"));
    assert_eq!(m.caption.lines().count(), 4);
    assert!(!m.caption.contains('\r'));
    assert!(m.caption.ends_with("‘quotes’."));
    assert_eq!(m.keywords, vec!["politik", "demonstration", "東京"]);
    let rev1 = ctrl.revisions();
    assert!(rev1.catalog > rev0.catalog && rev1.projects > rev0.projects);
    assert!(!updated.has_edits, "IPTC edits are not pixel edits");

    // Batch apply byline/credit to the selects only.
    ctrl.set_flagged(&ids[1..3], true).unwrap();
    let selects: Vec<String> = ctrl
        .list_photos(PhotoFilter::Selects)
        .into_iter()
        .map(|p| p.id)
        .collect();
    let patch = IptcMetadataPatch {
        byline: Some("Zoë Ñúñez-Łukasiewicz".into()),
        credit: Some("Reuters".into()),
        keywords: Some(vec!["election".into()]),
        append_keywords: true,
        ..Default::default()
    };
    assert_eq!(ctrl.apply_metadata_to_photos(&selects, &patch).unwrap(), 2);
    // Re-applying is a no-op and doesn't bump revisions.
    let rev2 = ctrl.revisions();
    assert_eq!(ctrl.apply_metadata_to_photos(&selects, &patch).unwrap(), 0);
    assert_eq!(ctrl.revisions(), rev2);
    for id in &selects {
        let m = ctrl.photo_metadata(id).unwrap();
        assert_eq!(m.byline, "Zoë Ñúñez-Łukasiewicz");
        assert_eq!(m.credit, "Reuters");
        assert_eq!(m.keywords, vec!["election"]);
    }
    assert_eq!(
        ctrl.photo_metadata(&ids[3]).unwrap(),
        IptcMetadata::default()
    );

    // Validation is all-or-nothing.
    let too_long = IptcMetadataPatch {
        credit: Some("x".repeat(photo_core::IPTC_FIELD_MAX_BYTES + 1)),
        ..Default::default()
    };
    assert!(matches!(
        ctrl.apply_metadata_to_photos(&ids, &too_long),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.apply_metadata_to_photos(&[ids[0].clone(), "missing".into()], &patch),
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(
        ctrl.photo_metadata(&ids[0]).unwrap().byline,
        "Søren Ægidius Østergård"
    );

    // Persisted across restart.
    let project_id = ctrl.active_project_id().unwrap().to_string();
    drop(ctrl);
    let mut reopened = AppController::new(data_root.join("data")).unwrap();
    reopened.open_project(&project_id).unwrap();
    assert_eq!(reopened.photo_metadata(&ids[0]).unwrap(), m.clone());
    assert_eq!(reopened.photo_metadata(&ids[1]).unwrap().credit, "Reuters");

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn export_presets_builtins_custom_and_persistence_across_restart() {
    let root = temp_test_dir("m5-presets");
    let mut ctrl = AppController::new(&root).unwrap();
    let ids: Vec<&str> = ctrl
        .export_presets()
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(ids, vec!["wire-standard", "fast-field", "full-res"]);
    let wire = ctrl.get_export_preset("wire-standard").unwrap().clone();
    assert_eq!((wire.max_long_edge_px, wire.jpeg_quality), (2048, 85));
    let field = ctrl.get_export_preset("fast-field").unwrap();
    assert_eq!((field.max_long_edge_px, field.jpeg_quality), (1600, 80));
    let full = ctrl.get_export_preset("full-res").unwrap();
    assert_eq!((full.max_long_edge_px, full.jpeg_quality), (0, 92));
    assert!(ctrl
        .export_presets()
        .iter()
        .all(|p| p.is_builtin && p.embed_iptc));

    let rev0 = ctrl.revisions().export_presets;
    let custom = ctrl
        .create_export_preset(ExportPreset {
            id: "ignored".into(),
            name: "  Instagram 1080  ".into(),
            max_long_edge_px: 1080,
            jpeg_quality: 90,
            embed_iptc: false,
            allow_upscale: true,
            preserve_camera_exif: false,
            is_builtin: true, // ignored
        })
        .unwrap();
    assert!(custom.id.starts_with("custom-"));
    assert_eq!(custom.name, "Instagram 1080");
    assert!(!custom.is_builtin);
    assert!(ctrl.revisions().export_presets > rev0);

    // Edit a built-in.
    ctrl.update_export_preset(ExportPreset {
        jpeg_quality: 88,
        name: "Wire (AP spec)".into(),
        ..wire.clone()
    })
    .unwrap();

    // Validation.
    for bad in [
        ExportPreset {
            jpeg_quality: 0,
            ..custom.clone()
        },
        ExportPreset {
            jpeg_quality: 101,
            ..custom.clone()
        },
        ExportPreset {
            name: " \n ".into(),
            ..custom.clone()
        },
        ExportPreset {
            max_long_edge_px: 8,
            ..custom.clone()
        },
        ExportPreset {
            max_long_edge_px: 70_000,
            ..custom.clone()
        },
    ] {
        assert!(matches!(
            ctrl.update_export_preset(bad),
            Err(CoreError::InvalidPreset(_))
        ));
    }
    assert!(matches!(
        ctrl.delete_export_preset("wire-standard"),
        Err(CoreError::InvalidPreset(_))
    ));
    assert!(matches!(
        ctrl.delete_export_preset("nope"),
        Err(CoreError::NotFound(_))
    ));

    // Survives restart.
    drop(ctrl);
    let mut ctrl = AppController::new(&root).unwrap();
    assert_eq!(ctrl.export_presets().len(), 4);
    let wire2 = ctrl.get_export_preset("wire-standard").unwrap();
    assert_eq!(
        (wire2.name.as_str(), wire2.jpeg_quality),
        ("Wire (AP spec)", 88)
    );
    assert_eq!(ctrl.get_export_preset(&custom.id).unwrap(), &custom);

    // Reset + delete also persist.
    assert_eq!(ctrl.reset_export_preset("wire-standard").unwrap(), wire);
    assert!(ctrl.reset_export_preset(&custom.id).is_err());
    ctrl.delete_export_preset(&custom.id).unwrap();
    drop(ctrl);
    let ctrl = AppController::new(&root).unwrap();
    assert_eq!(
        ctrl.export_presets(),
        photo_core::default_newsroom_presets().as_slice()
    );

    // A corrupt presets file falls back to built-ins instead of blocking startup.
    std::fs::write(root.join("export_presets.json"), b"{ not json").unwrap();
    let ctrl = AppController::new(&root).unwrap();
    assert_eq!(ctrl.export_presets().len(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn exported_jpeg_round_trips_iptc_xmp_and_preserves_camera_exif() {
    let root = temp_test_dir("m5-roundtrip");
    let src = root.join("card/DSC_4821.JPG");
    // Stored landscape 600x400 with EXIF orientation 6 (rotate 90° CW) -> oriented 400x600.
    write_source_jpeg(&src, 600, 400, 6, &camera_capture());
    let original_hash = sha256_hex(&std::fs::read(&src).unwrap());

    let (mut ctrl, data_root, ids) = setup_project("m5-roundtrip-ctrl", std::slice::from_ref(&src));
    let photo = ctrl.get_photo(&ids[0]).unwrap().clone();
    assert_eq!(
        (photo.width, photo.height, photo.exif_orientation),
        (400, 600, 6)
    );
    ctrl.update_photo_metadata(&ids[0], newsroom_metadata())
        .unwrap();
    let expected_meta = ctrl.photo_metadata(&ids[0]).unwrap();

    let dest = root.join("out");
    let outcome = ctrl
        .export_photo(
            &ids[0],
            "wire-standard",
            &dest,
            ExportCollisionPolicy::Uniquify,
        )
        .unwrap();
    let ExportOutcome::Written(file) = outcome else {
        panic!("expected written")
    };
    assert_eq!(file.file_name, "DSC_4821.jpg");
    assert_eq!(
        (file.width, file.height),
        (400, 600),
        "never upscaled, orientation baked in"
    );

    let bytes = std::fs::read(&file.output_path).unwrap();
    assert_eq!(bytes.len() as u64, file.byte_len);
    let meta = read_jpeg_metadata(&bytes).unwrap();
    assert_eq!((meta.width, meta.height), (400, 600));

    // IPTC IIM (UTF-8 declared, Photoshop digest in sync) and XMP both carry identical values.
    assert_eq!(meta.iptc.as_ref(), Some(&expected_meta));
    assert_eq!(meta.xmp.as_ref(), Some(&expected_meta));
    assert!(meta.iptc_declares_utf8);
    assert_eq!(meta.iptc_digest_matches, Some(true));
    assert_eq!(meta.iptc_date_created.as_deref(), Some("20261218"));
    assert_eq!(meta.iptc_time_created.as_deref(), Some("093015+0100"));
    assert_eq!(
        meta.xmp_date_created.as_deref(),
        Some("2026-12-18T09:30:15+01:00")
    );
    let packet = meta.xmp_packet.as_deref().unwrap();
    assert!(packet.contains("<dc:creator>") && packet.contains("<photoshop:Credit>"));
    assert!(
        packet.contains("Søren Ægidius Østergård"),
        "UTF-8 stored verbatim"
    );

    // Camera EXIF preserved; orientation normalized because pixels are already rotated.
    assert!(meta.has_exif);
    assert_eq!(meta.exif_orientation, 1);
    let exif = &meta.exif;
    let cam = camera_capture();
    assert_eq!(exif.make, cam.make);
    assert_eq!(exif.model, cam.model);
    assert_eq!(exif.lens_model, cam.lens_model);
    assert_eq!(exif.date_time_original, cam.date_time_original);
    assert_eq!(exif.offset_time_original, cam.offset_time_original);
    assert_eq!(exif.exposure_time, cam.exposure_time);
    assert_eq!(exif.f_number, cam.f_number);
    assert_eq!(exif.iso, cam.iso);
    assert_eq!(exif.focal_length, cam.focal_length);

    // Pixels are physically rotated: the stored top-left red block now sits top-right.
    let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert_eq!(decoded.dimensions(), (400, 600));
    let top_right = decoded.get_pixel(400 - 20, 20);
    let top_left = decoded.get_pixel(20, 20);
    assert!(
        top_right[0] > 180 && top_right[1] < 80,
        "red marker at top-right: {top_right:?}"
    );
    assert!(top_left[0] < 150, "top-left is gradient: {top_left:?}");

    // Edits are applied: crop to the left half -> 200x600.
    ctrl.update_crop_and_straighten(
        &ids[0],
        CropAndStraighten {
            crop: NormalizedRect {
                x: 0.0,
                y: 0.0,
                width: 0.5,
                height: 1.0,
            },
            ..Default::default()
        },
    )
    .unwrap();
    let ExportOutcome::Written(cropped) = ctrl
        .export_photo(&ids[0], "full-res", &dest, ExportCollisionPolicy::Uniquify)
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(cropped.file_name, "DSC_4821-2.jpg");
    assert!(cropped.renamed_for_collision);
    assert_eq!((cropped.width, cropped.height), (200, 600));
    let cropped_meta = read_jpeg_metadata(&std::fs::read(&cropped.output_path).unwrap()).unwrap();
    assert_eq!(cropped_meta.exif.lens_model, cam.lens_model);

    // A preset without IPTC/EXIF writes neither.
    let bare = ctrl
        .create_export_preset(ExportPreset {
            id: String::new(),
            name: "Bare".into(),
            max_long_edge_px: 0,
            jpeg_quality: 80,
            embed_iptc: false,
            allow_upscale: false,
            preserve_camera_exif: false,
            is_builtin: false,
        })
        .unwrap();
    let ExportOutcome::Written(bare_file) = ctrl
        .export_photo(&ids[0], &bare.id, &dest, ExportCollisionPolicy::Uniquify)
        .unwrap()
    else {
        panic!()
    };
    let bare_meta = read_jpeg_metadata(&std::fs::read(&bare_file.output_path).unwrap()).unwrap();
    assert!(bare_meta.iptc.is_none() && bare_meta.xmp.is_none() && !bare_meta.has_exif);

    // The original is untouched.
    assert_eq!(sha256_hex(&std::fs::read(&src).unwrap()), original_hash);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn resize_respects_long_edge_never_upscales_unless_requested_and_quality() {
    let root = temp_test_dir("m5-resize");
    let small = root.join("small.jpg");
    let large = root.join("large.jpg");
    write_source_jpeg(&small, 300, 200, 1, &CaptureExif::default());
    write_source_jpeg(&large, 2600, 1300, 1, &CaptureExif::default());
    let (mut ctrl, data_root, ids) = setup_project("m5-resize-ctrl", &[small, large]);
    let dest = root.join("out");
    let export = |ctrl: &AppController, id: &str, preset: &str| match ctrl
        .export_photo(id, preset, &dest, ExportCollisionPolicy::Uniquify)
        .unwrap()
    {
        ExportOutcome::Written(f) => f,
        other => panic!("{other:?}"),
    };

    let f = export(&ctrl, &ids[0], "wire-standard");
    assert_eq!((f.width, f.height), (300, 200));
    let f = export(&ctrl, &ids[1], "wire-standard");
    assert_eq!((f.width, f.height), (2048, 1024));
    let f = export(&ctrl, &ids[1], "fast-field");
    assert_eq!((f.width, f.height), (1600, 800));
    let f = export(&ctrl, &ids[1], "full-res");
    assert_eq!((f.width, f.height), (2600, 1300));

    let mut upscale = ctrl.get_export_preset("wire-standard").unwrap().clone();
    upscale.name = "Upscale 900".into();
    upscale.max_long_edge_px = 900;
    upscale.allow_upscale = true;
    let upscale = ctrl.create_export_preset(upscale).unwrap();
    let f = export(&ctrl, &ids[0], &upscale.id);
    assert_eq!((f.width, f.height), (900, 600));

    let mut low_q = ctrl.get_export_preset("full-res").unwrap().clone();
    low_q.name = "Low Q".into();
    low_q.jpeg_quality = 30;
    let low_q = ctrl.create_export_preset(low_q).unwrap();
    let hi = export(&ctrl, &ids[1], "full-res");
    let lo = export(&ctrl, &ids[1], &low_q.id);
    assert!(
        lo.byte_len < hi.byte_len,
        "Q30 {} < Q92 {}",
        lo.byte_len,
        hi.byte_len
    );

    assert!(matches!(
        ctrl.export_photo(
            &ids[0],
            "unknown-preset",
            &dest,
            ExportCollisionPolicy::Uniquify
        ),
        Err(CoreError::NotFound(_))
    ));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn batch_export_25_photos_reports_progress_and_handles_collisions() {
    let root = temp_test_dir("m5-batch");
    let mut sources = Vec::new();
    for i in 0..20 {
        let p = root.join(format!("card/NEWS_{i:03}.jpg"));
        write_source_jpeg(&p, 160, 120, 1, &camera_capture());
        sources.push(p);
    }
    // Five photos from different cards share the same file name.
    for card in 0..5 {
        let p = root.join(format!("card{card}/DUP.jpg"));
        write_source_jpeg(&p, 120, 160 + card * 4, 1, &camera_capture());
        sources.push(p);
    }
    let (mut ctrl, data_root, ids) = setup_project("m5-batch-ctrl", &sources);
    assert_eq!(ids.len(), 25);
    let patch = IptcMetadataPatch {
        byline: Some("Ana Lucía Gómez".into()),
        credit: Some("EFE".into()),
        caption: Some("Línea uno\nLigne deux".into()),
        ..Default::default()
    };
    ctrl.apply_metadata_to_photos(&ids, &patch).unwrap();

    let dest = root.join("export");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(
        dest.join("NEWS_000.jpg"),
        b"existing file from an earlier export",
    )
    .unwrap();

    let job = ctrl
        .start_export(&ids, "fast-field", &dest, ExportCollisionPolicy::Uniquify)
        .unwrap();
    let summary = ctrl
        .wait_for_export_job(job, Duration::from_secs(120))
        .expect("finishes");
    assert!(summary.is_finished && !summary.was_cancelled);
    assert_eq!(
        (summary.total, summary.completed, summary.failed),
        (25, 25, 0)
    );
    assert_eq!(summary.results.len(), 25);
    assert!(summary
        .results
        .iter()
        .enumerate()
        .all(|(i, r)| r.index == i as u32 && r.photo_id == ids[i]));

    // Progress events: 1 JobStarted, 25 PhotoStarted, 25 PhotoFinished (processed 1..=25), 1 JobFinished.
    let events: Vec<_> = ctrl
        .drain_export_events()
        .into_iter()
        .filter(|e| e.job_id == job)
        .collect();
    assert!(matches!(
        events.first().unwrap().kind,
        ExportEventKind::JobStarted
    ));
    assert!(matches!(
        events.last().unwrap().kind,
        ExportEventKind::JobFinished {
            was_cancelled: false
        }
    ));
    assert_eq!(events.last().unwrap().fraction(), 1.0);
    let started = events
        .iter()
        .filter(|e| matches!(e.kind, ExportEventKind::PhotoStarted { .. }))
        .count();
    let finished: Vec<u32> = events
        .iter()
        .filter(|e| matches!(e.kind, ExportEventKind::PhotoFinished { .. }))
        .map(|e| e.processed)
        .collect();
    assert_eq!(started, 25);
    assert_eq!(finished, (1..=25).collect::<Vec<u32>>());
    assert!(events.iter().all(|e| e.total == 25));

    // Collisions: the pre-existing file is untouched; duplicates get -N suffixes.
    assert_eq!(
        std::fs::read(dest.join("NEWS_000.jpg")).unwrap(),
        b"existing file from an earlier export"
    );
    let files = jpg_files(&dest);
    assert_eq!(files.len(), 26, "{files:?}");
    for name in [
        "NEWS_000-2.jpg",
        "DUP.jpg",
        "DUP-2.jpg",
        "DUP-3.jpg",
        "DUP-4.jpg",
        "DUP-5.jpg",
    ] {
        assert!(
            files.contains(&name.to_string()),
            "missing {name} in {files:?}"
        );
    }
    assert!(files.iter().all(|f| !f.ends_with(".partial")));
    for r in &summary.results {
        let ExportItemStatus::Completed(file) = &r.status else {
            panic!()
        };
        let meta = read_jpeg_metadata(&std::fs::read(&file.output_path).unwrap()).unwrap();
        let iptc = meta.iptc.unwrap();
        assert_eq!(
            (iptc.byline.as_str(), iptc.credit.as_str()),
            ("Ana Lucía Gómez", "EFE")
        );
        assert_eq!(iptc.caption, "Línea uno\nLigne deux");
        assert_eq!(meta.xmp.unwrap(), iptc);
    }

    // Skip policy leaves existing files alone and reports skips.
    let job = ctrl
        .start_export(&ids[..20], "fast-field", &dest, ExportCollisionPolicy::Skip)
        .unwrap();
    let skip = ctrl
        .wait_for_export_job(job, Duration::from_secs(60))
        .unwrap();
    assert_eq!((skip.skipped, skip.completed), (20, 0));
    assert_eq!(jpg_files(&dest).len(), 26);

    // Overwrite policy into the source folder never replaces catalog originals.
    let card = root.join("card");
    let before = sha256_hex(&std::fs::read(card.join("NEWS_001.jpg")).unwrap());
    let ExportOutcome::Written(f) = ctrl
        .export_photo(
            &ids[1],
            "fast-field",
            &card,
            ExportCollisionPolicy::Overwrite,
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(f.file_name, "NEWS_001-2.jpg");
    assert_eq!(
        sha256_hex(&std::fs::read(card.join("NEWS_001.jpg")).unwrap()),
        before
    );
    // ...while a plain previous export is atomically replaced.
    let ExportOutcome::Written(f2) = ctrl
        .export_photo(
            &ids[2],
            "fast-field",
            &dest,
            ExportCollisionPolicy::Overwrite,
        )
        .unwrap()
    else {
        panic!()
    };
    assert!(f2.replaced_existing && f2.file_name == "NEWS_002.jpg");

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn cancelling_batch_export_cleans_up_partial_files() {
    let root = temp_test_dir("m5-cancel");
    let sources: Vec<PathBuf> = (0..25)
        .map(|i| {
            let p = root.join(format!("card/BIG_{i:03}.jpg"));
            write_source_jpeg(&p, 1200, 800, 1, &camera_capture());
            p
        })
        .collect();
    let (ctrl, data_root, ids) = setup_project("m5-cancel-ctrl", &sources);
    let dest = root.join("export");

    let job = ctrl
        .start_export(&ids, "full-res", &dest, ExportCollisionPolicy::Uniquify)
        .unwrap();
    // Cancel as soon as the first photo finishes.
    let deadline = Instant::now() + Duration::from_secs(120);
    'wait: loop {
        for e in ctrl.drain_export_events() {
            if matches!(e.kind, ExportEventKind::PhotoFinished { .. }) {
                break 'wait;
            }
        }
        assert!(Instant::now() < deadline, "no progress");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(ctrl.cancel_export(job));
    let summary = ctrl
        .wait_for_export_job(job, Duration::from_secs(120))
        .unwrap();
    assert!(summary.is_finished && summary.was_cancelled);
    assert!(
        summary.completed >= 1 && summary.completed < 25,
        "{summary:?}"
    );
    assert_eq!(summary.processed(), 25);
    assert_eq!(
        summary.cancelled,
        25 - summary.completed - summary.failed - summary.skipped
    );
    assert!(
        !ctrl.cancel_export(job),
        "finished jobs cannot be cancelled"
    );

    let files = jpg_files(&dest);
    assert!(
        files.iter().all(|f| !f.contains(".partial")),
        "partial files left: {files:?}"
    );
    assert_eq!(files.len() as u32, summary.completed);
    for name in &files {
        let decoded = image::open(dest.join(name)).expect("every remaining export is complete");
        assert_eq!((decoded.width(), decoded.height()), (1200, 800));
    }
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn batch_reports_missing_sources_as_failures_and_continues() {
    let root = temp_test_dir("m5-missing");
    let sources: Vec<PathBuf> = (0..3)
        .map(|i| {
            let p = root.join(format!("card/P{i}.jpg"));
            write_source_jpeg(&p, 80, 60, 1, &CaptureExif::default());
            p
        })
        .collect();
    let (ctrl, data_root, ids) = setup_project("m5-missing-ctrl", &sources);
    std::fs::remove_file(&sources[1]).unwrap();
    let dest = root.join("export");
    let job = ctrl
        .start_export(
            &ids,
            "wire-standard",
            &dest,
            ExportCollisionPolicy::Uniquify,
        )
        .unwrap();
    let summary = ctrl
        .wait_for_export_job(job, Duration::from_secs(60))
        .unwrap();
    assert_eq!((summary.completed, summary.failed), (2, 1));
    assert!(matches!(
        summary.results[1].status,
        ExportItemStatus::Failed { .. }
    ));
    assert_eq!(jpg_files(&dest), vec!["P0.jpg", "P2.jpg"]);

    assert!(matches!(
        ctrl.start_export(&[], "wire-standard", &dest, ExportCollisionPolicy::Uniquify),
        Err(CoreError::InvalidArgument(_))
    ));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn export_status_tracks_edits_and_metadata_after_marking_exported() {
    let root = temp_test_dir("m5-export-status");
    let sources: Vec<PathBuf> = (0..2)
        .map(|i| {
            let p = root.join(format!("src/IMG_{i:04}.jpg"));
            write_source_jpeg(&p, 64, 48, 1, &camera_capture());
            p
        })
        .collect();
    let (mut ctrl, data_root, ids) = setup_project("m5-export-status-ctrl", &sources);
    let photo = |c: &AppController, id: &str| c.get_photo(id).unwrap().clone();

    assert!(!photo(&ctrl, &ids[0]).is_export_current);
    assert_eq!(photo(&ctrl, &ids[0]).exported_unix_secs, None);

    let rev0 = ctrl.revisions();
    assert_eq!(ctrl.mark_photos_exported(&ids).unwrap(), 2);
    assert!(ctrl.revisions().catalog > rev0.catalog);
    for id in &ids {
        let p = photo(&ctrl, id);
        assert!(p.is_export_current);
        assert!(p.exported_unix_secs.is_some());
    }
    assert!(matches!(
        ctrl.mark_photos_exported(&["missing".to_string()]),
        Err(CoreError::NotFound(_))
    ));

    // An edit makes the export outdated; undoing it makes it current again.
    let mut lc = photo_core::LightAndColor::default();
    lc.exposure_ev = 1.0;
    ctrl.update_light_and_color(&ids[0], lc).unwrap();
    assert!(photo(&ctrl, &ids[0]).has_edits);
    assert!(!photo(&ctrl, &ids[0]).is_export_current);
    ctrl.undo(&ids[0]).unwrap();
    assert!(photo(&ctrl, &ids[0]).is_export_current);

    // So does a caption change.
    ctrl.update_photo_metadata(&ids[1], newsroom_metadata()).unwrap();
    assert!(!photo(&ctrl, &ids[1]).is_export_current);

    // Re-exporting the edited photo marks it current; the state survives a restart.
    ctrl.update_light_and_color(&ids[0], lc).unwrap();
    ctrl.mark_photos_exported(&ids[..1]).unwrap();
    let project_id = ctrl.active_project_id().unwrap().to_string();
    drop(ctrl);
    let mut reopened = AppController::new(data_root.join("data")).unwrap();
    reopened.open_project(&project_id).unwrap();
    let p0 = reopened.get_photo(&ids[0]).unwrap();
    assert!(p0.has_edits && p0.is_export_current);
    let p1 = reopened.get_photo(&ids[1]).unwrap();
    assert!(!p1.is_export_current && p1.exported_unix_secs.is_some());

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}

#[test]
fn completed_flag_toggles_independently_and_persists() {
    let root = temp_test_dir("m5-completed");
    let sources: Vec<PathBuf> = (0..2)
        .map(|i| {
            let p = root.join(format!("src/IMG_{i:04}.jpg"));
            write_source_jpeg(&p, 64, 48, 1, &camera_capture());
            p
        })
        .collect();
    let (mut ctrl, data_root, ids) = setup_project("m5-completed-ctrl", &sources);
    assert!(!ctrl.get_photo(&ids[0]).unwrap().is_edit_completed);

    let rev0 = ctrl.revisions();
    assert!(ctrl.toggle_edit_completed(&ids[0]).unwrap());
    assert!(ctrl.revisions().catalog > rev0.catalog);
    let p0 = ctrl.get_photo(&ids[0]).unwrap();
    assert!(p0.is_edit_completed && !p0.is_flagged && !p0.has_edits);
    assert_eq!(ctrl.set_edit_completed(&ids, true).unwrap(), 1, "only the second changes");
    assert!(matches!(
        ctrl.set_edit_completed(&["missing".to_string()], true),
        Err(CoreError::NotFound(_))
    ));
    assert!(!ctrl.toggle_edit_completed(&ids[1]).unwrap());

    // The Completed filter and count follow the flag.
    let completed: Vec<String> = ctrl
        .list_photos(PhotoFilter::Completed)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(completed, vec![ids[0].clone()]);
    assert_eq!(ctrl.catalog_counts().completed, 1);

    let project_id = ctrl.active_project_id().unwrap().to_string();
    drop(ctrl);
    let mut reopened = AppController::new(data_root.join("data")).unwrap();
    reopened.open_project(&project_id).unwrap();
    assert!(reopened.get_photo(&ids[0]).unwrap().is_edit_completed);
    assert!(!reopened.get_photo(&ids[1]).unwrap().is_edit_completed);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data_root);
}
