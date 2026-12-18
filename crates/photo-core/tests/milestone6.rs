//! Milestone 6 — Cross-Platform Project Sharing & Portable Bundles.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use photo_core::{
    inspect_project_package, read_jpeg_metadata, sha256_hex, AppController, BlurRegionLayer,
    CoreError, CropAndStraighten, DecodedImage, EditTool, ExportCollisionPolicy, ExportOutcome,
    ExportPreset, ImportMode, IptcMetadata, LayerKind, LightAndColor, NormalizedRect,
    PackageExportOptions, PackageFormat, PackageImportConflictPolicy, PackageImportOptions,
    PackageIntegrityPolicy, PackageIssueKind, PhotoFilter, PhotoFormat, PixelFormat,
    PlacedImageLayer, PortableProjectManifest, RenderOptions, ResampleFilter, SourceStagingMode,
    TabViewState, PACKAGE_FORMAT_VERSION, PROJECT_SCHEMA_VERSION,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn temp_test_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn encode_test_jpeg(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let mut pixels = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 3) as usize;
            let check: u8 = if ((x / 8) + (y / 8)) % 2 == 0 { 215 } else { 45 };
            pixels[idx] = check.wrapping_add(seed);
            pixels[idx + 1] = ((x * 255) / w.max(1)) as u8;
            pixels[idx + 2] = ((y * 255) / h.max(1)) as u8;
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
    .encode_jpeg(92)
    .expect("encode jpeg")
}

fn encode_transparent_png(w: u32, h: u32, rgba_fill: [u8; 4]) -> Vec<u8> {
    let mut img = image::RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let px = if y < h / 2 {
                image::Rgba(rgba_fill)
            } else if x < w / 2 {
                image::Rgba([rgba_fill[0], rgba_fill[1], rgba_fill[2], 128])
            } else {
                image::Rgba([0, 0, 0, 0])
            };
            img.put_pixel(x, y, px);
        }
    }
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(
        encoder,
        img.as_raw(),
        w,
        h,
        image::ExtendedColorType::Rgba8,
    )
    .expect("encode png");
    out
}

/// Builds a valid uncompressed 16-bit Bayer RGGB DNG 1.4 file decodable by `rawler`.
fn build_valid_bayer_dng(w: u32, h: u32) -> Vec<u8> {
    let mut cfa_bytes = Vec::with_capacity((w * h * 2) as usize);
    for y in 0..h {
        for x in 0..w {
            let color = match (x < w / 2, y < h / 2) {
                (true, true) => [230u8, 30, 30],
                (false, true) => [30, 220, 40],
                (true, false) => [30, 40, 230],
                (false, false) => [235, 225, 35],
            };
            let ch = match (y % 2, x % 2) {
                (0, 0) => color[0],
                (0, 1) | (1, 0) => color[1],
                _ => color[2],
            };
            let sample = ((ch as f32 / 255.0).powf(2.2) * 60_000.0).round() as u16;
            cfa_bytes.extend_from_slice(&sample.to_le_bytes());
        }
    }

    #[derive(Clone)]
    enum EntryData {
        Inline([u8; 4]),
        External(Vec<u8>),
        PatchOffset,
    }
    #[derive(Clone)]
    struct Entry {
        tag: u16,
        ty: u16,
        count: u32,
        data: EntryData,
    }
    fn write_ifd(buf: &mut Vec<u8>, mut entries: Vec<Entry>) -> Vec<(u16, usize)> {
        entries.sort_by_key(|e| e.tag);
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        let mut slots = Vec::new();
        for e in &entries {
            buf.extend_from_slice(&e.tag.to_le_bytes());
            buf.extend_from_slice(&e.ty.to_le_bytes());
            buf.extend_from_slice(&e.count.to_le_bytes());
            let pos = buf.len();
            match &e.data {
                EntryData::Inline(b) => buf.extend_from_slice(b),
                EntryData::External(_) | EntryData::PatchOffset => {
                    buf.extend_from_slice(&0u32.to_le_bytes());
                    slots.push((pos, e.data.clone(), e.tag));
                }
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes());
        let mut patches = Vec::new();
        for (pos, data, tag) in slots {
            match data {
                EntryData::External(bytes) => {
                    if !buf.len().is_multiple_of(2) {
                        buf.push(0);
                    }
                    let off = buf.len() as u32;
                    buf[pos..pos + 4].copy_from_slice(&off.to_le_bytes());
                    buf.extend_from_slice(&bytes);
                }
                EntryData::PatchOffset => patches.push((tag, pos)),
                EntryData::Inline(_) => {}
            }
        }
        patches
    }

    let mut color_matrix1 = Vec::with_capacity(9 * 8);
    for num in [32406i32, -15372, -4986, -9689, 18758, 415, 557, -2040, 10570] {
        color_matrix1.extend_from_slice(&num.to_le_bytes());
        color_matrix1.extend_from_slice(&10_000i32.to_le_bytes());
    }
    let mut as_shot_neutral = Vec::with_capacity(3 * 8);
    for _ in 0..3 {
        as_shot_neutral.extend_from_slice(&10_000u32.to_le_bytes());
        as_shot_neutral.extend_from_slice(&10_000u32.to_le_bytes());
    }

    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());

    let ifd0_patches = write_ifd(
        &mut buf,
        vec![
            Entry { tag: 0x00FE, ty: 4, count: 1, data: EntryData::Inline(1u32.to_le_bytes()) },
            Entry { tag: 0x010F, ty: 2, count: 10, data: EntryData::External(b"TestMaker\0".to_vec()) },
            Entry { tag: 0x0110, ty: 2, count: 9, data: EntryData::External(b"TestDNG1\0".to_vec()) },
            Entry { tag: 0x0112, ty: 3, count: 1, data: EntryData::Inline([1, 0, 0, 0]) },
            Entry { tag: 0x014A, ty: 4, count: 1, data: EntryData::PatchOffset },
            Entry { tag: 0xC612, ty: 1, count: 4, data: EntryData::Inline([1, 4, 0, 0]) },
            Entry { tag: 0xC614, ty: 2, count: 9, data: EntryData::External(b"TestDNG1\0".to_vec()) },
            Entry { tag: 0xC621, ty: 10, count: 9, data: EntryData::External(color_matrix1) },
            Entry { tag: 0xC628, ty: 5, count: 3, data: EntryData::External(as_shot_neutral) },
            Entry { tag: 0xC65A, ty: 3, count: 1, data: EntryData::Inline([21, 0, 0, 0]) },
        ],
    );

    if !buf.len().is_multiple_of(2) {
        buf.push(0);
    }
    let raw_subifd_offset = buf.len() as u32;
    let subifd_slot = ifd0_patches.iter().find(|(t, _)| *t == 0x014A).unwrap().1;
    buf[subifd_slot..subifd_slot + 4].copy_from_slice(&raw_subifd_offset.to_le_bytes());

    let raw_patches = write_ifd(
        &mut buf,
        vec![
            Entry { tag: 0x00FE, ty: 4, count: 1, data: EntryData::Inline(0u32.to_le_bytes()) },
            Entry { tag: 0x0100, ty: 4, count: 1, data: EntryData::Inline(w.to_le_bytes()) },
            Entry { tag: 0x0101, ty: 4, count: 1, data: EntryData::Inline(h.to_le_bytes()) },
            Entry { tag: 0x0102, ty: 3, count: 1, data: EntryData::Inline([16, 0, 0, 0]) },
            Entry { tag: 0x0103, ty: 3, count: 1, data: EntryData::Inline([1, 0, 0, 0]) },
            Entry {
                tag: 0x0106,
                ty: 3,
                count: 1,
                data: EntryData::Inline([32803u16.to_le_bytes()[0], 32803u16.to_le_bytes()[1], 0, 0]),
            },
            Entry { tag: 0x0111, ty: 4, count: 1, data: EntryData::PatchOffset },
            Entry { tag: 0x0115, ty: 3, count: 1, data: EntryData::Inline([1, 0, 0, 0]) },
            Entry { tag: 0x0116, ty: 4, count: 1, data: EntryData::Inline(h.to_le_bytes()) },
            Entry { tag: 0x0117, ty: 4, count: 1, data: EntryData::Inline((cfa_bytes.len() as u32).to_le_bytes()) },
            Entry { tag: 0x828D, ty: 3, count: 2, data: EntryData::Inline([2, 0, 2, 0]) },
            Entry { tag: 0x828E, ty: 1, count: 4, data: EntryData::Inline([0, 1, 1, 2]) },
            Entry { tag: 0xC61A, ty: 4, count: 1, data: EntryData::Inline(0u32.to_le_bytes()) },
            Entry { tag: 0xC61D, ty: 4, count: 1, data: EntryData::Inline(60_000u32.to_le_bytes()) },
        ],
    );

    if !buf.len().is_multiple_of(2) {
        buf.push(0);
    }
    let strip_off = buf.len() as u32;
    let strip_slot = raw_patches.iter().find(|(t, _)| *t == 0x0111).unwrap().1;
    buf[strip_slot..strip_slot + 4].copy_from_slice(&strip_off.to_le_bytes());
    buf.extend_from_slice(&cfa_bytes);
    buf
}

