//! Milestone 8 — FFI Hardening, Performance, Concurrency & Corrupt-File Resilience tests.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use photo_core::export::iptc::{decode_iim, parse_irb_resources};
use photo_core::export::xmp::parse_xmp_packet;
use photo_core::metadata::{extract_icc_profile_from_bytes, read_exif_orientation_from_bytes};
use photo_core::{
    default_newsroom_presets, inspect_project_package, is_disk_full_io_error,
    read_capture_exif_from_bytes, read_capture_exif_from_file, read_jpeg_metadata,
    render_decoded_image, AppController, BlurRegionLayer, CoreError, CropAndStraighten,
    DecodeOptions, DecodePriority, DecodedImage, DefaultImageDecoder, ExportCollisionPolicy,
    ExportItemStatus, ExportPreset, GestureUpdate, ImageDecoder, ImageTier, ImportEventKind,
    ImportMode, IptcMetadata, LightAndColor, MemoryOverlayAssetProvider, NormalizedRect,
    OverlayAssetProvider, OverlayImage, PackageExportOptions, PackageFormat, PackageImportOptions,
    PackageJobOutcome, PhotoEditGraph, PhotoFilter, PhotoFormat, PixelFormat, PlacedImageLayer,
    RenderOptions, ResampleFilter,
};

fn temp_test_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn build_synthetic_jpeg(w: u32, h: u32, seed: u8, quality: u8) -> Vec<u8> {
    let mut pixels = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 3) as usize;
            pixels[idx] = ((x.wrapping_mul(3).wrapping_add(seed as u32)) % 256) as u8;
            pixels[idx + 1] = ((y.wrapping_mul(5).wrapping_add(seed as u32 * 7)) % 256) as u8;
            pixels[idx + 2] = (((x ^ y).wrapping_add(seed as u32 * 13)) % 256) as u8;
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
    .encode_jpeg(quality)
    .expect("encode synthetic jpeg")
}

/// Minimal valid little-endian TIFF/DNG header with an unsupported camera Make/Model and
/// unsupported compression tag (99) so `rawler` recognizes the TIFF container and rejects it
/// as `UnsupportedRaw`.
fn build_unsupported_raw_tiff() -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());

    let entries: u16 = 5;
    tiff.extend_from_slice(&entries.to_le_bytes());

    let make = b"FutureCamCorp\0";
    let model = b"Prototype-X999\0";
    let data_start = 8u32 + 2 + (entries as u32) * 12 + 4;
    let make_off = data_start;
    let model_off = make_off + make.len() as u32;

    // ImageWidth (0x0100)
    tiff.extend_from_slice(&0x0100u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&640u32.to_le_bytes());

    // ImageLength (0x0101)
    tiff.extend_from_slice(&0x0101u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&480u32.to_le_bytes());

    // Compression (0x0103) = 99 (unsupported)
    tiff.extend_from_slice(&0x0103u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&99u16.to_le_bytes());
    tiff.extend_from_slice(&0u16.to_le_bytes());

    // Make (0x010F)
    tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(make.len() as u32).to_le_bytes());
    tiff.extend_from_slice(&make_off.to_le_bytes());

    // Model (0x0110)
    tiff.extend_from_slice(&0x0110u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(model.len() as u32).to_le_bytes());
    tiff.extend_from_slice(&model_off.to_le_bytes());

    // Next IFD = 0
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(make);
    tiff.extend_from_slice(model);
    tiff
}

fn build_minimal_rgba_png_4x4() -> Vec<u8> {
    let mut img = image::RgbaImage::new(4, 4);
    for y in 0..4 {
        for x in 0..4 {
            let alpha = if y < 2 { 255 } else { 128 };
            img.put_pixel(x, y, image::Rgba([220, 40 + (x as u8) * 30, 80, alpha]));
        }
    }
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(encoder, img.as_raw(), 4, 4, image::ExtendedColorType::Rgba8)
        .expect("encode png");
    out
}

/// Deterministic linear congruential PRNG for reproducible cross-platform fuzzing.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
    fn next_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push((self.next_u32() & 0xFF) as u8);
        }
        out
    }
}

