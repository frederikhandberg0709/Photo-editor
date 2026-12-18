//! Minimal EXIF (APP1 `Exif\0\0`) writer for exported JPEGs.
//!
//! Rather than copying the camera's EXIF block verbatim (which may carry a stale thumbnail,
//! maker notes with absolute offsets, GPS coordinates, and an orientation tag that no longer
//! matches the already-rotated pixels), `photo-core` writes a fresh, deterministic EXIF block:
//!
//! - **IFD0:** `Make`, `Model`, `Orientation = 1` (pixels are pre-rotated), `Software`,
//!   `DateTime` (copied from the source when present), `ExifIFDPointer`.
//! - **Exif IFD:** `ExposureTime`, `FNumber`, `ISO`, `ExifVersion 0232`, `DateTimeOriginal`,
//!   `DateTimeDigitized`, `OffsetTimeOriginal`, `FocalLength`, `PixelXDimension`,
//!   `PixelYDimension`, `LensMake`, `LensModel`.
//!
//! GPS, serial numbers and maker notes are intentionally not carried over (newsroom privacy).

use crate::metadata::CaptureExif;

/// APP1 identifier prefix for EXIF data.
pub const EXIF_APP1_HEADER: &[u8] = b"Exif\0\0";

const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;
const TYPE_RATIONAL: u16 = 5;
const TYPE_UNDEFINED: u16 = 7;

struct Entry {
    tag: u16,
    field_type: u16,
    count: u32,
    /// Big-endian value bytes.
    data: Vec<u8>,
}

impl Entry {
    fn ascii(tag: u16, s: &str) -> Option<Self> {
        let s = s.trim_end_matches('\0').trim();
        if s.is_empty() {
            return None;
        }
        let mut data = s.as_bytes().to_vec();
        data.push(0);
        Some(Self {
            tag,
            field_type: TYPE_ASCII,
            count: data.len() as u32,
            data,
        })
    }

    fn short(tag: u16, v: u16) -> Self {
        Self {
            tag,
            field_type: TYPE_SHORT,
            count: 1,
            data: v.to_be_bytes().to_vec(),
        }
    }

    fn long(tag: u16, v: u32) -> Self {
        Self {
            tag,
            field_type: TYPE_LONG,
            count: 1,
            data: v.to_be_bytes().to_vec(),
        }
    }

    fn rational(tag: u16, (num, den): (u32, u32)) -> Self {
        let mut data = num.to_be_bytes().to_vec();
        data.extend_from_slice(&den.to_be_bytes());
        Self {
            tag,
            field_type: TYPE_RATIONAL,
            count: 1,
            data,
        }
    }

    fn undefined(tag: u16, bytes: &[u8]) -> Self {
        Self {
            tag,
            field_type: TYPE_UNDEFINED,
            count: bytes.len() as u32,
            data: bytes.to_vec(),
        }
    }
}

/// Byte size of a serialized IFD (entries + external value area), independent of offsets.
fn ifd_size(entries: &[Entry]) -> usize {
    let external: usize = entries
        .iter()
        .filter(|e| e.data.len() > 4)
        .map(|e| e.data.len() + (e.data.len() % 2))
        .sum();
    2 + entries.len() * 12 + 4 + external
}

/// Serializes an IFD placed at `ifd_offset` (relative to the TIFF header).
fn write_ifd(out: &mut Vec<u8>, entries: &mut [Entry], ifd_offset: usize) {
    entries.sort_by_key(|e| e.tag);
    let mut value_offset = ifd_offset + 2 + entries.len() * 12 + 4;
    let mut external = Vec::new();
    out.extend_from_slice(&(entries.len() as u16).to_be_bytes());
    for e in entries.iter() {
        out.extend_from_slice(&e.tag.to_be_bytes());
        out.extend_from_slice(&e.field_type.to_be_bytes());
        out.extend_from_slice(&e.count.to_be_bytes());
        if e.data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..e.data.len()].copy_from_slice(&e.data);
            out.extend_from_slice(&inline);
        } else {
            out.extend_from_slice(&(value_offset as u32).to_be_bytes());
            external.extend_from_slice(&e.data);
            value_offset += e.data.len();
            if e.data.len() % 2 == 1 {
                external.push(0);
                value_offset += 1;
            }
        }
    }
    // No next IFD (no thumbnail IFD1).
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&external);
}

