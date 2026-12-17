use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use photo_core::decoder::orient_buffer;
use photo_core::metadata::inspect_photo_file;
use photo_core::{
    AppController, CacheConfig, CoreError, DecodeJobStatus, DecodeMode, DecodeOptions,
    DecodePriority, DecodedImage, DefaultImageDecoder, ImageCache, ImageDecoder, ImageTier,
    ImportMode, PhotoFormat, PixelFormat,
};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds a canonical 160x100 asymmetric 4-quadrant RGB8 image:
/// - Top-Left:     Red    (230,  30,  30)
/// - Top-Right:    Green  ( 30, 220,  40)
/// - Bottom-Left:  Blue   ( 30,  40, 230)
/// - Bottom-Right: Yellow (235, 225,  35)
fn build_quadrant_rgb(w: u32, h: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let color = match (x < w / 2, y < h / 2) {
                (true, true) => [230, 30, 30],
                (false, true) => [30, 220, 40],
                (true, false) => [30, 40, 230],
                (false, false) => [235, 225, 35],
            };
            let idx = ((y * w + x) * 3) as usize;
            pixels[idx..idx + 3].copy_from_slice(&color);
        }
    }
    pixels
}

fn encode_baseline_jpeg(w: u32, h: u32, rgb: &[u8], quality: u8) -> Vec<u8> {
    let img = DecodedImage {
        width: w,
        height: h,
        pixel_format: PixelFormat::Rgb8,
        pixels: rgb.to_vec(),
        original_width: w,
        original_height: h,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    };
    img.encode_jpeg(quality).unwrap()
}

/// Injects an APP1 EXIF orientation segment and/or APP2 ICC profile chunks right after SOI.
fn inject_jpeg_segments(
    jpeg: &[u8],
    exif_orientation: Option<u16>,
    icc_chunks: Option<(&[u8], usize)>,
) -> Vec<u8> {
    assert!(jpeg.len() >= 2 && jpeg[0] == 0xFF && jpeg[1] == 0xD8);
    let mut out = Vec::with_capacity(jpeg.len() + 256);
    out.extend_from_slice(&[0xFF, 0xD8]);

    if let Some(orient) = exif_orientation {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 IFD entry
        // Orientation tag 0x0112, SHORT (3), count 1, value = orient
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orient.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

        let seg_len = (2 + 6 + tiff.len()) as u16;
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
    }

    if let Some((icc_bytes, num_chunks)) = icc_chunks {
        let count = num_chunks.max(1);
        let chunk_size = icc_bytes.len().div_ceil(count).max(1);
        let slices: Vec<&[u8]> = icc_bytes.chunks(chunk_size).collect();
        let total = slices.len() as u8;
        // Write chunks in reverse order on purpose when multi-chunk to prove sequence reassembly!
        for (idx, chunk) in slices.iter().enumerate().rev() {
            let seq = (idx + 1) as u8;
            let seg_len = (2 + 12 + 2 + chunk.len()) as u16;
            out.extend_from_slice(&[0xFF, 0xE2]);
            out.extend_from_slice(&seg_len.to_be_bytes());
            out.extend_from_slice(b"ICC_PROFILE\0");
            out.push(seq);
            out.push(total);
            out.extend_from_slice(chunk);
        }
    }

    out.extend_from_slice(&jpeg[2..]);
    out
}

fn sample_pixel(img: &DecodedImage, x: u32, y: u32) -> [u8; 3] {
    let bpp = img.pixel_format.bytes_per_pixel();
    let idx = ((y * img.width + x) as usize) * bpp;
    [img.pixels[idx], img.pixels[idx + 1], img.pixels[idx + 2]]
}

fn assert_quadrants_oriented(img: &DecodedImage, label: &str) {
    let w = img.width;
    let h = img.height;
    let tl = sample_pixel(img, w / 4, h / 4);
    let tr = sample_pixel(img, (w * 3) / 4, h / 4);
    let bl = sample_pixel(img, w / 4, (h * 3) / 4);
    let br = sample_pixel(img, (w * 3) / 4, (h * 3) / 4);

    assert!(
        tl[0] > 160 && tl[1] < 90 && tl[2] < 90,
        "{label}: expected Red top-left, got {tl:?}"
    );
    assert!(
        tr[1] > 150 && tr[0] < 90 && tr[2] < 90,
        "{label}: expected Green top-right, got {tr:?}"
    );
    assert!(
        bl[2] > 160 && bl[0] < 90 && bl[1] < 100,
        "{label}: expected Blue bottom-left, got {bl:?}"
    );
    assert!(
        br[0] > 160 && br[1] > 160 && br[2] < 100,
        "{label}: expected Yellow bottom-right, got {br:?}"
    );
}