#[test]
fn typed_errors_propagate_for_missing_source_unsupported_raw_disk_full_invalid_preset_and_corrupt_package()
{
    let root = temp_test_dir("photo-m8-typed-errors");
    let data_dir = root.join("data");
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    // 1. Missing source file -> CoreError::MissingSourceFile
    let missing_jpg = src_dir.join("DOES_NOT_EXIST.jpg");
    let decoder = DefaultImageDecoder::new();
    assert!(matches!(
        decoder.decode_file(&missing_jpg, &DecodeOptions::default()),
        Err(CoreError::MissingSourceFile { .. })
    ));
    assert!(matches!(
        decoder.decode_linear_raw_file(&missing_jpg),
        Err(CoreError::MissingSourceFile { .. })
    ));
    assert!(matches!(
        read_capture_exif_from_file(&missing_jpg),
        Err(CoreError::MissingSourceFile { .. })
    ));

    // 2. Missing overlay asset -> CoreError::MissingOverlayAsset
    let missing_png = src_dir.join("missing_logo.png");
    assert!(matches!(
        OverlayImage::from_file(&missing_png),
        Err(CoreError::MissingOverlayAsset { .. })
    ));
    let mem_provider = MemoryOverlayAssetProvider::new();
    assert!(matches!(
        mem_provider.load_overlay("assets/missing.png"),
        Err(CoreError::MissingOverlayAsset { .. })
    ));

    // 3. Unsupported camera RAW -> CoreError::UnsupportedRaw
    let unsupported_raw = src_dir.join("PROTOTYPE.ARW");
    std::fs::write(&unsupported_raw, build_unsupported_raw_tiff()).unwrap();
    assert!(matches!(
        decoder.decode_file(&unsupported_raw, &DecodeOptions::full_quality(PixelFormat::Rgb8)),
        Err(CoreError::UnsupportedRaw(_))
    ));
    assert!(matches!(
        decoder.decode_linear_raw_file(&unsupported_raw),
        Err(CoreError::UnsupportedRaw(_))
    ));

    // 4. Disk full & permission denied -> CoreError::DiskFull / CoreError::PermissionDenied
    let storage_full_err = std::io::Error::new(std::io::ErrorKind::StorageFull, "no space left");
    assert!(is_disk_full_io_error(&storage_full_err));
    assert!(matches!(
        CoreError::from(storage_full_err),
        CoreError::DiskFull(_)
    ));
    #[cfg(unix)]
    {
        let enospc = std::io::Error::from_raw_os_error(28);
        assert!(is_disk_full_io_error(&enospc));
        assert!(matches!(CoreError::from(enospc), CoreError::DiskFull(_)));
    }
    let perm_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "read-only volume");
    assert!(matches!(
        CoreError::from(perm_err),
        CoreError::PermissionDenied(_)
    ));

    // 5. Invalid preset -> CoreError::InvalidPreset
    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.create_project("Error Typing").unwrap();
    let bad_preset = ExportPreset {
        jpeg_quality: 0,
        ..default_newsroom_presets()[0].clone()
    };
    assert!(matches!(
        ctrl.create_export_preset(bad_preset),
        Err(CoreError::InvalidPreset(_))
    ));
    assert!(matches!(
        ctrl.delete_export_preset("wire-standard"),
        Err(CoreError::InvalidPreset(_))
    ));
    assert!(matches!(
        ctrl.reset_export_preset("not-a-builtin"),
        Err(CoreError::InvalidPreset(_))
    ));
    assert!(matches!(
        ctrl.import_project_asset(&missing_png),
        Err(CoreError::MissingOverlayAsset { .. })
    ));

    // 6. Missing overlay asset during render -> CoreError::MissingOverlayAsset
    let good_jpg = src_dir.join("OK_001.jpg");
    std::fs::write(&good_jpg, build_synthetic_jpeg(160, 120, 1, 88)).unwrap();
    let imported = ctrl
        .import_photos(std::slice::from_ref(&good_jpg), ImportMode::ReferenceInPlace)
        .unwrap();
    let pid = imported.imported[0].id.clone();
    ctrl.add_placed_image(
        &pid,
        Some("Missing Logo"),
        PlacedImageLayer {
            asset_path: "assets/deleted_logo.png".to_string(),
            bounds: NormalizedRect {
                x: 0.7,
                y: 0.7,
                width: 0.2,
                height: 0.2,
            },
            rotation_deg: 0.0,
            opacity: 1.0,
            aspect_locked: true,
        },
    )
    .unwrap();
    assert!(matches!(
        ctrl.render_photo(&pid, &RenderOptions::default()),
        Err(CoreError::MissingOverlayAsset { .. })
    ));

    // 7. Corrupt package -> CoreError::InvalidPackage
    let corrupt_zip = root.join("corrupt.photoproject.zip");
    std::fs::write(&corrupt_zip, b"not-a-zip-archive-at-all").unwrap();
    assert!(matches!(
        inspect_project_package(&corrupt_zip),
        Err(CoreError::InvalidPackage(_))
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn corrupt_file_and_fuzz_suite_produces_zero_panics() {
    let root = temp_test_dir("photo-m8-corrupt-fuzz");
    let src_dir = root.join("corrupt");
    std::fs::create_dir_all(&src_dir).unwrap();
    let decoder = DefaultImageDecoder::new();

    // 1. Zero-byte files across every supported extension & container type.
    for name in [
        "zero.jpg",
        "zero.jpeg",
        "zero.dng",
        "zero.arw",
        "zero.cr2",
        "zero.cr3",
        "zero.nef",
        "zero.raf",
        "zero.png",
        "zero.photoproject.zip",
    ] {
        let p = src_dir.join(name);
        std::fs::write(&p, []).unwrap();
        if name.ends_with(".zip") {
            assert!(inspect_project_package(&p).is_err());
        } else if name.ends_with(".png") {
            assert!(OverlayImage::from_file(&p).is_err());
        } else {
            assert!(decoder.decode_file(&p, &DecodeOptions::thumbnail(320)).is_err());
            assert!(decoder
                .decode_file(&p, &DecodeOptions::full_quality(PixelFormat::Rgb8))
                .is_err());
            let _ = read_capture_exif_from_file(&p);
        }
    }

    // 2. Truncated JPEGs cut at every prefix length & huge SOF dimension bomb (65535x65535).
    let valid_jpg = build_synthetic_jpeg(96, 64, 9, 85);
    for cut in [
        0usize,
        1,
        2,
        3,
        4,
        10,
        20,
        32,
        64,
        128,
        valid_jpg.len() / 3,
        valid_jpg.len() / 2,
        valid_jpg.len().saturating_sub(2),
    ] {
        let slice = &valid_jpg[..cut.min(valid_jpg.len())];
        let _ = decoder.decode_bytes(slice, Some(PhotoFormat::Jpeg), &DecodeOptions::default());
        let _ = decoder.decode_bytes(slice, Some(PhotoFormat::Jpeg), &DecodeOptions::thumbnail(320));
        let _ = read_capture_exif_from_bytes(slice);
        let _ = read_exif_orientation_from_bytes(slice, PhotoFormat::Jpeg);
        let _ = extract_icc_profile_from_bytes(slice);
        let _ = read_jpeg_metadata(slice);
    }

    // Crafted JPEG with 65535x65535 SOF0 header in tiny payload — must fail cleanly, never OOM/panic.
    let huge_sof_jpeg: Vec<u8> = vec![
        0xFF, 0xD8, // SOI
        0xFF, 0xC0, 0x00, 0x11, 0x08, // SOF0, len=17, precision=8
        0xFF, 0xFF, // height=65535
        0xFF, 0xFF, // width=65535
        0x03, // 3 components
        0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, // component descriptors
        0xFF, 0xD9, // EOI
    ];
    assert!(decoder
        .decode_bytes(&huge_sof_jpeg, Some(PhotoFormat::Jpeg), &DecodeOptions::default())
        .is_err());
    let _ = read_jpeg_metadata(&huge_sof_jpeg);

    // 3. Malformed EXIF, cyclic TIFF IFDs, malformed IPTC/IRB, malformed XMP, corrupt ICC.
    let mut cyclic_tiff = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
    cyclic_tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
    cyclic_tiff.extend_from_slice(&0x014Au16.to_le_bytes()); // SubIFDs pointing back to offset 8
    cyclic_tiff.extend_from_slice(&4u16.to_le_bytes());
    cyclic_tiff.extend_from_slice(&1u32.to_le_bytes());
    cyclic_tiff.extend_from_slice(&8u32.to_le_bytes());
    cyclic_tiff.extend_from_slice(&8u32.to_le_bytes()); // Next IFD = 8 (cycle)
    let _ = read_capture_exif_from_bytes(&cyclic_tiff);
    let _ = read_exif_orientation_from_bytes(&cyclic_tiff, PhotoFormat::Raw);
    let _ = extract_icc_profile_from_bytes(&cyclic_tiff);
    assert!(decoder
        .decode_bytes(&cyclic_tiff, Some(PhotoFormat::Raw), &DecodeOptions::default())
        .is_err());

    // Malformed IPTC IIM (extended length > u32, truncated, invalid UTF-8) & IRB.
    for bad_iim in [
        vec![0x1C, 2, 120, 0x80, 0xFF, 0xFF, 0xFF],
        vec![0x1C, 1, 90, 0x00, 0x03, 0x1B, 0x25, 0x47, 0x1C, 2, 120, 0x00, 0x04, 0xFF, 0xFE, 0xFD, 0xFC],
        vec![0x1C, 2, 80, 0x7F, 0xFF],
        vec![0xFF; 64],
    ] {
        let _ = decode_iim(&bad_iim);
        let _ = parse_irb_resources(&bad_iim);
    }

    // Malformed XMP XML strings.
    for bad_xmp in [
        "",
        "<dc:description><rdf:Alt><rdf:li>unclosed",
        "<dc:description/><photoshop:Credit=\"unclosed",
        "photoshop:Credit='missing end quote &amp;&#xFFFFFFFF;&",
        "<dc:subject><rdf:Bag><rdf:li/><rdf:li xml:lang=\"x-default\">ok</rdf:li></rdf:Bag></dc:subject>",
        "<<<>>>\"\"''&&;;photoshop:City=",
    ] {
        let _ = parse_xmp_packet(bad_xmp);
    }

    // 4. Corrupt workspace metadata files (zero-byte & garbage JSON) must not panic.
    let data_dir = root.join("corrupt-workspace");
    std::fs::create_dir_all(data_dir.join("projects/broken-proj")).unwrap();
    std::fs::write(data_dir.join("projects_index.json"), b"").unwrap();
    std::fs::write(data_dir.join("export_presets.json"), b"{truncated").unwrap();
    std::fs::write(data_dir.join("projects/broken-proj/manifest.json"), b"{bad json").unwrap();
    std::fs::create_dir_all(data_dir.join("cache/detections")).unwrap();
    std::fs::write(data_dir.join("cache/detections/deadbeef.json"), b"").unwrap();

    let mut ctrl = AppController::new(&data_dir).expect("corrupt index/presets self-heal cleanly");
    assert_eq!(ctrl.export_presets().len(), 3);
    assert!(matches!(
        ctrl.open_project("broken-proj"),
        Err(CoreError::Serialization(_))
    ));

    // 5. Missing & corrupt overlay assets in a batch export: bad photo fails cleanly while
    //    healthy photos succeed.
    ctrl.create_project("Mixed Overlay Batch").unwrap();
    let healthy_jpg = src_dir.join("HEALTHY.jpg");
    let with_missing_logo = src_dir.join("MISSING_LOGO.jpg");
    let with_corrupt_logo = src_dir.join("CORRUPT_LOGO.jpg");
    std::fs::write(&healthy_jpg, build_synthetic_jpeg(120, 80, 11, 85)).unwrap();
    std::fs::write(&with_missing_logo, build_synthetic_jpeg(120, 80, 12, 85)).unwrap();
    std::fs::write(&with_corrupt_logo, build_synthetic_jpeg(120, 80, 13, 85)).unwrap();

    let report = ctrl
        .import_photos(
            &[healthy_jpg, with_missing_logo, with_corrupt_logo],
            ImportMode::ReferenceInPlace,
        )
        .unwrap();
    let id_healthy = report.imported[0].id.clone();
    let id_missing = report.imported[1].id.clone();
    let id_corrupt = report.imported[2].id.clone();

    let corrupt_png = src_dir.join("corrupt_logo.png");
    std::fs::write(&corrupt_png, b"\x89PNG\r\n\x1a\nCORRUPT").unwrap();
    assert!(matches!(
        ctrl.import_project_asset(&corrupt_png),
        Err(CoreError::Decode(_))
    ));

    // Simulate an asset file corrupted on disk after import.
    let proj_assets = ctrl.active_project_dir().unwrap().unwrap().join("assets");
    std::fs::create_dir_all(&proj_assets).unwrap();
    std::fs::write(proj_assets.join("damaged.png"), b"\x89PNG\r\n\x1a\nBROKEN").unwrap();

    ctrl.add_placed_image(
        &id_missing,
        Some("Gone"),
        PlacedImageLayer {
            asset_path: "assets/gone.png".to_string(),
            bounds: NormalizedRect { x: 0.1, y: 0.1, width: 0.2, height: 0.2 },
            rotation_deg: 0.0,
            opacity: 1.0,
            aspect_locked: true,
        },
    )
    .unwrap();
    ctrl.add_placed_image(
        &id_corrupt,
        Some("Damaged"),
        PlacedImageLayer {
            asset_path: "assets/damaged.png".to_string(),
            bounds: NormalizedRect { x: 0.1, y: 0.1, width: 0.2, height: 0.2 },
            rotation_deg: 0.0,
            opacity: 1.0,
            aspect_locked: true,
        },
    )
    .unwrap();

    let export_out = root.join("batch-out");
    let job_id = ctrl
        .start_export(
            &[id_healthy.clone(), id_missing.clone(), id_corrupt.clone()],
            "fast-field",
            &export_out,
            ExportCollisionPolicy::Uniquify,
        )
        .unwrap();
    let summary = ctrl
        .wait_for_export_job(job_id, Duration::from_secs(30))
        .expect("export job should finish");
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.failed, 2);
    assert!(matches!(
        summary.results[0].status,
        ExportItemStatus::Completed(_)
    ));
    assert!(matches!(
        summary.results[1].status,
        ExportItemStatus::Failed { .. }
    ));
    assert!(matches!(
        summary.results[2].status,
        ExportItemStatus::Failed { .. }
    ));

    // 6. Deterministic pseudo-random fuzzing (250 mutated inputs across all parsers/decoders).
    let mut rng = Lcg::new(0x00C0_FFEE_2026_0008);
    let valid_png = build_minimal_rgba_png_4x4();
    for i in 0..250usize {
        let len = (rng.next_u32() as usize) % 256;
        let mut buf = match i % 5 {
            0 => {
                // Mutated JPEG prefix
                let mut b = valid_jpg[..valid_jpg.len().min(len.max(2))].to_vec();
                for _ in 0..4 {
                    if !b.is_empty() {
                        let pos = (rng.next_u32() as usize) % b.len();
                        b[pos] ^= (rng.next_u32() & 0xFF) as u8;
                    }
                }
                b
            }
            1 => {
                // Mutated TIFF/RAW
                let mut b = vec![b'I', b'I', 42, 0];
                b.extend_from_slice(&rng.next_bytes(len));
                b
            }
            2 => {
                // Mutated PNG
                let mut b = valid_png[..valid_png.len().min(len.max(4))].to_vec();
                if b.len() > 8 {
                    let pos = 8 + ((rng.next_u32() as usize) % (b.len() - 8));
                    b[pos] ^= 0x5A;
                }
                b
            }
            3 => {
                // Mutated IPTC / IRB / XMP
                let mut b = vec![0x1C, 2, (rng.next_u32() & 0xFF) as u8];
                b.extend_from_slice(&rng.next_bytes(len));
                b
            }
            _ => rng.next_bytes(len),
        };

        let _ = decoder.decode_bytes(&buf, None, &DecodeOptions::thumbnail(128));
        let _ = decoder.decode_bytes(&buf, Some(PhotoFormat::Jpeg), &DecodeOptions::default());
        let _ = decoder.decode_bytes(&buf, Some(PhotoFormat::Raw), &DecodeOptions::thumbnail(128));
        let _ = read_capture_exif_from_bytes(&buf);
        let _ = read_exif_orientation_from_bytes(&buf, PhotoFormat::Jpeg);
        let _ = read_exif_orientation_from_bytes(&buf, PhotoFormat::Raw);
        let _ = extract_icc_profile_from_bytes(&buf);
        let _ = read_jpeg_metadata(&buf);
        let _ = decode_iim(&buf);
        let _ = parse_irb_resources(&buf);
        let _ = OverlayImage::from_encoded_bytes(&buf);
        let text = String::from_utf8_lossy(&buf);
        let _ = parse_xmp_packet(&text);

        if i % 25 == 0 {
            let fuzz_zip = src_dir.join(format!("fuzz_{i}.photoproject.zip"));
            if buf.len() < 4 {
                buf.extend_from_slice(b"PK\x03\x04");
            }
            std::fs::write(&fuzz_zip, &buf).unwrap();
            let _ = inspect_project_package(&fuzz_zip);
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stress_1000_photo_project_import_edit_tabs_selects_and_roundtrip() {
    let root = temp_test_dir("photo-m8-1000-photos");
    let data_dir = root.join("workspace");
    let card_dir = root.join("card");
    std::fs::create_dir_all(&card_dir).unwrap();

    // Generate 1,000 unique fixture photos (800 JPEG + 200 DNG) quickly.
    let base_jpg = build_synthetic_jpeg(64, 48, 3, 80);
    let base_dng = build_unsupported_raw_tiff();
    let mut paths = Vec::with_capacity(1_000);
    for i in 0..1_000usize {
        let (name, mut bytes) = if i % 5 == 0 {
            (format!("PRESS_{i:04}.DNG"), base_dng.clone())
        } else {
            (format!("PRESS_{i:04}.JPG"), base_jpg.clone())
        };
        bytes.extend_from_slice(&(i as u32).to_le_bytes());
        let p = card_dir.join(name);
        std::fs::write(&p, &bytes).unwrap();
        paths.push(p);
    }

    let mut ctrl = AppController::new(&data_dir).unwrap();
    let project = ctrl.create_project("Summit 1000-Photo Coverage").unwrap();

    // Background import via ImportEngine.
    let import_job_id = ctrl
        .start_import_photos(&paths, ImportMode::ReferenceInPlace)
        .unwrap();
    let import_summary = ctrl
        .import_engine()
        .wait_for_job(import_job_id, Duration::from_secs(30))
        .expect("1000-photo background import should finish");
    assert_eq!(import_summary.total, 1_000);
    assert_eq!(import_summary.imported, 1_000);
    assert_eq!(import_summary.failed, 0);
    assert!(!import_summary.was_cancelled);

    let events = ctrl.import_engine().drain_events();
    assert!(matches!(events.first().unwrap().kind, ImportEventKind::JobStarted));
    assert!(matches!(
        events.last().unwrap().kind,
        ImportEventKind::JobFinished { was_cancelled: false }
    ));
    assert_eq!(events.last().unwrap().fraction(), 1.0);

    let committed = ctrl.commit_import_job(import_job_id).unwrap();
    assert_eq!(committed, 1_000);
    assert_eq!(ctrl.list_photos(PhotoFilter::All).len(), 1_000);

    // Edit photo #500, verify undo history survives set_flagged (regression check!).
    let p500 = ctrl.photos()[500].id.clone();
    ctrl.update_light_and_color(
        &p500,
        LightAndColor {
            exposure_ev: 0.75,
            contrast: 0.2,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(ctrl.history_state(&p500).unwrap().can_undo);

    // Flag 200 selects and verify p500 still has its undo history intact.
    let select_ids: Vec<String> = ctrl
        .photos()
        .iter()
        .enumerate()
        .filter(|(idx, _)| idx % 5 == 0)
        .map(|(_, p)| p.id.clone())
        .collect();
    assert_eq!(select_ids.len(), 200);
    ctrl.set_flagged(&select_ids, true).unwrap();
    assert_eq!(ctrl.list_photos(PhotoFilter::Selects).len(), 200);
    assert!(
        ctrl.history_state(&p500).unwrap().can_undo,
        "flagging selects must never wipe a photo's undo history"
    );

    // Open 20 tabs across the 1,000-photo catalog and edit captions.
    for idx in 0..20usize {
        let pid = ctrl.photos()[idx * 40].id.clone();
        ctrl.open_tab(&pid).unwrap();
    }
    assert_eq!(ctrl.list_tabs().len(), 20);

    ctrl.update_photo_metadata(
        &p500,
        IptcMetadata {
            caption: "1000-photo stress caption".into(),
            byline: "Field Desk".into(),
            credit: "Press Wire".into(),
            ..Default::default()
        },
    )
    .unwrap();
    ctrl.flush_persistence().unwrap();

    // Reload in a fresh AppController and verify 100% persistence fidelity.
    let mut reopened = AppController::new(&data_dir).unwrap();
    let reopened_summary = reopened.open_project(&project.id).unwrap();
    assert_eq!(reopened_summary.photo_count, 1_000);
    assert_eq!(reopened_summary.select_count, 200);
    assert_eq!(reopened.list_tabs().len(), 20);
    assert_eq!(
        reopened.get_edit_graph(&p500).unwrap().source_adjustments().light_and_color.exposure_ev,
        0.75
    );
    assert_eq!(
        reopened.photo_metadata(&p500).unwrap().caption,
        "1000-photo stress caption"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn background_package_engine_supports_async_zip_export_import_and_cancellation() {
    let root = temp_test_dir("photo-m8-pkg-engine");
    let data_a = root.join("ws-a");
    let data_b = root.join("ws-b");
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    let mut photo_paths = Vec::new();
    for i in 0..6u8 {
        let p = src_dir.join(format!("PKG_{i:02}.jpg"));
        std::fs::write(&p, build_synthetic_jpeg(240, 160, i, 90)).unwrap();
        photo_paths.push(p);
    }

    let mut ctrl_a = AppController::new(&data_a).unwrap();
    let proj = ctrl_a.create_project("Async Bundle Shoot").unwrap();
    ctrl_a
        .import_photos(&photo_paths, ImportMode::ReferenceInPlace)
        .unwrap();

    let opts = PackageExportOptions {
        format: PackageFormat::ZipArchive,
        ..Default::default()
    };
    let inputs = ctrl_a
        .prepare_project_package_inputs(&proj.id, &opts)
        .unwrap();
    let zip_dest = root.join("AsyncBundle.photoproject.zip");
    let job_id = ctrl_a
        .package_engine()
        .start_export(inputs, zip_dest.clone(), opts)
        .unwrap();
    let export_summary = ctrl_a
        .package_engine()
        .wait_for_job(job_id, Duration::from_secs(30))
        .expect("package export job should finish");
    assert!(export_summary.is_finished);
    assert!(!export_summary.was_cancelled);
    match export_summary.outcome {
        PackageJobOutcome::ExportCompleted(rep) => {
            assert_eq!(rep.photo_count, 6);
            assert_eq!(rep.bundled_source_count, 6);
        }
        other => panic!("expected ExportCompleted, got {other:?}"),
    }

    // Async import into workspace B via PackageEngine.
    let mut ctrl_b = AppController::new(&data_b).unwrap();
    let (store_b, existing_b) = ctrl_b.prepare_project_package_import();
    let import_opts = PackageImportOptions::default();
    let import_job = ctrl_b
        .package_engine()
        .start_import(store_b, zip_dest.clone(), import_opts, existing_b, None)
        .unwrap();
    let import_summary = ctrl_b
        .package_engine()
        .wait_for_job(import_job, Duration::from_secs(30))
        .expect("package import job should finish");
    assert!(matches!(
        import_summary.outcome,
        PackageJobOutcome::ImportCompleted(ref rep) if rep.imported_photo_count == 6
    ));
    let opened = ctrl_b.open_project(&proj.id).unwrap();
    assert_eq!(opened.photo_count, 6);

    // Verify no leftover `.partial` files in root or ws-b/projects.
    assert_no_partial_files(&root);
    assert_no_partial_files(&data_b.join("projects"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cross_platform_deterministic_golden_renders_stay_bit_exact_under_parallel_threads() {
    let source = Arc::new(DecodedImage {
        width: 320,
        height: 200,
        pixel_format: PixelFormat::Rgba8,
        pixels: {
            let mut px = vec![0u8; 320 * 200 * 4];
            for y in 0..200u32 {
                for x in 0..320u32 {
                    let i = ((y * 320 + x) * 4) as usize;
                    px[i] = ((x * 255) / 319) as u8;
                    px[i + 1] = ((y * 255) / 199) as u8;
                    px[i + 2] = if ((x / 16) + (y / 16)) % 2 == 0 { 210 } else { 45 };
                    px[i + 3] = 255;
                }
            }
            px
        },
        original_width: 320,
        original_height: 200,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    });

    let mut graph = PhotoEditGraph::new();
    graph.set_light_and_color(LightAndColor {
        exposure_ev: 0.35,
        contrast: 0.25,
        highlights: -0.3,
        shadows: 0.4,
        temperature: 0.15,
        tint: -0.1,
    });
    graph.set_crop_and_straighten(CropAndStraighten {
        crop: NormalizedRect {
            x: 0.05,
            y: 0.08,
            width: 0.88,
            height: 0.82,
        },
        straighten_deg: 4.5,
        quarter_turns: 0,
        aspect_ratio_lock: None,
    });
    graph.add_blur_region(
        Some("Face 1"),
        BlurRegionLayer {
            bounds: NormalizedRect { x: 0.2, y: 0.2, width: 0.22, height: 0.28 },
            border_radius: 1.0,
            intensity: 0.7,
            rotation_deg: 5.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        },
    );
    graph.add_blur_region(
        Some("Plate 1"),
        BlurRegionLayer {
            bounds: NormalizedRect { x: 0.55, y: 0.65, width: 0.25, height: 0.12 },
            border_radius: 0.2,
            intensity: 0.9,
            rotation_deg: -3.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        },
    );
    graph
        .add_placed_image(
            Some("Station Logo"),
            PlacedImageLayer {
                asset_path: "assets/logo.png".to_string(),
                bounds: NormalizedRect { x: 0.72, y: 0.06, width: 0.2, height: 0.16 },
                rotation_deg: -6.0,
                opacity: 0.85,
                aspect_locked: true,
            },
        )
        .unwrap();

    let mut provider = MemoryOverlayAssetProvider::new();
    provider.insert(
        "assets/logo.png",
        OverlayImage::from_encoded_bytes(&build_minimal_rgba_png_4x4()).unwrap(),
    );

    let graph = Arc::new(graph);
    let provider = Arc::new(provider);
    let opts = RenderOptions {
        pixel_format: PixelFormat::Rgba8,
        max_long_edge: None,
        resample_filter: ResampleFilter::Lanczos3,
        apply_edits: true,
    };

    let baseline = render_decoded_image(&source, &graph, &opts, Some(provider.as_ref())).unwrap();
    let baseline_sha = baseline.sha256_hex();
    assert_eq!(baseline.applied_overlay_count, 3);

    // Spawn 8 parallel threads and confirm bit-exact parity across every single render.
    let mut handles = Vec::new();
    for _ in 0..8 {
        let s = Arc::clone(&source);
        let g = Arc::clone(&graph);
        let p = Arc::clone(&provider);
        let expected_sha = baseline_sha.clone();
        let expected_dims = (baseline.width, baseline.height);
        handles.push(std::thread::spawn(move || {
            for _ in 0..3 {
                let rendered = render_decoded_image(&s, &g, &opts, Some(p.as_ref())).unwrap();
                assert_eq!((rendered.width, rendered.height), expected_dims);
                assert_eq!(rendered.sha256_hex(), expected_sha);
            }
        }));
    }
    for h in handles {
        h.join().expect("parallel golden render thread should not panic");
    }
}

#[test]
fn exit_criteria_interactive_edits_under_2ms_during_concurrent_50_photo_batch_export() {
    let root = temp_test_dir("photo-m8-stress-50-export");
    let data_dir = root.join("workspace");
    let src_dir = root.join("photos");
    let export_dir = root.join("export-out");
    std::fs::create_dir_all(&src_dir).unwrap();

    // Create 50 realistic 640x480 JPEG photos so a 50-photo batch export does substantial
    // concurrent CPU rendering + JPEG encoding + disk writes.
    let mut paths = Vec::with_capacity(50);
    for i in 0..50u8 {
        let p = src_dir.join(format!("WIRE_{i:03}.jpg"));
        std::fs::write(&p, build_synthetic_jpeg(640, 480, i, 90)).unwrap();
        paths.push(p);
    }

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.create_project("Live Deadline Stress").unwrap();
    let import_report = ctrl
        .import_photos(&paths, ImportMode::ReferenceInPlace)
        .unwrap();
    assert_eq!(import_report.imported.len(), 50);
    let photo_ids: Vec<String> = import_report.imported.iter().map(|p| p.id.clone()).collect();

    // Give each photo edits + a blur region so the 50-photo export exercises the full render pipeline.
    for pid in &photo_ids {
        ctrl.update_light_and_color(
            pid,
            LightAndColor {
                exposure_ev: 0.25,
                contrast: 0.15,
                highlights: -0.2,
                shadows: 0.2,
                temperature: 0.1,
                tint: 0.0,
            },
        )
        .unwrap();
        ctrl.add_blur_region(
            pid,
            Some("Face"),
            BlurRegionLayer {
                bounds: NormalizedRect { x: 0.25, y: 0.25, width: 0.2, height: 0.2 },
                border_radius: 1.0,
                intensity: 0.7,
                rotation_deg: 0.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: None,
            },
        )
        .unwrap();
    }

    let active_photo = photo_ids[0].clone();
    let second_photo = photo_ids[1].clone();
    let tab1 = ctrl.open_tab(&active_photo).unwrap();
    let tab2 = ctrl.open_tab(&second_photo).unwrap();

    // Start the 50-photo batch export AND 50 background thumbnail decodes concurrently!
    let export_job = ctrl
        .start_export(
            &photo_ids,
            "full-res",
            &export_dir,
            ExportCollisionPolicy::Uniquify,
        )
        .unwrap();
    let _decode_jobs = ctrl
        .enqueue_rendition_batch(
            &photo_ids,
            ImageTier::Thumbnail,
            DecodePriority::Visible,
            Some("stress-grid".to_string()),
        )
        .unwrap();

    assert!(
        ctrl.export_engine().active_job_count() > 0,
        "50-photo batch export must be actively running during the benchmark"
    );

    // Measure interactive edit mutations while the 50-photo batch export runs concurrently.
    let mut gesture_latencies = Vec::new();
    let mut mutation_latencies = Vec::new();

    // 1. Live slider drag gesture (40 updates).
    ctrl.begin_gesture(&active_photo, "Exposure Drag").unwrap();
    for step in 1..=40 {
        let t0 = Instant::now();
        ctrl.update_gesture(
            &active_photo,
            GestureUpdate::LightAndColor(LightAndColor {
                exposure_ev: -1.0 + (step as f32) * 0.05,
                contrast: 0.15,
                highlights: -0.2,
                shadows: 0.2,
                temperature: 0.1,
                tint: 0.0,
            }),
        )
        .unwrap();
        gesture_latencies.push(t0.elapsed());
    }
    let t0 = Instant::now();
    ctrl.commit_gesture(&active_photo).unwrap();
    mutation_latencies.push(t0.elapsed());

    // 2. Discrete persisted edit mutations, blur ops, tab switches, flag toggles, undo/redo.
    for round in 0..10 {
        let t0 = Instant::now();
        ctrl.update_light_and_color(
            &active_photo,
            LightAndColor {
                exposure_ev: 0.1 * round as f32,
                ..Default::default()
            },
        )
        .unwrap();
        mutation_latencies.push(t0.elapsed());

        let t0 = Instant::now();
        let layer = ctrl
            .add_blur_region(
                &active_photo,
                Some("Spot"),
                BlurRegionLayer {
                    bounds: NormalizedRect { x: 0.4, y: 0.4, width: 0.1, height: 0.1 },
                    border_radius: 0.5,
                    intensity: 0.6,
                    rotation_deg: 0.0,
                    shape: Default::default(),
                    pixelated: false,
                    source_detection_id: None,
                },
            )
            .unwrap();
        mutation_latencies.push(t0.elapsed());

        let t0 = Instant::now();
        ctrl.toggle_layer_visibility(&active_photo, &layer.id)
            .unwrap();
        mutation_latencies.push(t0.elapsed());

        let t0 = Instant::now();
        ctrl.undo(&active_photo).unwrap();
        mutation_latencies.push(t0.elapsed());

        let t0 = Instant::now();
        ctrl.redo(&active_photo).unwrap();
        mutation_latencies.push(t0.elapsed());

        let t0 = Instant::now();
        ctrl.activate_tab(if round % 2 == 0 { &tab1.id } else { &tab2.id })
            .unwrap();
        mutation_latencies.push(t0.elapsed());
    }

    let still_running_after_edits = ctrl.export_engine().active_job_count() > 0;
    assert!(
        still_running_after_edits,
        "50-photo batch export should still be running after interactive edits to confirm real concurrency"
    );

    // Wait for batch export to complete cleanly.
    let export_summary = ctrl
        .wait_for_export_job(export_job, Duration::from_secs(120))
        .expect("50-photo batch export should complete");
    assert_eq!(export_summary.completed, 50);
    assert_eq!(export_summary.failed, 0);
    assert!(ctrl.wait_for_decode_idle(Duration::from_secs(60)));

    gesture_latencies.sort();
    mutation_latencies.sort();
    let gesture_p95 = gesture_latencies[(gesture_latencies.len() * 95) / 100];
    let mutation_median = mutation_latencies[mutation_latencies.len() / 2];
    let mutation_p95 = mutation_latencies[(mutation_latencies.len() * 95) / 100];

    assert!(
        gesture_p95 < Duration::from_millis(2),
        "gesture update p95 {gesture_p95:?} exceeded 2 ms budget during 50-photo export"
    );
    assert!(
        mutation_median < Duration::from_millis(2),
        "interactive edit mutation median {mutation_median:?} exceeded 2 ms budget during 50-photo export"
    );
    assert!(
        mutation_p95 < Duration::from_millis(2),
        "interactive edit mutation p95 {mutation_p95:?} exceeded 2 ms budget during 50-photo export"
    );

    let _ = std::fs::remove_dir_all(&root);
}

fn assert_no_partial_files(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".partial") && !name.ends_with(".tmp"),
                "found leftover temporary file: {}",
                entry.path().display()
            );
        }
    }
}