/// Builds a complete EXIF APP1 payload (`Exif\0\0` + big-endian TIFF) for an exported JPEG of
/// `width` x `height` pixels with pre-rotated pixels (`Orientation = 1`).
pub fn build_exif_app1_payload(
    capture: &CaptureExif,
    width: u32,
    height: u32,
    software: &str,
) -> Vec<u8> {
    let mut ifd0: Vec<Entry> = Vec::new();
    let mut exif: Vec<Entry> = Vec::new();

    if let Some(e) = capture
        .make
        .as_deref()
        .and_then(|v| Entry::ascii(0x010F, v))
    {
        ifd0.push(e);
    }
    if let Some(e) = capture
        .model
        .as_deref()
        .and_then(|v| Entry::ascii(0x0110, v))
    {
        ifd0.push(e);
    }
    ifd0.push(Entry::short(0x0112, 1));
    if let Some(e) = Entry::ascii(0x0131, software) {
        ifd0.push(e);
    }
    if let Some(e) = capture
        .date_time
        .as_deref()
        .and_then(|v| Entry::ascii(0x0132, v))
    {
        ifd0.push(e);
    }

    if let Some(v) = capture.exposure_time {
        exif.push(Entry::rational(0x829A, v));
    }
    if let Some(v) = capture.f_number {
        exif.push(Entry::rational(0x829D, v));
    }
    if let Some(iso) = capture.iso {
        exif.push(Entry::short(0x8827, iso.min(u16::MAX as u32) as u16));
    }
    exif.push(Entry::undefined(0x9000, b"0232"));
    for (tag, value) in [
        (0x9003, &capture.date_time_original),
        (0x9004, &capture.date_time_digitized),
        (0x9011, &capture.offset_time_original),
    ] {
        if let Some(e) = value.as_deref().and_then(|v| Entry::ascii(tag, v)) {
            exif.push(e);
        }
    }
    if let Some(v) = capture.focal_length {
        exif.push(Entry::rational(0x920A, v));
    }
    exif.push(Entry::long(0xA002, width));
    exif.push(Entry::long(0xA003, height));
    if let Some(e) = capture
        .lens_make
        .as_deref()
        .and_then(|v| Entry::ascii(0xA433, v))
    {
        exif.push(e);
    }
    if let Some(e) = capture
        .lens_model
        .as_deref()
        .and_then(|v| Entry::ascii(0xA434, v))
    {
        exif.push(e);
    }

    // ExifIFDPointer (value patched in once IFD0's size is known; LONG is always inline).
    ifd0.push(Entry::long(0x8769, 0));
    let ifd0_offset = 8usize;
    let exif_offset = ifd0_offset + ifd_size(&ifd0);
    if let Some(ptr) = ifd0.iter_mut().find(|e| e.tag == 0x8769) {
        ptr.data = (exif_offset as u32).to_be_bytes().to_vec();
    }

    let mut out = Vec::with_capacity(EXIF_APP1_HEADER.len() + 8 + exif_offset + ifd_size(&exif));
    out.extend_from_slice(EXIF_APP1_HEADER);
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"MM");
    tiff.extend_from_slice(&42u16.to_be_bytes());
    tiff.extend_from_slice(&(ifd0_offset as u32).to_be_bytes());
    write_ifd(&mut tiff, &mut ifd0, ifd0_offset);
    debug_assert_eq!(tiff.len(), exif_offset);
    write_ifd(&mut tiff, &mut exif, exif_offset);
    out.extend_from_slice(&tiff);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::read_capture_exif_from_bytes;
    use crate::model::PhotoFormat;

    #[test]
    fn exif_block_round_trips_through_core_parser() {
        let capture = CaptureExif {
            make: Some("Canon".into()),
            model: Some("Canon EOS R5".into()),
            lens_make: Some("Canon".into()),
            lens_model: Some("RF24-70mm F2.8 L IS USM".into()),
            date_time: Some("2026:12:18 10:00:00".into()),
            date_time_original: Some("2026:12:18 09:30:15".into()),
            date_time_digitized: Some("2026:12:18 09:30:15".into()),
            offset_time_original: Some("+01:00".into()),
            exposure_time: Some((1, 500)),
            f_number: Some((28, 10)),
            iso: Some(800),
            focal_length: Some((50, 1)),
        };
        let payload = build_exif_app1_payload(&capture, 2048, 1365, "photo-core test");
        // Wrap in a minimal JPEG so the shared header parser reads it.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&payload);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        assert_eq!(read_capture_exif_from_bytes(&jpeg), capture);
        assert_eq!(
            crate::metadata::read_exif_orientation_from_bytes(&jpeg, PhotoFormat::Jpeg),
            1
        );
    }
}