/// Builds a valid uncompressed 16-bit Bayer RGGB DNG 1.4 file with:
/// - Full-resolution CFA sensor data in SubIFD 0 (decodable by `rawler`'s `DngDecoder` + PPG demosaic)
/// - Embedded preview image in SubIFD 1 (NewSubfileType = 1, RGB uncompressed TIFF strip so
///   `DngDecoder::preview_image` extracts it directly!)
/// - EXIF Orientation tag + embedded ICC profile (`0x8773`)
fn build_valid_bayer_dng(
    oriented_w: u32,
    oriented_h: u32,
    orientation: u16,
    icc_profile: &[u8],
    include_preview: bool,
) -> Vec<u8> {
    let canonical_rgb = build_quadrant_rgb(oriented_w, oriented_h);
    let inv_orient = match orientation as u8 {
        6 => 8,
        8 => 6,
        o => o,
    };
    let (sensor_w, sensor_h, stored_rgb) =
        orient_buffer(&canonical_rgb, oriented_w, oriented_h, 3, inv_orient);

    // Encode RGGB 16-bit Bayer mosaic from stored_rgb (linear-ish sensor intensities).
    let mut cfa_bytes = Vec::with_capacity((sensor_w * sensor_h * 2) as usize);
    for y in 0..sensor_h {
        for x in 0..sensor_w {
            let idx = ((y * sensor_w + x) * 3) as usize;
            let channel = match (y % 2, x % 2) {
                (0, 0) => stored_rgb[idx],     // R
                (0, 1) => stored_rgb[idx + 1], // G
                (1, 0) => stored_rgb[idx + 1], // G
                _ => stored_rgb[idx + 2],      // B
            };
            // Convert sRGB-ish 0..255 to linear 16-bit sensor value (gamma ~2.2).
            let norm = (channel as f32 / 255.0).powf(2.2);
            let sample = (norm * 60_000.0).round().clamp(0.0, 65_535.0) as u16;
            cfa_bytes.extend_from_slice(&sample.to_le_bytes());
        }
    }

    // Build TIFF/DNG little-endian buffer with clean layout helper.
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at offset 8

    // Helper: write an IFD with sorted tags (TIFF requires ascending tag order).
    #[derive(Clone)]
    struct Entry {
        tag: u16,
        ty: u16,
        count: u32,
        inline_or_data: EntryData,
    }
    #[derive(Clone)]
    enum EntryData {
        Inline([u8; 4]),
        External(Vec<u8>),
        PatchOffset, // placeholder patched after target is written
    }

    fn write_ifd(buf: &mut Vec<u8>, mut entries: Vec<Entry>) -> Vec<(u16, usize)> {
        entries.sort_by_key(|e| e.tag);
        let count = entries.len() as u16;
        buf.extend_from_slice(&count.to_le_bytes());

        let mut value_slots: Vec<(usize, EntryData, u16)> = Vec::new();
        for e in &entries {
            buf.extend_from_slice(&e.tag.to_le_bytes());
            buf.extend_from_slice(&e.ty.to_le_bytes());
            buf.extend_from_slice(&e.count.to_le_bytes());
            let slot_pos = buf.len();
            match &e.inline_or_data {
                EntryData::Inline(bytes) => buf.extend_from_slice(bytes),
                EntryData::External(_) | EntryData::PatchOffset => {
                    buf.extend_from_slice(&0u32.to_le_bytes());
                    value_slots.push((slot_pos, e.inline_or_data.clone(), e.tag));
                }
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

        let mut patches = Vec::new();
        for (slot_pos, data, tag) in value_slots {
            match data {
                EntryData::External(bytes) => {
                    if !buf.len().is_multiple_of(2) {
                        buf.push(0);
                    }
                    let off = buf.len() as u32;
                    buf[slot_pos..slot_pos + 4].copy_from_slice(&off.to_le_bytes());
                    buf.extend_from_slice(&bytes);
                }
                EntryData::PatchOffset => {
                    patches.push((tag, slot_pos));
                }
                EntryData::Inline(_) => {}
            }
        }
        patches
    }

    // sRGB D65 XYZ->RGB matrix (inverse of Bradford/D65 RGB->XYZ) so RawDevelop produces vivid RGB.
    // Standard XYZ D65 -> linear sRGB matrix:
    //  [ 3.2406, -1.5372, -0.4986 ]
    //  [-0.9689,  1.8758,  0.0415 ]
    //  [ 0.0557, -0.2040,  1.0570 ]
    let mut color_matrix1 = Vec::with_capacity(9 * 8);
    let xyz_to_srgb: [i32; 9] = [
        32406, -15372, -4986, -9689, 18758, 415, 557, -2040, 10570,
    ];
    for num in xyz_to_srgb {
        color_matrix1.extend_from_slice(&num.to_le_bytes());
        color_matrix1.extend_from_slice(&10_000i32.to_le_bytes());
    }

    let mut as_shot_neutral = Vec::with_capacity(3 * 8);
    for _ in 0..3 {
        as_shot_neutral.extend_from_slice(&10_000u32.to_le_bytes());
        as_shot_neutral.extend_from_slice(&10_000u32.to_le_bytes());
    }

    let subifd_count = if include_preview { 2u32 } else { 1u32 };
    let mut ifd0_entries = vec![
        Entry {
            tag: 0x00FE, // NewSubfileType = 1 (reduced-res / container root)
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(1u32.to_le_bytes()),
        },
        Entry {
            tag: 0x010F, // Make
            ty: 2,
            count: 10,
            inline_or_data: EntryData::External(b"TestMaker\0".to_vec()),
        },
        Entry {
            tag: 0x0110, // Model
            ty: 2,
            count: 9,
            inline_or_data: EntryData::External(b"TestDNG1\0".to_vec()),
        },
        Entry {
            tag: 0x0112, // Orientation
            ty: 3,
            count: 1,
            inline_or_data: EntryData::Inline([
                orientation.to_le_bytes()[0],
                orientation.to_le_bytes()[1],
                0,
                0,
            ]),
        },
        Entry {
            tag: 0x014A, // SubIFDs
            ty: 4,
            count: subifd_count,
            inline_or_data: if subifd_count == 1 {
                EntryData::PatchOffset
            } else {
                EntryData::External(vec![0u8; 8])
            },
        },
        Entry {
            tag: 0x8773, // InterColorProfile
            ty: 7,
            count: icc_profile.len() as u32,
            inline_or_data: EntryData::External(icc_profile.to_vec()),
        },
        Entry {
            tag: 0xC612, // DNGVersion = 1.4.0.0
            ty: 1,
            count: 4,
            inline_or_data: EntryData::Inline([1, 4, 0, 0]),
        },
        Entry {
            tag: 0xC614, // UniqueCameraModel
            ty: 2,
            count: 9,
            inline_or_data: EntryData::External(b"TestDNG1\0".to_vec()),
        },
        Entry {
            tag: 0xC621, // ColorMatrix1 (SRATIONAL = 10)
            ty: 10,
            count: 9,
            inline_or_data: EntryData::External(color_matrix1),
        },
        Entry {
            tag: 0xC628, // AsShotNeutral (RATIONAL = 5)
            ty: 5,
            count: 3,
            inline_or_data: EntryData::External(as_shot_neutral),
        },
        Entry {
            tag: 0xC65A, // CalibrationIlluminant1 = 21 (D65)
            ty: 3,
            count: 1,
            inline_or_data: EntryData::Inline([21, 0, 0, 0]),
        },
    ];

    // If include_preview is true, find where the SubIFDs array bytes are written so we can patch them.
    let subifd_patches = write_ifd(&mut buf, std::mem::take(&mut ifd0_entries));
    let subifd_array_offset: usize = if subifd_count == 2 {
        // Locate tag 0x014A inside IFD0 to read its external offset.
        let mut found = 0usize;
        let ifd0_count = u16::from_le_bytes([buf[8], buf[9]]) as usize;
        for i in 0..ifd0_count {
            let off = 10 + i * 12;
            let tag = u16::from_le_bytes([buf[off], buf[off + 1]]);
            if tag == 0x014A {
                found = u32::from_le_bytes([
                    buf[off + 8],
                    buf[off + 9],
                    buf[off + 10],
                    buf[off + 11],
                ]) as usize;
            }
        }
        found
    } else {
        subifd_patches
            .iter()
            .find(|(tag, _)| *tag == 0x014A)
            .unwrap()
            .1
    };

    if !buf.len().is_multiple_of(2) {
        buf.push(0);
    }
    let raw_subifd_offset = buf.len() as u32;

    // Write SubIFD 0 (Full-resolution 16-bit Bayer CFA RAW image)
    let raw_entries = vec![
        Entry {
            tag: 0x00FE, // NewSubfileType = 0 (Full-res RAW)
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(0u32.to_le_bytes()),
        },
        Entry {
            tag: 0x0100, // ImageWidth
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(sensor_w.to_le_bytes()),
        },
        Entry {
            tag: 0x0101, // ImageLength
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(sensor_h.to_le_bytes()),
        },
        Entry {
            tag: 0x0102, // BitsPerSample = 16
            ty: 3,
            count: 1,
            inline_or_data: EntryData::Inline([16, 0, 0, 0]),
        },
        Entry {
            tag: 0x0103, // Compression = 1 (Uncompressed)
            ty: 3,
            count: 1,
            inline_or_data: EntryData::Inline([1, 0, 0, 0]),
        },
        Entry {
            tag: 0x0106, // PhotometricInterpretation = 32803 (CFA)
            ty: 3,
            count: 1,
            inline_or_data: EntryData::Inline([
                32803u16.to_le_bytes()[0],
                32803u16.to_le_bytes()[1],
                0,
                0,
            ]),
        },
        Entry {
            tag: 0x0111, // StripOffsets
            ty: 4,
            count: 1,
            inline_or_data: EntryData::PatchOffset,
        },
        Entry {
            tag: 0x0115, // SamplesPerPixel = 1
            ty: 3,
            count: 1,
            inline_or_data: EntryData::Inline([1, 0, 0, 0]),
        },
        Entry {
            tag: 0x0116, // RowsPerStrip = sensor_h
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(sensor_h.to_le_bytes()),
        },
        Entry {
            tag: 0x0117, // StripByteCounts
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline((cfa_bytes.len() as u32).to_le_bytes()),
        },
        Entry {
            tag: 0x828D, // CFARepeatPatternDim = [2, 2]
            ty: 3,
            count: 2,
            inline_or_data: EntryData::Inline([2, 0, 2, 0]),
        },
        Entry {
            tag: 0x828E, // CFAPattern = [0, 1, 1, 2] (RGGB)
            ty: 1,
            count: 4,
            inline_or_data: EntryData::Inline([0, 1, 1, 2]),
        },
        Entry {
            tag: 0xC61A, // BlackLevel = 0
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(0u32.to_le_bytes()),
        },
        Entry {
            tag: 0xC61D, // WhiteLevel = 60000
            ty: 4,
            count: 1,
            inline_or_data: EntryData::Inline(60_000u32.to_le_bytes()),
        },
    ];

    let raw_patches = write_ifd(&mut buf, raw_entries);
    if !buf.len().is_multiple_of(2) {
        buf.push(0);
    }
    let cfa_data_offset = buf.len() as u32;
    let strip_patch_pos = raw_patches.iter().find(|(tag, _)| *tag == 0x0111).unwrap().1;
    buf[strip_patch_pos..strip_patch_pos + 4].copy_from_slice(&cfa_data_offset.to_le_bytes());
    buf.extend_from_slice(&cfa_bytes);

    if include_preview {
        if !buf.len().is_multiple_of(2) {
            buf.push(0);
        }
        let preview_subifd_offset = buf.len() as u32;
        let preview_entries = vec![
            Entry {
                tag: 0x00FE, // NewSubfileType = 1 (Preview)
                ty: 4,
                count: 1,
                inline_or_data: EntryData::Inline(1u32.to_le_bytes()),
            },
            Entry {
                tag: 0x0100, // ImageWidth
                ty: 4,
                count: 1,
                inline_or_data: EntryData::Inline(sensor_w.to_le_bytes()),
            },
            Entry {
                tag: 0x0101, // ImageLength
                ty: 4,
                count: 1,
                inline_or_data: EntryData::Inline(sensor_h.to_le_bytes()),
            },
            Entry {
                tag: 0x0102, // BitsPerSample = [8, 8, 8]
                ty: 3,
                count: 3,
                inline_or_data: EntryData::External(vec![8, 0, 8, 0, 8, 0]),
            },
            Entry {
                tag: 0x0103, // Compression = 1 (Uncompressed)
                ty: 3,
                count: 1,
                inline_or_data: EntryData::Inline([1, 0, 0, 0]),
            },
            Entry {
                tag: 0x0106, // PhotometricInterpretation = 2 (RGB)
                ty: 3,
                count: 1,
                inline_or_data: EntryData::Inline([2, 0, 0, 0]),
            },
            Entry {
                tag: 0x0111, // StripOffsets
                ty: 4,
                count: 1,
                inline_or_data: EntryData::PatchOffset,
            },
            Entry {
                tag: 0x0115, // SamplesPerPixel = 3
                ty: 3,
                count: 1,
                inline_or_data: EntryData::Inline([3, 0, 0, 0]),
            },
            Entry {
                tag: 0x0116, // RowsPerStrip
                ty: 4,
                count: 1,
                inline_or_data: EntryData::Inline(sensor_h.to_le_bytes()),
            },
            Entry {
                tag: 0x0117, // StripByteCounts
                ty: 4,
                count: 1,
                inline_or_data: EntryData::Inline((stored_rgb.len() as u32).to_le_bytes()),
            },
        ];
        let prev_patches = write_ifd(&mut buf, preview_entries);
        if !buf.len().is_multiple_of(2) {
            buf.push(0);
        }
        let preview_data_offset = buf.len() as u32;
        let p_strip_pos = prev_patches
            .iter()
            .find(|(tag, _)| *tag == 0x0111)
            .unwrap()
            .1;
        buf[p_strip_pos..p_strip_pos + 4].copy_from_slice(&preview_data_offset.to_le_bytes());
        buf.extend_from_slice(&stored_rgb);

        buf[subifd_array_offset..subifd_array_offset + 4]
            .copy_from_slice(&raw_subifd_offset.to_le_bytes());
        buf[subifd_array_offset + 4..subifd_array_offset + 8]
            .copy_from_slice(&preview_subifd_offset.to_le_bytes());
    } else {
        buf[subifd_array_offset..subifd_array_offset + 4]
            .copy_from_slice(&raw_subifd_offset.to_le_bytes());
    }

    buf
}

/// Builds a format-accurate TIFF-based camera RAW container (CR2, NEF, ARW, ORF, RW2)
/// containing camera Make/Model, EXIF Orientation, and an embedded preview JPEG.
fn build_camera_raw_with_embedded_jpeg(
    magic: [u8; 4],
    big_endian: bool,
    make: &str,
    orientation: u16,
    embedded_jpeg: &[u8],
) -> Vec<u8> {
    let u16_b = |v: u16| if big_endian { v.to_be_bytes() } else { v.to_le_bytes() };
    let u32_b = |v: u32| if big_endian { v.to_be_bytes() } else { v.to_le_bytes() };

    let mut make_bytes = make.as_bytes().to_vec();
    make_bytes.push(0);

    let mut out = Vec::new();
    out.extend_from_slice(&magic);
    out.extend_from_slice(&u32_b(8)); // IFD0 at 8

    // IFD0: 4 entries (Make 0x010F, Orientation 0x0112, JPEGInterchangeFormat 0x0201, JPEGInterchangeFormatLength 0x0202)
    let entry_count = 4u16;
    let data_start = 8u32 + 2 + (entry_count as u32) * 12 + 4;
    let make_offset = data_start;
    let jpeg_offset = make_offset + make_bytes.len() as u32 + (make_bytes.len() as u32 % 2);

    out.extend_from_slice(&u16_b(entry_count));

    // 0x010F Make (ASCII = 2)
    out.extend_from_slice(&u16_b(0x010F));
    out.extend_from_slice(&u16_b(2));
    out.extend_from_slice(&u32_b(make_bytes.len() as u32));
    out.extend_from_slice(&u32_b(make_offset));

    // 0x0112 Orientation (SHORT = 3)
    out.extend_from_slice(&u16_b(0x0112));
    out.extend_from_slice(&u16_b(3));
    out.extend_from_slice(&u32_b(1));
    out.extend_from_slice(&u16_b(orientation));
    out.extend_from_slice(&[0, 0]);

    // 0x0201 JPEGInterchangeFormat (LONG = 4)
    out.extend_from_slice(&u16_b(0x0201));
    out.extend_from_slice(&u16_b(4));
    out.extend_from_slice(&u32_b(1));
    out.extend_from_slice(&u32_b(jpeg_offset));

    // 0x0202 JPEGInterchangeFormatLength (LONG = 4)
    out.extend_from_slice(&u16_b(0x0202));
    out.extend_from_slice(&u16_b(4));
    out.extend_from_slice(&u32_b(1));
    out.extend_from_slice(&u32_b(embedded_jpeg.len() as u32));

    // Next IFD = 0
    out.extend_from_slice(&u32_b(0));

    out.extend_from_slice(&make_bytes);
    if !make_bytes.len().is_multiple_of(2) {
        out.push(0);
    }
    assert_eq!(out.len() as u32, jpeg_offset);
    out.extend_from_slice(embedded_jpeg);
    out
}

/// Builds a Fujifilm RAF container wrapping an embedded JPEG preview at the standard offset 84 header.
fn build_fujifilm_raf(embedded_jpeg: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 128];
    out[..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
    let jpeg_offset = 128u32;
    let jpeg_len = embedded_jpeg.len() as u32;
    out[84..88].copy_from_slice(&jpeg_offset.to_be_bytes());
    out[88..92].copy_from_slice(&jpeg_len.to_be_bytes());
    out.extend_from_slice(embedded_jpeg);
    out
}

#[test]
fn decodes_baseline_and_progressive_jpeg_with_all_exif_orientations_and_icc_profiles() {
    let decoder = DefaultImageDecoder::new();
    let canonical = build_quadrant_rgb(160, 100);

    // 1. Baseline JPEG -> RGB8 and RGBA8
    let baseline_bytes = encode_baseline_jpeg(160, 100, &canonical, 95);
    let rgb = decoder
        .decode_bytes(
            &baseline_bytes,
            Some(PhotoFormat::Jpeg),
            &DecodeOptions::full_quality(PixelFormat::Rgb8),
        )
        .expect("baseline RGB8 decode should succeed");
    assert_eq!((rgb.width, rgb.height), (160, 100));
    assert_eq!(rgb.byte_len(), 160 * 100 * 3);
    assert_quadrants_oriented(&rgb, "baseline RGB8");

    let rgba = decoder
        .decode_bytes(
            &baseline_bytes,
            Some(PhotoFormat::Jpeg),
            &DecodeOptions::full_quality(PixelFormat::Rgba8),
        )
        .expect("baseline RGBA8 decode should succeed");
    assert_eq!((rgba.width, rgba.height), (160, 100));
    assert_eq!(rgba.byte_len(), 160 * 100 * 4);
    assert!(rgba.pixels.chunks_exact(4).all(|px| px[3] == 255));
    assert_quadrants_oriented(&rgba, "baseline RGBA8");

    // 2. Real SOF2 Progressive JPEG fixture -> RGB8 and RGBA8
    let prog_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/progressive_quadrants.jpg");
    let prog_raw = std::fs::read(&prog_path).expect("progressive fixture must exist");
    assert!(
        prog_raw.windows(2).any(|w| w == [0xFF, 0xC2]),
        "fixture must be a true progressive JPEG (SOF2)"
    );
    let prog_rgb = decoder
        .decode_file(&prog_path, &DecodeOptions::full_quality(PixelFormat::Rgb8))
        .expect("progressive RGB8 decode should succeed");
    assert_eq!((prog_rgb.width, prog_rgb.height), (160, 100));
    assert_eq!(prog_rgb.byte_len(), 160 * 100 * 3);
    assert_quadrants_oriented(&prog_rgb, "progressive RGB8");

    let prog_rgba = decoder
        .decode_file(&prog_path, &DecodeOptions::full_quality(PixelFormat::Rgba8))
        .expect("progressive RGBA8 decode should succeed");
    assert_eq!((prog_rgba.width, prog_rgba.height), (160, 100));
    assert_eq!(prog_rgba.byte_len(), 160 * 100 * 4);
    assert_quadrants_oriented(&prog_rgba, "progressive RGBA8");

    // 3. All 8 EXIF Orientations (1..=8) produce identical upright 160x100 quadrants!
    let inverse = |o: u8| match o {
        6 => 8,
        8 => 6,
        other => other,
    };
    for orient in 1..=8u8 {
        let (sw, sh, stored) = orient_buffer(&canonical, 160, 100, 3, inverse(orient));
        let stored_jpg = encode_baseline_jpeg(sw, sh, &stored, 95);
        let tagged = inject_jpeg_segments(&stored_jpg, Some(orient as u16), None);

        let decoded = decoder
            .decode_bytes(
                &tagged,
                Some(PhotoFormat::Jpeg),
                &DecodeOptions::full_quality(PixelFormat::Rgba8),
            )
            .unwrap_or_else(|e| panic!("orientation {orient} decode failed: {e}"));

        assert_eq!(decoded.exif_orientation, orient);
        assert_eq!(
            (decoded.width, decoded.height),
            (160, 100),
            "orientation {orient} should normalize to 160x100"
        );
        assert_eq!((decoded.original_width, decoded.original_height), (160, 100));
        assert_quadrants_oriented(&decoded, &format!("EXIF orientation {orient}"));
    }

    // 4. Multi-chunk ICC color-profile extraction (3 out-of-order APP2 segments)
    let fake_icc: Vec<u8> = (0..512).map(|i| ((i * 37 + 13) & 0xFF) as u8).collect();
    let icc_jpeg = inject_jpeg_segments(&baseline_bytes, Some(1), Some((&fake_icc, 3)));
    let decoded_icc = decoder
        .decode_bytes(
            &icc_jpeg,
            Some(PhotoFormat::Jpeg),
            &DecodeOptions::full_quality(PixelFormat::Rgb8),
        )
        .expect("ICC JPEG decode should succeed");
    assert_eq!(
        decoded_icc.icc_profile.as_deref(),
        Some(fake_icc.as_slice()),
        "multi-chunk ICC profile must reassemble byte-for-byte"
    );
}

#[test]
fn decodes_dng_preview_and_full_linear_demosaic_plus_major_camera_raws() {
    let dir = temp_dir("photo-m3-raws");
    let decoder = DefaultImageDecoder::new();

    // 1. Valid 16-bit Bayer RGGB DNG with Orientation 6 + embedded preview + ICC profile
    let icc = b"DNG_TEST_DISPLAY_P3_ICC_PROFILE_BYTES";
    let dng_bytes = build_valid_bayer_dng(160, 100, 6, icc, true);
    let dng_path = dir.join("IMG_0001.DNG");
    std::fs::write(&dng_path, &dng_bytes).unwrap();

    // FastPreview mode uses embedded preview, normalizes Orientation 6 -> 160x100, preserves ICC.
    let dng_preview = decoder
        .decode_file(
            &dng_path,
            &DecodeOptions {
                mode: DecodeMode::FastPreview,
                pixel_format: PixelFormat::Rgba8,
                max_long_edge: None,
                apply_exif_orientation: true,
            },
        )
        .expect("DNG FastPreview decode should succeed");
    assert!(
        dng_preview.used_embedded_preview,
        "FastPreview should use DNG embedded preview"
    );
    assert_eq!(dng_preview.exif_orientation, 6);
    assert_eq!((dng_preview.width, dng_preview.height), (160, 100));
    assert_eq!(dng_preview.byte_len(), 160 * 100 * 4);
    assert_eq!(dng_preview.icc_profile.as_deref(), Some(icc.as_slice()));
    assert_quadrants_oriented(&dng_preview, "DNG FastPreview (Orientation 6)");

    // FullQuality mode runs full rawler Bayer PPG demosaicing + white balance + calibration + sRGB.
    let dng_full = decoder
        .decode_file(&dng_path, &DecodeOptions::full_quality(PixelFormat::Rgb8))
        .expect("DNG FullQuality demosaic should succeed");
    assert!(
        !dng_full.used_embedded_preview,
        "FullQuality must run full RAW demosaic, not embedded preview"
    );
    assert_eq!(dng_full.exif_orientation, 6);
    assert_eq!((dng_full.width, dng_full.height), (160, 100));
    assert_eq!(dng_full.byte_len(), 160 * 100 * 3);
    assert_quadrants_oriented(&dng_full, "DNG FullQuality PPG demosaic");

    // Linear RAW decode (no sRGB gamma): verifies true linear floating-point pipeline.
    let linear = decoder
        .decode_linear_raw_file(&dng_path)
        .expect("DNG linear RAW decode should succeed");
    assert_eq!((linear.width, linear.height), (160, 100));
    assert_eq!(linear.pixels.len(), 160 * 100 * 3);
    assert_eq!(linear.exif_orientation, 6);
    // Check top-left red quadrant in linear space: R dominates G and B.
    let tl_idx = ((25 * 160 + 40) * 3) as usize;
    assert!(
        linear.pixels[tl_idx] > 0.4
            && linear.pixels[tl_idx + 1] < 0.1
            && linear.pixels[tl_idx + 2] < 0.1,
        "linear DNG top-left pixel should be red: {:?}",
        &linear.pixels[tl_idx..tl_idx + 3]
    );

    // Sensor-only DNG (no embedded preview) seamlessly falls back to full demosaic even in FastPreview!
    let sensor_only_dng = dir.join("SENSOR_ONLY.DNG");
    std::fs::write(
        &sensor_only_dng,
        build_valid_bayer_dng(120, 80, 1, b"", false),
    )
    .unwrap();
    let fallback = decoder
        .decode_file(&sensor_only_dng, &DecodeOptions::thumbnail(320))
        .expect("sensor-only DNG should fall back to demosaic");
    assert!(!fallback.used_embedded_preview);
    assert_eq!((fallback.width, fallback.height), (120, 80));
    assert_quadrants_oriented(&fallback, "sensor-only DNG fallback");

    // 2. Major camera RAW formats (CR2, NEF, ARW, RAF, ORF, RW2) with EXIF rotations
    let canonical = build_quadrant_rgb(160, 100);
    let make_rotated_jpg = |orient: u8| {
        let inv = match orient {
            6 => 8,
            8 => 6,
            o => o,
        };
        let (sw, sh, stored) = orient_buffer(&canonical, 160, 100, 3, inv);
        encode_baseline_jpeg(sw, sh, &stored, 95)
    };

    let fixtures: [(&str, Vec<u8>, u8); 6] = [
        (
            "CANON_01.CR2",
            build_camera_raw_with_embedded_jpeg(
                [b'I', b'I', 42, 0],
                false,
                "Canon",
                6,
                &make_rotated_jpg(6),
            ),
            6,
        ),
        (
            "NIKON_01.NEF",
            build_camera_raw_with_embedded_jpeg(
                [b'M', b'M', 0, 42],
                true,
                "NIKON CORPORATION",
                8,
                &make_rotated_jpg(8),
            ),
            8,
        ),
        (
            "SONY_01.ARW",
            build_camera_raw_with_embedded_jpeg(
                [b'I', b'I', 42, 0],
                false,
                "SONY",
                3,
                &make_rotated_jpg(3),
            ),
            3,
        ),
        (
            "FUJI_01.RAF",
            build_fujifilm_raf(&inject_jpeg_segments(&make_rotated_jpg(6), Some(6), None)),
            6,
        ),
        (
            "OLY_01.ORF",
            build_camera_raw_with_embedded_jpeg(
                [b'I', b'I', 0x52, 0x4F],
                false,
                "OLYMPUS CORPORATION",
                1,
                &make_rotated_jpg(1),
            ),
            1,
        ),
        (
            "PANA_01.RW2",
            build_camera_raw_with_embedded_jpeg(
                [b'I', b'I', 0x55, 0x00],
                false,
                "Panasonic",
                2,
                &make_rotated_jpg(2),
            ),
            2,
        ),
    ];

    for (name, bytes, expected_orient) in fixtures {
        let path = dir.join(name);
        std::fs::write(&path, &bytes).unwrap();
        let meta = inspect_photo_file(&path).unwrap().unwrap();
        assert_eq!(meta.format, PhotoFormat::Raw, "{name} should be Raw");

        let decoded = decoder
            .decode_file(
                &path,
                &DecodeOptions {
                    mode: DecodeMode::FastPreview,
                    pixel_format: PixelFormat::Rgba8,
                    max_long_edge: None,
                    apply_exif_orientation: true,
                },
            )
            .unwrap_or_else(|e| panic!("{name} preview decode failed: {e}"));

        assert!(decoded.used_embedded_preview, "{name} should use preview");
        assert_eq!(decoded.exif_orientation, expected_orient, "{name} orient");
        assert_eq!(
            (decoded.width, decoded.height),
            (160, 100),
            "{name} oriented dimensions"
        );
        assert_quadrants_oriented(&decoded, name);

        // Original source file must remain 100% untouched.
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    // 3. Corrupt / empty / truncated files fail cleanly without panicking.
    for (name, data) in [
        ("zero.jpg", Vec::new()),
        ("zero.dng", Vec::new()),
        ("truncated.jpg", vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]),
        ("garbage.arw", vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01]),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        let res = decoder.decode_file(&path, &DecodeOptions::thumbnail(320));
        assert!(
            matches!(res, Err(CoreError::Decode(_))),
            "{name} should return CoreError::Decode, got {res:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_tier_cache_generates_thumbnails_and_proxies_and_enforces_eviction_budgets() {
    let data_dir = temp_dir("photo-m3-cache-data");
    let src_dir = temp_dir("photo-m3-cache-src");

    // Create a 2400x1600 landscape JPEG photo.
    let big_rgb = build_quadrant_rgb(2400, 1600);
    let big_jpg = encode_baseline_jpeg(2400, 1600, &big_rgb, 85);
    let photo_path = src_dir.join("HERO_001.JPG");
    std::fs::write(&photo_path, &big_jpg).unwrap();

    let mut ctrl = AppController::new(&data_dir).unwrap();
    let project = ctrl.create_project("Field Assignment").unwrap();
    let report = ctrl
        .import_photos(std::slice::from_ref(&photo_path), ImportMode::ReferenceInPlace)
        .unwrap();
    assert_eq!(report.imported.len(), 1);
    let photo_id = report.imported[0].id.clone();

    // Generate Thumbnail (320px long edge) & Proxy (2048px long edge).
    let (thumb_img, thumb_info) = ctrl
        .get_or_generate_rendition(&photo_id, ImageTier::Thumbnail, PixelFormat::Rgba8)
        .unwrap();
    assert_eq!((thumb_img.width, thumb_img.height), (320, 213));
    assert_eq!((thumb_img.original_width, thumb_img.original_height), (2400, 1600));
    assert!(thumb_info.disk_path.as_ref().is_some_and(|p| p.is_file()));
    assert_quadrants_oriented(&thumb_img, "cached 320px thumbnail");

    let (proxy_img, proxy_info) = ctrl
        .get_or_generate_rendition(&photo_id, ImageTier::Proxy, PixelFormat::Rgba8)
        .unwrap();
    assert_eq!((proxy_img.width, proxy_img.height), (2048, 1365));
    assert_eq!((proxy_img.original_width, proxy_img.original_height), (2400, 1600));
    assert!(proxy_info.disk_path.as_ref().is_some_and(|p| p.is_file()));

    // Immediate lookup hits L1 memory cache.
    let (_, mem_hit) = ctrl
        .get_or_generate_rendition(&photo_id, ImageTier::Thumbnail, PixelFormat::Rgba8)
        .unwrap();
    assert!(mem_hit.from_memory_cache);

    // Clearing L1 memory cache falls back to L2 disk cache (and promotes back to L1).
    ctrl.clear_memory_cache();
    assert_eq!(ctrl.cache_stats().memory_entries, 0);
    let (disk_img, disk_hit) = ctrl
        .get_or_generate_rendition(&photo_id, ImageTier::Thumbnail, PixelFormat::Rgba8)
        .unwrap();
    assert!(disk_hit.from_disk_cache);
    assert_eq!((disk_img.width, disk_img.height), (320, 213));

    // Reopen controller from scratch: disk cache persists across restarts!
    drop(ctrl);
    let mut reopened = AppController::new(&data_dir).unwrap();
    reopened.open_project(&project.id).unwrap();
    let reopened_lookup = reopened
        .lookup_cached_rendition(&photo_id, ImageTier::Proxy)
        .unwrap()
        .expect("proxy should persist in disk cache across restart");
    assert!(reopened_lookup.from_disk_cache);
    assert_eq!((reopened_lookup.width, reopened_lookup.height), (2048, 1365));

    // Tighten disk budget so eviction keeps storage bounded.
    let mut tight = reopened.cache_config();
    tight.disk_budget_bytes = 20_000; // Small enough to evict the 2048px proxy while keeping tiny thumbnail or bounding total
    tight.memory_budget_bytes = 64 * 1024;
    reopened.set_cache_config(tight).unwrap();
    let stats = reopened.cache_stats();
    assert!(stats.disk_bytes <= stats.disk_budget_bytes);
    assert!(stats.memory_bytes <= stats.memory_budget_bytes);
    assert!(stats.disk_evictions >= 1);

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&src_dir);
}

#[test]
fn exit_criteria_200_photo_background_thumbnails_run_off_caller_thread_and_respect_cancellation() {
    let data_dir = temp_dir("photo-m3-200-data");
    let src_dir = temp_dir("photo-m3-200-src");

    // Generate 200 distinct real JPEG fixtures (each slightly varied so SHA-256 content hashes are unique!).
    let base_rgb = build_quadrant_rgb(240, 160);
    let mut paths = Vec::with_capacity(200);
    for i in 0..200u32 {
        let mut rgb = base_rgb.clone();
        // Stamp unique pixel signature into first pixel so every file has a unique SHA-256 hash.
        rgb[0] = ((200 + i) % 256) as u8;
        rgb[1] = ((i * 7) % 256) as u8;
        rgb[2] = ((i * 13) % 256) as u8;
        let jpg = encode_baseline_jpeg(240, 160, &rgb, 80);
        let path = src_dir.join(format!("SHOOT_{i:04}.JPG"));
        std::fs::write(&path, jpg).unwrap();
        paths.push(path);
    }

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.create_project("200-Photo Press Shoot").unwrap();
    let report = ctrl
        .import_photos(&paths, ImportMode::ReferenceInPlace)
        .unwrap();
    assert_eq!(report.imported.len(), 200);
    let photo_ids: Vec<String> = report.imported.iter().map(|p| p.id.clone()).collect();

    // -------------------------------------------------------------------------
    // Phase 1: Enqueue all 200 thumbnails off the caller thread and verify completion.
    // -------------------------------------------------------------------------
    let caller_thread_name = std::thread::current()
        .name()
        .unwrap_or("main")
        .to_string();

    let job_ids = ctrl
        .enqueue_rendition_batch(
            &photo_ids,
            ImageTier::Thumbnail,
            DecodePriority::Visible,
            Some("review-grid-200".to_string()),
        )
        .unwrap();
    assert_eq!(job_ids.len(), 200);

    // Wait for worker pool to drain all 200 jobs.
    assert!(
        ctrl.wait_for_decode_idle(Duration::from_secs(30)),
        "200 thumbnail jobs should complete well within 30 seconds"
    );

    let events = ctrl.drain_decode_events();
    assert_eq!(events.len(), 200);
    for ev in &events {
        assert_ne!(
            ev.worker_thread, caller_thread_name,
            "decode must execute off the caller thread"
        );
        assert!(
            ev.worker_thread.starts_with("photo-decode-"),
            "unexpected worker thread name: {}",
            ev.worker_thread
        );
        match &ev.status {
            DecodeJobStatus::Completed(info) => {
                assert_eq!((info.width, info.height), (240, 160));
                assert!(info.disk_path.as_ref().is_some_and(|p| p.is_file()));
            }
            other => panic!("expected Completed for {}, got {other:?}", ev.photo_id),
        }
    }

    // -------------------------------------------------------------------------
    // Phase 2: Clear cache, enqueue 200 Prefetch thumbnails + 1 Immediate active-tab proxy,
    //          then immediately cancel the 200-photo scroll batch!
    // -------------------------------------------------------------------------
    ctrl.clear_disk_cache().unwrap();
    assert_eq!(ctrl.cache_stats().disk_entries, 0);

    let batch_jobs = ctrl
        .enqueue_rendition_batch(
            &photo_ids,
            ImageTier::Thumbnail,
            DecodePriority::Prefetch,
            Some("stale-scroll-batch".to_string()),
        )
        .unwrap();
    assert_eq!(batch_jobs.len(), 200);

    let active_tab_job = ctrl
        .enqueue_rendition(
            &photo_ids[199],
            ImageTier::Proxy,
            DecodePriority::Immediate,
            Some("active-tab".to_string()),
        )
        .unwrap();

    // Immediately cancel the stale 200-photo scroll batch while keeping the active tab alive.
    let cancelled_requested = ctrl.cancel_decode_batch("stale-scroll-batch");
    assert!(
        cancelled_requested > 0,
        "cancelling stale 200-photo batch should cancel queued/in-flight jobs"
    );

    let active_event = ctrl
        .wait_for_decode_job(active_tab_job, Duration::from_secs(10))
        .expect("Immediate active-tab proxy job should finish");
    assert!(
        matches!(active_event.status, DecodeJobStatus::Completed(_)),
        "active-tab job should complete cleanly despite batch cancellation"
    );

    assert!(ctrl.wait_for_decode_idle(Duration::from_secs(15)));

    let phase2_events = ctrl.drain_decode_events();
    assert_eq!(
        phase2_events.len(),
        201,
        "every submitted job (200 batch + 1 active tab) must emit exactly one terminal event"
    );

    let cancelled_count = phase2_events
        .iter()
        .filter(|e| matches!(e.status, DecodeJobStatus::Cancelled))
        .count();
    let failed_count = phase2_events
        .iter()
        .filter(|e| matches!(e.status, DecodeJobStatus::Failed(_)))
        .count();

    assert_eq!(failed_count, 0, "no job should fail during cancellation");
    assert!(
        cancelled_count >= 150,
        "expected most of the 200 cancelled batch jobs to be cancelled before decoding, got {cancelled_count}"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&src_dir);
}

#[test]
fn priority_queue_processes_immediate_and_visible_before_low_priority() {
    use photo_core::{DecodeRequest, DecodeWorker};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    // Custom gated decoder that lets us block worker thread 0 while queuing mixed priorities.
    struct GatedDecoder {
        gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        order: Mutex<Vec<String>>,
    }

    impl ImageDecoder for GatedDecoder {
        fn decode_file_cancellable(
            &self,
            path: &std::path::Path,
            _options: &DecodeOptions,
            cancel: Option<&Arc<AtomicBool>>,
        ) -> Result<DecodedImage, CoreError> {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name == "blocker.jpg" {
                if let Some(rx) = self.gate.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
            }
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                return Err(CoreError::Cancelled);
            }
            self.order.lock().unwrap().push(name);
            Ok(DecodedImage {
                width: 16,
                height: 16,
                pixel_format: PixelFormat::Rgba8,
                pixels: vec![128; 16 * 16 * 4],
                original_width: 16,
                original_height: 16,
                exif_orientation: 1,
                icc_profile: None,
                used_embedded_preview: false,
            })
        }

        fn decode_bytes_cancellable(
            &self,
            _bytes: &[u8],
            _format_hint: Option<PhotoFormat>,
            _options: &DecodeOptions,
            _cancel: Option<&Arc<AtomicBool>>,
        ) -> Result<DecodedImage, CoreError> {
            unreachable!()
        }

        fn decode_linear_raw_file(
            &self,
            _path: &std::path::Path,
        ) -> Result<photo_core::DecodedLinearImage, CoreError> {
            unreachable!()
        }

        fn decode_linear_raw_bytes(
            &self,
            _bytes: &[u8],
        ) -> Result<photo_core::DecodedLinearImage, CoreError> {
            unreachable!()
        }
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let decoder = Arc::new(GatedDecoder {
        gate: Mutex::new(Some(rx)),
        order: Mutex::new(Vec::new()),
    });
    let cache = Arc::new(ImageCache::new(None, CacheConfig::default()).unwrap());
    // Single worker thread gives deterministic dequeue ordering after the blocker releases.
    let worker = DecodeWorker::with_decoder_and_threads(cache, decoder.clone(), 1);

    // 1. Submit blocker job so the single worker thread holds inside `blocker.jpg`.
    worker.enqueue(DecodeRequest {
        photo_id: "blocker".into(),
        source_path: PathBuf::from("blocker.jpg"),
        content_hash: "h_blocker".into(),
        tier: ImageTier::Thumbnail,
        priority: DecodePriority::Immediate,
        batch_tag: None,
    });
    // Briefly wait until blocker is in-flight.
    for _ in 0..100 {
        if worker.stats().in_flight == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // 2. Enqueue Low, Prefetch, Visible, Immediate (in reverse order of priority!).
    worker.enqueue_batch(vec![
        DecodeRequest {
            photo_id: "low".into(),
            source_path: PathBuf::from("low.jpg"),
            content_hash: "h_low".into(),
            tier: ImageTier::Thumbnail,
            priority: DecodePriority::Low,
            batch_tag: None,
        },
        DecodeRequest {
            photo_id: "prefetch".into(),
            source_path: PathBuf::from("prefetch.jpg"),
            content_hash: "h_prefetch".into(),
            tier: ImageTier::Thumbnail,
            priority: DecodePriority::Prefetch,
            batch_tag: None,
        },
        DecodeRequest {
            photo_id: "visible".into(),
            source_path: PathBuf::from("visible.jpg"),
            content_hash: "h_visible".into(),
            tier: ImageTier::Thumbnail,
            priority: DecodePriority::Visible,
            batch_tag: None,
        },
        DecodeRequest {
            photo_id: "immediate".into(),
            source_path: PathBuf::from("immediate.jpg"),
            content_hash: "h_immediate".into(),
            tier: ImageTier::Proxy,
            priority: DecodePriority::Immediate,
            batch_tag: None,
        },
    ]);

    // 3. Release gate and wait for completion.
    tx.send(()).unwrap();
    assert!(worker.wait_for_idle(Duration::from_secs(5)));

    let order = decoder.order.lock().unwrap().clone();
    assert_eq!(
        order,
        vec![
            "blocker.jpg",
            "immediate.jpg",
            "visible.jpg",
            "prefetch.jpg",
            "low.jpg"
        ]
    );
}