fn read_zip_manifest(zip_path: &Path) -> PortableProjectManifest {
    let file = File::open(zip_path).unwrap();
    let mut archive = ZipArchive::new(file).unwrap();
    let mut entry = archive.by_name("manifest.json").unwrap();
    let mut raw = String::new();
    entry.read_to_string(&mut raw).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn exit_criteria_full_project_roundtrip_zip_and_directory_with_pixel_and_metadata_parity() {
    let root = temp_test_dir("photo-m6-roundtrip");
    let card_dir = root.join("sd_card");
    let workspace_a = root.join("ipad_workspace");
    let workspace_b = root.join("mac_workspace");
    let workspace_c = root.join("linux_workspace");
    std::fs::create_dir_all(&card_dir).unwrap();

    // 1. Create source RAW (DNG) + JPEG photos + two identical copies of a PNG logo.
    let jpg1_bytes = encode_test_jpeg(160, 120, 0);
    let jpg2_bytes = encode_test_jpeg(180, 120, 25);
    let dng_bytes = build_valid_bayer_dng(96, 64);
    let logo_bytes = encode_transparent_png(24, 12, [220, 30, 30, 255]);

    let jpg1_path = card_dir.join("FIELD_001.JPG");
    let jpg2_path = card_dir.join("FIELD_002.JPG");
    let dng_path = card_dir.join("FIELD_003.DNG");
    let logo_path_1 = card_dir.join("station_logo.png");
    let logo_path_2 = card_dir.join("duplicate_logo_copy.png");

    std::fs::write(&jpg1_path, &jpg1_bytes).unwrap();
    std::fs::write(&jpg2_path, &jpg2_bytes).unwrap();
    std::fs::write(&dng_path, &dng_bytes).unwrap();
    std::fs::write(&logo_path_1, &logo_bytes).unwrap();
    std::fs::write(&logo_path_2, &logo_bytes).unwrap();

    let orig_hashes = [
        sha256_hex(&jpg1_bytes),
        sha256_hex(&jpg2_bytes),
        sha256_hex(&dng_bytes),
        sha256_hex(&logo_bytes),
    ];

    // 2. Build a rich project on "iPad" workspace A.
    let mut ctrl_a = AppController::new(&workspace_a).unwrap();
    let proj_a = ctrl_a.create_project("Copenhagen Summit").unwrap();
    let report = ctrl_a
        .import_photos(
            &[jpg1_path.clone(), jpg2_path.clone(), dng_path.clone()],
            ImportMode::ReferenceInPlace,
        )
        .unwrap();
    assert_eq!(report.imported.len(), 3);
    let id_jpg1 = report.imported[0].id.clone();
    let _id_jpg2 = report.imported[1].id.clone();
    let id_dng = report.imported[2].id.clone();
    assert_eq!(report.imported[2].format, PhotoFormat::Raw);

    // Flag selects (JPG1 + DNG).
    ctrl_a.toggle_flag(&id_jpg1).unwrap();
    ctrl_a.toggle_flag(&id_dng).unwrap();

    // Open multiple tabs with custom view states.
    let tab1 = ctrl_a.open_tab(&id_jpg1).unwrap();
    let tab2 = ctrl_a.open_tab(&id_dng).unwrap();
    ctrl_a
        .update_tab_view_state(
            &tab1.id,
            TabViewState {
                active_tool: EditTool::Blur,
                zoom_scale: 2.25,
                pan_x: -0.15,
                pan_y: 0.3,
                selected_layer_id: None,
            },
        )
        .unwrap();
    ctrl_a
        .update_tab_view_state(
            &tab2.id,
            TabViewState {
                active_tool: EditTool::CropAndStraighten,
                zoom_scale: 1.5,
                pan_x: 0.05,
                pan_y: -0.05,
                selected_layer_id: None,
            },
        )
        .unwrap();
    ctrl_a.activate_tab(&tab1.id).unwrap();

    // Import PNG logo into project assets, plus place an external identical copy on another photo
    // to verify SHA-256 asset deduplication across different paths/filenames!
    let managed_logo = ctrl_a.import_project_asset(&logo_path_1).unwrap();
    assert!(managed_logo.starts_with("assets/"));

    // Apply Crop/Straighten, Light & Color, multiple Blur regions, and Placed PNG logo on JPG1.
    ctrl_a
        .update_light_and_color(
            &id_jpg1,
            LightAndColor {
                exposure_ev: 0.5,
                contrast: 0.2,
                highlights: -0.35,
                shadows: 0.3,
                temperature: 0.15,
                tint: -0.08,
            },
        )
        .unwrap();
    ctrl_a
        .update_crop_and_straighten(
            &id_jpg1,
            CropAndStraighten {
                crop: NormalizedRect {
                    x: 0.06,
                    y: 0.06,
                    width: 0.88,
                    height: 0.88,
                },
                straighten_deg: 5.5,
                quarter_turns: 0,
                aspect_ratio_lock: None,
            },
        )
        .unwrap();
    ctrl_a
        .add_blur_region(
            &id_jpg1,
            Some("Face 1"),
            BlurRegionLayer {
                bounds: NormalizedRect {
                    x: 0.18,
                    y: 0.2,
                    width: 0.22,
                    height: 0.25,
                },
                border_radius: 1.0,
                intensity: 0.8,
                rotation_deg: 0.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: None,
            },
        )
        .unwrap();
    let blur2 = ctrl_a
        .add_blur_region(
            &id_jpg1,
            Some("License Plate"),
            BlurRegionLayer {
                bounds: NormalizedRect {
                    x: 0.5,
                    y: 0.6,
                    width: 0.26,
                    height: 0.12,
                },
                border_radius: 0.25,
                intensity: 0.9,
                rotation_deg: -6.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: None,
            },
        )
        .unwrap();
    ctrl_a
        .add_placed_image(
            &id_jpg1,
            Some("Station Logo"),
            PlacedImageLayer {
                asset_path: managed_logo.clone(),
                bounds: NormalizedRect {
                    x: 0.72,
                    y: 0.76,
                    width: 0.2,
                    height: 0.12,
                },
                rotation_deg: 0.0,
                opacity: 0.88,
                aspect_locked: true,
            },
        )
        .unwrap();
    // Reference the external duplicate copy of the exact same PNG on DNG!
    ctrl_a
        .update_light_and_color(
            &id_dng,
            LightAndColor {
                exposure_ev: 0.35,
                contrast: 0.15,
                highlights: -0.2,
                shadows: 0.25,
                temperature: -0.1,
                tint: 0.05,
            },
        )
        .unwrap();
    ctrl_a
        .add_placed_image(
            &id_dng,
            Some("Logo Duplicate Path"),
            PlacedImageLayer {
                asset_path: logo_path_2.to_string_lossy().into_owned(),
                bounds: NormalizedRect {
                    x: 0.05,
                    y: 0.05,
                    width: 0.25,
                    height: 0.15,
                },
                rotation_deg: 12.0,
                opacity: 1.0,
                aspect_locked: true,
            },
        )
        .unwrap();

    // Update tab1's selected_layer_id to point to blur2.
    ctrl_a
        .update_tab_view_state(
            &tab1.id,
            TabViewState {
                active_tool: EditTool::Blur,
                zoom_scale: 2.25,
                pan_x: -0.15,
                pan_y: 0.3,
                selected_layer_id: Some(blur2.id.clone()),
            },
        )
        .unwrap();

    // Add rich Unicode IPTC metadata.
    let rich_iptc = IptcMetadata {
        caption: "Statsministeren ankommer til Christiansborg.\nAnden linje med detaljer.".into(),
        byline: "Søren Østergård".into(),
        credit: "DR Nyheder / Scanpix".into(),
        headline: "Topmøde i København".into(),
        city: "København".into(),
        country: "Danmark".into(),
        keywords: vec!["politik".into(), "topmøde".into()],
    };
    ctrl_a
        .update_photo_metadata(&id_jpg1, rich_iptc.clone())
        .unwrap();

    // Configure both a workspace custom preset AND a project-level built-in preset override.
    let ws_custom = ctrl_a
        .create_export_preset(ExportPreset {
            id: String::new(),
            name: "DR Frontpage 1400".into(),
            max_long_edge_px: 1400,
            jpeg_quality: 86,
            embed_iptc: true,
            allow_upscale: false,
            preserve_camera_exif: true,
            is_builtin: false,
        })
        .unwrap();
    let project_override = ExportPreset {
        id: "wire-standard".into(),
        name: "Wire Standard (Summit Q88)".into(),
        max_long_edge_px: 120,
        jpeg_quality: 88,
        embed_iptc: true,
        allow_upscale: false,
        preserve_camera_exif: true,
        is_builtin: true,
    };
    ctrl_a
        .set_project_export_preset_overrides(vec![project_override.clone()])
        .unwrap();

    // Render reference outputs on workspace A before exporting the bundle.
    let render_opts = RenderOptions {
        pixel_format: PixelFormat::Rgba8,
        max_long_edge: None,
        resample_filter: ResampleFilter::Lanczos3,
        apply_edits: true,
    };
    let ref_render_jpg1 = ctrl_a.render_photo(&id_jpg1, &render_opts).unwrap();
    let ref_render_dng = ctrl_a.render_photo(&id_dng, &render_opts).unwrap();
    let ref_graph_jpg1 = ctrl_a.get_edit_graph(&id_jpg1).unwrap();
    let ref_tabs = ctrl_a.list_tabs().to_vec();

    // 3. Export to BOTH `.photoproject.zip` and `.photoproject` directory (with HardlinkOrCopy).
    let zip_bundle = root.join("CopenhagenSummit.photoproject.zip");
    let dir_bundle = root.join("CopenhagenSummit.photoproject");

    let zip_export = ctrl_a
        .export_active_project_package(&zip_bundle, &PackageExportOptions::default())
        .unwrap();
    assert_eq!(zip_export.format, PackageFormat::ZipArchive);
    assert_eq!(zip_export.photo_count, 3);
    assert_eq!(zip_export.bundled_source_count, 3);
    assert_eq!(zip_export.bundled_asset_count, 1); // deduplicated!
    assert_eq!(zip_export.deduplicated_asset_references, 1);
    assert_eq!(zip_export.export_preset_override_count, 2); // project override + workspace custom
    assert!(zip_export.missing_source_photo_ids.is_empty());

    let dir_export = ctrl_a
        .export_project_package(
            &proj_a.id,
            &dir_bundle,
            &PackageExportOptions {
                format: PackageFormat::Directory,
                staging_mode: SourceStagingMode::HardlinkOrCopy,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(dir_export.format, PackageFormat::Directory);
    assert_eq!(dir_export.bundled_source_count, 3);
    assert_eq!(dir_export.bundled_asset_count, 1);
    assert_eq!(dir_export.deduplicated_asset_references, 1);

    // Verify original files on SD card were never modified.
    assert_eq!(sha256_hex(&std::fs::read(&jpg1_path).unwrap()), orig_hashes[0]);
    assert_eq!(sha256_hex(&std::fs::read(&jpg2_path).unwrap()), orig_hashes[1]);
    assert_eq!(sha256_hex(&std::fs::read(&dng_path).unwrap()), orig_hashes[2]);
    assert_eq!(sha256_hex(&std::fs::read(&logo_path_1).unwrap()), orig_hashes[3]);

    // Verify manifest.json inside ZIP has zero absolute local paths and valid schema versions.
    let manifest_in_zip = read_zip_manifest(&zip_bundle);
    assert_eq!(manifest_in_zip.schema_version, PROJECT_SCHEMA_VERSION);
    assert_eq!(manifest_in_zip.package_format_version, PACKAGE_FORMAT_VERSION);
    for p in &manifest_in_zip.project.photos {
        assert!(p.source_path.starts_with("sources/"), "got {}", p.source_path);
        assert!(!Path::new(&p.source_path).is_absolute());
    }
    for graph in manifest_in_zip.project.photo_edits.values() {
        for layer in &graph.layers {
            if let LayerKind::PlacedImage(placed) = &layer.kind {
                assert!(placed.asset_path.starts_with("assets/"));
                assert!(!Path::new(&placed.asset_path).is_absolute());
            }
        }
    }

    // 4. Inspect both bundles read-only.
    let zip_inspect = inspect_project_package(&zip_bundle).unwrap();
    assert!(zip_inspect.is_valid, "{:?}", zip_inspect.issues);
    assert_eq!(zip_inspect.format, PackageFormat::ZipArchive);
    assert_eq!(zip_inspect.photo_count, 3);
    assert_eq!(zip_inspect.select_count, 2);
    assert_eq!(zip_inspect.open_tab_count, 2);
    assert_eq!(zip_inspect.asset_count, 1);
    assert_eq!(zip_inspect.export_preset_override_count, 2);

    let dir_inspect = inspect_project_package(&dir_bundle).unwrap();
    assert!(dir_inspect.is_valid, "{:?}", dir_inspect.issues);
    assert_eq!(dir_inspect.format, PackageFormat::Directory);
    assert_eq!(dir_inspect.photo_count, 3);

    // 5. Delete the original SD card AND workspace A completely to prove 100% self-containment!
    drop(ctrl_a);
    std::fs::remove_dir_all(&card_dir).unwrap();
    std::fs::remove_dir_all(&workspace_a).unwrap();

    // 6. Import ZIP bundle into fresh "Mac" workspace B and verify 100% fidelity.
    let mut ctrl_b = AppController::new(&workspace_b).unwrap();
    let import_b = ctrl_b
        .import_project_package(
            &zip_bundle,
            &PackageImportOptions {
                open_after_import: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!import_b.reassigned_project_id);
    assert_eq!(import_b.project.id, proj_a.id);
    assert_eq!(import_b.imported_photo_count, 3);
    assert_eq!(import_b.missing_photo_count, 0);
    assert_eq!(import_b.imported_asset_count, 1);
    assert_eq!(import_b.export_preset_override_count, 2);
    assert!(import_b.integrity_issues.is_empty());

    // Verify selects, tabs, IPTC, edit graphs, and export preset overrides.
    assert_eq!(ctrl_b.list_photos(PhotoFilter::All).len(), 3);
    assert_eq!(ctrl_b.list_photos(PhotoFilter::Selects).len(), 2);
    assert_eq!(ctrl_b.list_tabs(), ref_tabs.as_slice());
    assert_eq!(ctrl_b.active_tab_id(), Some(tab1.id.as_str()));
    assert_eq!(ctrl_b.photo_metadata(&id_jpg1).unwrap(), rich_iptc);

    // Verify edit graph matches (note: asset_path on DNG was normalized to portable `assets/<hash>_...`).
    let imported_graph_jpg1 = ctrl_b.get_edit_graph(&id_jpg1).unwrap();
    assert_eq!(imported_graph_jpg1, ref_graph_jpg1);

    // Bit-for-bit identical pixel render checksums for BOTH JPEG and RAW (DNG) + PNG logo!
    let imported_render_jpg1 = ctrl_b.render_photo(&id_jpg1, &render_opts).unwrap();
    let imported_render_dng = ctrl_b.render_photo(&id_dng, &render_opts).unwrap();
    assert_eq!(
        (imported_render_jpg1.width, imported_render_jpg1.height, sha256_hex(&imported_render_jpg1.pixels)),
        (ref_render_jpg1.width, ref_render_jpg1.height, sha256_hex(&ref_render_jpg1.pixels))
    );
    assert_eq!(
        (imported_render_dng.width, imported_render_dng.height, sha256_hex(&imported_render_dng.pixels)),
        (ref_render_dng.width, ref_render_dng.height, sha256_hex(&ref_render_dng.pixels))
    );

    // Verify project export preset overrides work directly in JPEG export!
    let effective = ctrl_b.effective_export_presets();
    assert!(effective.iter().any(|p| p.id == "wire-standard" && p.max_long_edge_px == 120));
    assert!(effective.iter().any(|p| p.id == ws_custom.id && p.max_long_edge_px == 1400));

    let jpeg_out_dir = root.join("exported_jpegs");
    let outcome = ctrl_b
        .export_photo(
            &id_jpg1,
            "wire-standard",
            &jpeg_out_dir,
            ExportCollisionPolicy::Uniquify,
        )
        .unwrap();
    let ExportOutcome::Written(exported_file) = outcome else {
        panic!("expected Written");
    };
    assert_eq!(exported_file.width.max(exported_file.height), 120);
    let embedded = read_jpeg_metadata(&std::fs::read(&exported_file.output_path).unwrap()).unwrap();
    assert_eq!(embedded.iptc.unwrap(), rich_iptc);

    // 7. Re-export from workspace B and verify asset filename does NOT double-prefix the hash!
    let reexport_zip = root.join("Reexported.photoproject.zip");
    ctrl_b
        .export_active_project_package(&reexport_zip, &PackageExportOptions::default())
        .unwrap();
    let reexported_manifest = read_zip_manifest(&reexport_zip);
    assert_eq!(reexported_manifest.asset_files.len(), 1);
    let asset_rel = &reexported_manifest.asset_files[0].relative_path;
    let file_part = asset_rel.strip_prefix("assets/").unwrap();
    assert!(
        file_part.ends_with("_station_logo.png"),
        "expected single hash prefix, got '{asset_rel}'"
    );
    assert_eq!(file_part.len(), 16 + 1 + "station_logo.png".len());

    // 8. Also import the `.photoproject` directory bundle into fresh workspace C and verify identical renders.
    let mut ctrl_c = AppController::new(&workspace_c).unwrap();
    let import_c = ctrl_c
        .import_project_package(
            &dir_bundle,
            &PackageImportOptions {
                open_after_import: true,
                import_export_presets_to_workspace: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(import_c.imported_photo_count, 3);
    assert_eq!(
        sha256_hex(&ctrl_c.render_photo(&id_jpg1, &render_opts).unwrap().pixels),
        sha256_hex(&ref_render_jpg1.pixels)
    );
    // Custom workspace preset was merged into workspace C presets too.
    assert!(ctrl_c.export_presets().iter().any(|p| p.id == ws_custom.id));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn security_rejects_malicious_zip_paths_symlinks_duplicates_and_leaves_workspace_clean() {
    let root = temp_test_dir("photo-m6-security");
    let workspace = root.join("workspace");
    let mut ctrl = AppController::new(&workspace).unwrap();

    // Helper: create a ZIP with an arbitrary raw entry name (bypassing zip crate's path cleanup
    // by using start_file directly with raw strings).
    let write_raw_zip = |name: &str, entries: &[(&str, &[u8], Option<u32>)]| -> PathBuf {
        let p = root.join(name);
        let file = File::create(&p).unwrap();
        let mut zip = ZipWriter::new(file);
        for &(entry_name, bytes, unix_mode) in entries {
            let mut opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            if let Some(mode) = unix_mode {
                opts = opts.unix_permissions(mode);
            }
            zip.start_file(entry_name, opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        p
    };

    let malicious_cases: &[(&str, &str)] = &[
        ("traversal_root.photoproject.zip", "../evil.txt"),
        ("traversal_nested.photoproject.zip", "sources/../../escape.jpg"),
        ("absolute_unix.photoproject.zip", "/etc/passwd"),
        ("backslash.photoproject.zip", "sources\\..\\evil.jpg"),
        ("windows_drive.photoproject.zip", "C:evil.jpg"),
        ("dot_segment.photoproject.zip", "sources/./evil.jpg"),
        ("unexpected_root.photoproject.zip", "evil.sh"),
    ];

    for &(zip_name, bad_entry) in malicious_cases {
        let zip_path = write_raw_zip(
            zip_name,
            &[("manifest.json", b"{}", None), (bad_entry, b"pwned", None)],
        );
        let inspect_err = inspect_project_package(&zip_path).unwrap_err();
        assert!(
            matches!(inspect_err, CoreError::InvalidPackage(_)),
            "{zip_name}: expected InvalidPackage on inspect, got {inspect_err:?}"
        );
        let import_err = ctrl
            .import_project_package(
                &zip_path,
                &PackageImportOptions {
                    integrity_policy: PackageIntegrityPolicy::AllowIncomplete,
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            matches!(import_err, CoreError::InvalidPackage(_)),
            "{zip_name}: expected InvalidPackage on import even with AllowIncomplete, got {import_err:?}"
        );
    }

    // Symlink inside ZIP archive (Unix S_IFLNK = 0o120777).
    let symlink_zip = write_raw_zip(
        "symlink.photoproject.zip",
        &[
            ("manifest.json", b"{}", Some(0o100644)),
            ("sources/p1_a.jpg", b"/etc/passwd", Some(0o120777)),
        ],
    );
    assert!(matches!(
        inspect_project_package(&symlink_zip),
        Err(CoreError::InvalidPackage(_))
    ));

    // Duplicate entry inside ZIP archive (zip shadowing attack).
    // Craft a valid ZIP with two distinct names then patch the second name bytes to collide.
    let dup_zip = write_raw_zip(
        "duplicate.photoproject.zip",
        &[
            ("manifest.json", b"{}", None),
            ("manifest.jsoX", b"{\"shadow\":true}", None),
        ],
    );
    let mut raw_dup = std::fs::read(&dup_zip).unwrap();
    let needle = b"manifest.jsoX";
    let replacement = b"manifest.json";
    let mut patched = 0usize;
    for i in 0..=raw_dup.len().saturating_sub(needle.len()) {
        if &raw_dup[i..i + needle.len()] == needle {
            raw_dup[i..i + needle.len()].copy_from_slice(replacement);
            patched += 1;
        }
    }
    assert_eq!(patched, 2, "expected local + central directory header match");
    std::fs::write(&dup_zip, &raw_dup).unwrap();
    assert!(matches!(
        inspect_project_package(&dup_zip),
        Err(CoreError::InvalidPackage(_))
    ));

    // Malicious manifest.json with `../` inside photo.source_path.
    let bad_manifest_json = serde_json::json!({
        "schema_version": 1,
        "package_format_version": 1,
        "created_by_core_version": "0.1.0",
        "exported_unix_secs": 1,
        "project": {
            "schema_version": 1,
            "id": "safe-id",
            "name": "Bad Manifest",
            "created_unix_secs": 1,
            "last_edited_unix_secs": 1,
            "cover_photo_id": null,
            "last_viewed_photo_id": null,
            "active_tab_id": null,
            "photos": [{
                "id": "p1",
                "file_name": "a.jpg",
                "source_path": "sources/../../etc/passwd",
                "format": "Jpeg",
                "width": 10,
                "height": 10,
                "is_flagged": false,
                "has_edits": false,
                "metadata": { "caption": "", "byline": "", "credit": "" }
            }],
            "open_tabs": [],
            "photo_edits": {}
        },
        "source_files": [],
        "asset_files": []
    });
    let bad_manifest_zip = write_raw_zip(
        "bad_manifest.photoproject.zip",
        &[(
            "manifest.json",
            serde_json::to_vec(&bad_manifest_json).unwrap().as_slice(),
            None,
        )],
    );
    assert!(matches!(
        inspect_project_package(&bad_manifest_zip),
        Err(CoreError::InvalidPackage(_))
    ));

    // Unsupported future schema version inside bundle manifest.
    let mut future_manifest = bad_manifest_json.clone();
    future_manifest["schema_version"] = serde_json::json!(99);
    let future_zip = write_raw_zip(
        "future.photoproject.zip",
        &[(
            "manifest.json",
            serde_json::to_vec(&future_manifest).unwrap().as_slice(),
            None,
        )],
    );
    assert!(matches!(
        inspect_project_package(&future_zip),
        Err(CoreError::UnsupportedSchemaVersion { found: 99, .. })
    ));

    // Symlink inside `.photoproject` directory bundle (Unix).
    #[cfg(unix)]
    {
        let dir_pkg = root.join("symlink_dir.photoproject");
        std::fs::create_dir_all(dir_pkg.join("sources")).unwrap();
        let target = root.join("outside_secret.txt");
        std::fs::write(&target, b"secret").unwrap();
        std::os::unix::fs::symlink(&target, dir_pkg.join("sources/p1_secret.jpg")).unwrap();
        std::fs::write(dir_pkg.join("manifest.json"), b"{}").unwrap();

        assert!(matches!(
            inspect_project_package(&dir_pkg),
            Err(CoreError::InvalidPackage(_))
        ));
    }

    // Workspace must remain 100% clean (zero projects, zero leftover `.import-*.partial` dirs).
    assert!(ctrl.list_projects().is_empty());
    let leftovers: Vec<_> = std::fs::read_dir(workspace.join("projects"))
        .unwrap()
        .collect();
    assert!(leftovers.is_empty(), "leftover files in projects/: {leftovers:?}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn corrupt_and_missing_sources_and_assets_are_reported_gracefully_and_strict_import_rolls_back() {
    let root = temp_test_dir("photo-m6-integrity");
    let src_dir = root.join("src");
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    std::fs::create_dir_all(&src_dir).unwrap();

    let p1 = src_dir.join("SHOT_1.jpg");
    let p2 = src_dir.join("SHOT_2.jpg");
    let logo = src_dir.join("logo.png");
    std::fs::write(&p1, encode_test_jpeg(80, 60, 1)).unwrap();
    std::fs::write(&p2, encode_test_jpeg(80, 60, 2)).unwrap();
    std::fs::write(&logo, encode_transparent_png(16, 16, [0, 180, 255, 255])).unwrap();

    let mut ctrl_a = AppController::new(&ws_a).unwrap();
    ctrl_a.create_project("Integrity Test").unwrap();
    let imp = ctrl_a
        .import_photos(&[p1.clone(), p2.clone()], ImportMode::ReferenceInPlace)
        .unwrap();
    let id1 = imp.imported[0].id.clone();
    let id2 = imp.imported[1].id.clone();
    let asset_rel = ctrl_a.import_project_asset(&logo).unwrap();
    ctrl_a
        .add_placed_image(
            &id1,
            Some("Logo"),
            PlacedImageLayer {
                asset_path: asset_rel,
                bounds: NormalizedRect {
                    x: 0.1,
                    y: 0.1,
                    width: 0.2,
                    height: 0.2,
                },
                rotation_deg: 0.0,
                opacity: 1.0,
                aspect_locked: true,
            },
        )
        .unwrap();

    // Export clean directory bundle.
    let dir_pkg = root.join("Integrity.photoproject");
    ctrl_a
        .export_active_project_package(
            &dir_pkg,
            &PackageExportOptions {
                format: PackageFormat::Directory,
                ..Default::default()
            },
        )
        .unwrap();

    // Tamper with SHOT_1 (flip 1 byte -> corrupt SHA-256) and delete SHOT_2 (missing).
    let manifest: PortableProjectManifest = serde_json::from_slice(
        &std::fs::read(dir_pkg.join("manifest.json")).unwrap(),
    )
    .unwrap();
    let shot1_rel = manifest.project.photos[0].source_path.clone();
    let shot2_rel = manifest.project.photos[1].source_path.clone();
    let asset_bundle_rel = manifest.asset_files[0].relative_path.clone();

    let mut tampered = std::fs::read(dir_pkg.join(&shot1_rel)).unwrap();
    tampered[0] ^= 0xFF;
    std::fs::write(dir_pkg.join(&shot1_rel), &tampered).unwrap();
    std::fs::remove_file(dir_pkg.join(&shot2_rel)).unwrap();
    // Also corrupt the overlay asset!
    let mut bad_asset = std::fs::read(dir_pkg.join(&asset_bundle_rel)).unwrap();
    bad_asset[0] ^= 0x55;
    std::fs::write(dir_pkg.join(&asset_bundle_rel), &bad_asset).unwrap();

    // 1. Inspection gracefully reports all three issues with exact details.
    let inspected = inspect_project_package(&dir_pkg).unwrap();
    assert!(!inspected.is_valid);
    assert_eq!(inspected.issues.len(), 3);
    assert!(inspected.issues.iter().any(|i| {
        i.kind == PackageIssueKind::CorruptSourceFile
            && i.photo_id.as_deref() == Some(id1.as_str())
            && i.expected_sha256.is_some()
            && i.actual_sha256.is_some()
            && i.expected_sha256 != i.actual_sha256
    }));
    assert!(inspected.issues.iter().any(|i| {
        i.kind == PackageIssueKind::MissingSourceFile
            && i.photo_id.as_deref() == Some(id2.as_str())
    }));
    assert!(inspected
        .issues
        .iter()
        .any(|i| i.kind == PackageIssueKind::CorruptAssetFile));

    // 2. Strict import rejects the corrupt bundle and leaves workspace B completely clean.
    let mut ctrl_b = AppController::new(&ws_b).unwrap();
    let strict_err = ctrl_b
        .import_project_package(&dir_pkg, &PackageImportOptions::default())
        .unwrap_err();
    assert!(matches!(strict_err, CoreError::IntegrityError(_)));
    assert!(ctrl_b.list_projects().is_empty());
    assert!(std::fs::read_dir(ws_b.join("projects")).unwrap().next().is_none());

    // 3. AllowIncomplete imports the project metadata cleanly, marks both broken photos missing,
    //    refuses to keep corrupt bytes on disk, and returns all 3 integrity issues!
    let partial = ctrl_b
        .import_project_package(
            &dir_pkg,
            &PackageImportOptions {
                integrity_policy: PackageIntegrityPolicy::AllowIncomplete,
                open_after_import: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(partial.imported_photo_count, 0);
    assert_eq!(partial.missing_photo_count, 2);
    assert_eq!(partial.imported_asset_count, 0);
    assert_eq!(partial.integrity_issues.len(), 3);

    for photo in ctrl_b.photos() {
        assert!(photo.is_missing);
        assert!(!photo.is_managed_copy);
        assert!(
            !Path::new(&photo.source_path).exists(),
            "corrupt bytes must never be left on disk: {}",
            photo.source_path
        );
    }

    // 4. Test export-time detection of modified/missing sources on disk.
    // Modify p1 on disk -> strict_source_integrity catches it!
    let mut modified_p1 = std::fs::read(&p1).unwrap();
    modified_p1[0] ^= 0x01;
    std::fs::write(&p1, &modified_p1).unwrap();
    let hash_err = ctrl_a
        .export_active_project_package(
            root.join("changed.photoproject.zip"),
            &PackageExportOptions::default(),
        )
        .unwrap_err();
    assert!(matches!(hash_err, CoreError::IntegrityError(_)));

    // Delete p2 on disk -> allow_missing_sources=false fails, allow_missing_sources=true succeeds!
    std::fs::remove_file(&p2).unwrap();
    let missing_err = ctrl_a
        .export_active_project_package(
            root.join("missing_fail.photoproject.zip"),
            &PackageExportOptions {
                strict_source_integrity: false,
                allow_missing_sources: false,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(missing_err, CoreError::IntegrityError(_)));

    let partial_export = ctrl_a
        .export_active_project_package(
            root.join("missing_ok.photoproject.zip"),
            &PackageExportOptions {
                strict_source_integrity: false,
                allow_missing_sources: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(partial_export.bundled_source_count, 1);
    assert_eq!(partial_export.missing_source_photo_ids, vec![id2]);
    assert!(!partial_export.warnings.is_empty());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn handles_macos_finder_wrapped_zip_and_conflict_policies() {
    let root = temp_test_dir("photo-m6-wrapper-conflicts");
    let src_dir = root.join("src");
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    std::fs::create_dir_all(&src_dir).unwrap();

    let p1 = src_dir.join("NEWS.jpg");
    std::fs::write(&p1, encode_test_jpeg(64, 48, 7)).unwrap();

    let mut ctrl_a = AppController::new(&ws_a).unwrap();
    let proj = ctrl_a.create_project("Finder Wrap Test").unwrap();
    ctrl_a
        .import_photos(&[p1], ImportMode::ReferenceInPlace)
        .unwrap();

    // Guard: cannot export bundle inside the project's own directory.
    let inside_dir = ctrl_a.active_project_dir().unwrap().unwrap().join("bad.photoproject.zip");
    assert!(matches!(
        ctrl_a.export_active_project_package(&inside_dir, &PackageExportOptions::default()),
        Err(CoreError::InvalidArgument(_))
    ));

    // Export as a `.photoproject` directory, then re-zip it like macOS Finder ("Compress")
    // with a top-level wrapper folder + `__MACOSX` + `.DS_Store`.
    let dir_pkg = root.join("FinderWrap.photoproject");
    ctrl_a
        .export_active_project_package(
            &dir_pkg,
            &PackageExportOptions {
                format: PackageFormat::Directory,
                ..Default::default()
            },
        )
        .unwrap();

    let finder_zip = root.join("FinderWrap.photoproject.zip");
    {
        let f = File::create(&finder_zip).unwrap();
        let mut zip = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.add_directory("FinderWrap.photoproject/", opts).unwrap();
        zip.add_directory("FinderWrap.photoproject/sources/", opts).unwrap();
        zip.add_directory("__MACOSX/", opts).unwrap();
        zip.start_file("__MACOSX/._FinderWrap.photoproject", opts).unwrap();
        zip.write_all(b"appledouble").unwrap();
        zip.start_file("FinderWrap.photoproject/.DS_Store", opts).unwrap();
        zip.write_all(b"dsstore").unwrap();

        zip.start_file("FinderWrap.photoproject/manifest.json", opts).unwrap();
        zip.write_all(&std::fs::read(dir_pkg.join("manifest.json")).unwrap())
            .unwrap();
        for entry in std::fs::read_dir(dir_pkg.join("sources")).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            zip.start_file(format!("FinderWrap.photoproject/sources/{name}"), opts)
                .unwrap();
            zip.write_all(&std::fs::read(entry.path()).unwrap()).unwrap();
        }
        zip.finish().unwrap();
    }

    let inspected = inspect_project_package(&finder_zip).unwrap();
    assert!(inspected.is_valid, "{:?}", inspected.issues);
    assert_eq!(inspected.project_id, proj.id);

    // Import into workspace B: first import keeps original project ID.
    let mut ctrl_b = AppController::new(&ws_b).unwrap();
    let first = ctrl_b
        .import_project_package(&finder_zip, &PackageImportOptions::default())
        .unwrap();
    assert_eq!(first.project.id, proj.id);
    assert!(!first.reassigned_project_id);

    // Second import with FailIfExists fails cleanly.
    let err = ctrl_b
        .import_project_package(
            &finder_zip,
            &PackageImportOptions {
                conflict_policy: PackageImportConflictPolicy::FailIfExists,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidArgument(_)));

    // Second import with CreateCopy mints a fresh project ID and leaves original untouched.
    let copy = ctrl_b
        .import_project_package(
            &finder_zip,
            &PackageImportOptions {
                conflict_policy: PackageImportConflictPolicy::CreateCopy,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(copy.reassigned_project_id);
    assert_ne!(copy.project.id, proj.id);
    assert_eq!(ctrl_b.list_projects().len(), 2);

    // Open original project, rename it, then ReplaceExisting restores the bundle's version cleanly!
    ctrl_b.open_project(&proj.id).unwrap();
    ctrl_b.rename_project(&proj.id, "Locally Renamed").unwrap();
    let replaced = ctrl_b
        .import_project_package(
            &finder_zip,
            &PackageImportOptions {
                conflict_policy: PackageImportConflictPolicy::ReplaceExisting,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!replaced.reassigned_project_id);
    assert_eq!(replaced.project.id, proj.id);
    assert_eq!(ctrl_b.active_project().unwrap().name, "Finder Wrap Test");
    assert_eq!(ctrl_b.list_projects().len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}
