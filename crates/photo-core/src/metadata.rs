use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::CoreError;
use crate::model::PhotoFormat;

/// Metadata extracted from a source photo without modifying the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedPhoto {
    pub format: PhotoFormat,
    pub file_size_bytes: u64,
    pub content_hash: String,
    pub width: u32,
    pub height: u32,
    pub exif_orientation: u8,
    pub captured_unix_secs: Option<i64>,
}

/// Camera capture EXIF carried from a source photo into exported JPEGs.
///
/// Rationals are stored as `(numerator, denominator)` exactly as recorded by the camera.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CaptureExif {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens_make: Option<String>,
    pub lens_model: Option<String>,
    /// EXIF `DateTime` (`YYYY:MM:DD HH:MM:SS`).
    pub date_time: Option<String>,
    /// EXIF `DateTimeOriginal` (`YYYY:MM:DD HH:MM:SS`).
    pub date_time_original: Option<String>,
    /// EXIF `DateTimeDigitized` (`YYYY:MM:DD HH:MM:SS`).
    pub date_time_digitized: Option<String>,
    /// EXIF `OffsetTimeOriginal` (e.g. `+02:00`).
    pub offset_time_original: Option<String>,
    pub exposure_time: Option<(u32, u32)>,
    pub f_number: Option<(u32, u32)>,
    pub iso: Option<u32>,
    pub focal_length: Option<(u32, u32)>,
}

impl CaptureExif {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Default)]
struct ParsedHeader {
    width: u32,
    height: u32,
    exif_width: u32,
    exif_height: u32,
    orientation: u8,
    date_time_original: Option<String>,
    date_time_digitized: Option<String>,
    date_time: Option<String>,
    offset_time_original: Option<String>,
    make: Option<String>,
    model: Option<String>,
    lens_make: Option<String>,
    lens_model: Option<String>,
    exposure_time: Option<(u32, u32)>,
    f_number: Option<(u32, u32)>,
    iso: Option<u32>,
    focal_length: Option<(u32, u32)>,
}

impl ParsedHeader {
    fn capture_exif(&self) -> CaptureExif {
        CaptureExif {
            make: self.make.clone(),
            model: self.model.clone(),
            lens_make: self.lens_make.clone(),
            lens_model: self.lens_model.clone(),
            date_time: self.date_time.clone(),
            date_time_original: self.date_time_original.clone(),
            date_time_digitized: self.date_time_digitized.clone(),
            offset_time_original: self.offset_time_original.clone(),
            exposure_time: self.exposure_time,
            f_number: self.f_number,
            iso: self.iso,
            focal_length: self.focal_length,
        }
    }

    /// Fills any unset field from `other` (first value wins).
    fn merge_missing(&mut self, other: ParsedHeader) {
        if self.orientation == 0 && other.orientation != 0 {
            self.orientation = other.orientation;
        }
        if self.exif_width == 0 {
            self.exif_width = other.exif_width;
        }
        if self.exif_height == 0 {
            self.exif_height = other.exif_height;
        }
        macro_rules! fill {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = other.$f; } )* };
        }
        fill!(
            date_time_original,
            date_time_digitized,
            date_time,
            offset_time_original,
            make,
            model,
            lens_make,
            lens_model,
            exposure_time,
            f_number,
            iso,
            focal_length
        );
    }
}

/// Reads camera capture EXIF (make/model/lens/dates/exposure) from an in-memory JPEG or
/// TIFF-based RAW buffer. Missing or malformed EXIF yields an empty [`CaptureExif`].
pub fn read_capture_exif_from_bytes(bytes: &[u8]) -> CaptureExif {
    let format = if bytes.starts_with(&[0xFF, 0xD8]) {
        PhotoFormat::Jpeg
    } else {
        PhotoFormat::Raw
    };
    let mut cursor = Cursor::new(bytes);
    parse_image_header(&mut cursor, bytes.len() as u64, format)
        .map(|h| h.capture_exif())
        .unwrap_or_default()
}

/// Reads camera capture EXIF from a source photo file strictly read-only.
pub fn read_capture_exif_from_file(path: &Path) -> Result<CaptureExif, CoreError> {
    if !path.is_file() {
        return Err(CoreError::MissingSourceFile {
            path: path.display().to_string(),
        });
    }
    let format = classify_photo_format(path).unwrap_or(PhotoFormat::Raw);
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(64 * 1024, &mut file);
    Ok(parse_image_header(&mut reader, len, format)
        .map(|h| h.capture_exif())
        .unwrap_or_default())
}

/// Classifies a path's photo format from its file extension (case-insensitive).
pub fn classify_photo_format(path: &Path) -> Option<PhotoFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => Some(PhotoFormat::Jpeg),
        "dng" | "cr2" | "cr3" | "nef" | "nrw" | "arw" | "srf" | "sr2" | "raf" | "orf" | "rw2"
        | "pef" | "srw" | "3fr" | "iiq" | "rwl" | "raw" => Some(PhotoFormat::Raw),
        _ => None,
    }
}

/// Extracts EXIF orientation (`1..=8`, defaulting to `1`) from an in-memory JPEG or RAW buffer.
pub fn read_exif_orientation_from_bytes(bytes: &[u8], format: PhotoFormat) -> u8 {
    let mut cursor = Cursor::new(bytes);
    let parsed = parse_image_header(&mut cursor, bytes.len() as u64, format).unwrap_or_default();
    match parsed.orientation {
        1..=8 => parsed.orientation,
        _ => 1,
    }
}

/// Extracts an embedded ICC color profile from JPEG APP2 (`ICC_PROFILE\0`) segments or TIFF tag
/// `0x8773` (InterColorProfile). Returns `None` if no valid ICC profile is present.
pub fn extract_icc_profile_from_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return extract_jpeg_icc_profile(bytes);
    }
    if bytes.len() >= 8 && is_tiff_header(&bytes[..4]) {
        return extract_tiff_icc_profile(bytes);
    }
    None
}

fn extract_jpeg_icc_profile(bytes: &[u8]) -> Option<Vec<u8>> {
    const ICC_SIG: &[u8; 12] = b"ICC_PROFILE\0";
    let mut pos = 2usize;
    let mut total_chunks: Option<u8> = None;
    let mut chunks: Vec<(u8, &[u8])> = Vec::new();
    let mut segments_seen = 0u32;

    while pos + 2 <= bytes.len() && segments_seen < 1024 {
        segments_seen += 1;
        if bytes[pos] != 0xFF {
            break;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;

        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        pos += 2;
        if seg_len < 2 {
            break;
        }
        let payload_len = seg_len - 2;
        if pos + payload_len > bytes.len() {
            break;
        }
        let payload = &bytes[pos..pos + payload_len];
        pos += payload_len;

        if marker == 0xE2 && payload.len() > 14 && &payload[..12] == ICC_SIG {
            let seq_no = payload[12];
            let count = payload[13];
            if seq_no >= 1 && count >= 1 && seq_no <= count {
                if total_chunks.is_none() {
                    total_chunks = Some(count);
                }
                if total_chunks == Some(count) {
                    chunks.push((seq_no, &payload[14..]));
                }
            }
        }
    }

    let expected = total_chunks? as usize;
    if chunks.is_empty() {
        return None;
    }

    // Deduplicate and order 1..=expected.
    let mut ordered: Vec<Option<&[u8]>> = vec![None; expected];
    for (seq_no, slice) in chunks {
        let idx = (seq_no - 1) as usize;
        if idx < expected && ordered[idx].is_none() {
            ordered[idx] = Some(slice);
        }
    }

    if ordered.iter().any(Option::is_none) {
        return None;
    }

    let total_len: usize = ordered.iter().flatten().map(|s| s.len()).sum();
    if total_len == 0 {
        return None;
    }
    let mut icc = Vec::with_capacity(total_len);
    for part in ordered.into_iter().flatten() {
        icc.extend_from_slice(part);
    }
    Some(icc)
}

fn extract_tiff_icc_profile(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 8 {
        return None;
    }
    let endian = match (bytes[0], bytes[1]) {
        (b'I', b'I') => Endian::Little,
        (b'M', b'M') => Endian::Big,
        _ => return None,
    };
    let ifd0_offset = endian.u32([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let mut visited = Vec::with_capacity(16);
    find_tiff_icc_in_ifd(bytes, endian, ifd0_offset, 0, &mut visited)
}

fn find_tiff_icc_in_ifd(
    bytes: &[u8],
    endian: Endian,
    ifd_offset: usize,
    depth: u8,
    visited: &mut Vec<usize>,
) -> Option<Vec<u8>> {
    if depth > 4 || ifd_offset == 0 || ifd_offset + 2 > bytes.len() || visited.contains(&ifd_offset)
    {
        return None;
    }
    visited.push(ifd_offset);

    let count = endian.u16([bytes[ifd_offset], bytes[ifd_offset + 1]]).min(256) as usize;
    let entries_start = ifd_offset + 2;
    let entries_end = entries_start.checked_add(count * 12)?;
    if entries_end > bytes.len() {
        return None;
    }

    let mut sub_ifds = Vec::new();
    for chunk in bytes[entries_start..entries_end].chunks_exact(12) {
        let tag = endian.u16([chunk[0], chunk[1]]);
        let field_type = endian.u16([chunk[2], chunk[3]]);
        let val_count = endian.u32([chunk[4], chunk[5], chunk[6], chunk[7]]) as usize;
        let value_bytes = [chunk[8], chunk[9], chunk[10], chunk[11]];

        // Tag 0x8773 = InterColorProfile (UNDEFINED/BYTE)
        if tag == 0x8773 && matches!(field_type, 1 | 7) && val_count > 0 && val_count <= 32 * 1024 * 1024
        {
            if val_count <= 4 {
                return Some(value_bytes[..val_count].to_vec());
            }
            let offset = endian.u32(value_bytes) as usize;
            if let Some(end) = offset.checked_add(val_count) {
                if end <= bytes.len() {
                    return Some(bytes[offset..end].to_vec());
                }
            }
        } else if tag == 0x014A && matches!(field_type, 4 | 13) && val_count > 0 {
            if val_count == 1 {
                sub_ifds.push(endian.u32(value_bytes) as usize);
            } else {
                let list_off = endian.u32(value_bytes) as usize;
                let capped = val_count.min(16);
                if let Some(end) = list_off.checked_add(capped * 4) {
                    if end <= bytes.len() {
                        for item in bytes[list_off..end].chunks_exact(4) {
                            sub_ifds.push(endian.u32([item[0], item[1], item[2], item[3]]) as usize);
                        }
                    }
                }
            }
        }
    }

    for sub in sub_ifds {
        if let Some(icc) = find_tiff_icc_in_ifd(bytes, endian, sub, depth + 1, visited) {
            return Some(icc);
        }
    }

    if entries_end + 4 <= bytes.len() {
        let next_ifd = endian.u32([
            bytes[entries_end],
            bytes[entries_end + 1],
            bytes[entries_end + 2],
            bytes[entries_end + 3],
        ]) as usize;
        if next_ifd > 0 {
            return find_tiff_icc_in_ifd(bytes, endian, next_ifd, depth + 1, visited);
        }
    }

    None
}

/// Scans a RAW container (TIFF/DNG/CR2/NEF/ARW/ORF/RW2/RAF) for embedded JPEG preview streams
/// and returns all valid JPEG slices (starting with `FF D8`) along with their byte ranges.
pub fn find_embedded_jpegs_in_raw(bytes: &[u8]) -> Vec<&[u8]> {
    let mut results: Vec<&[u8]> = Vec::new();

    // Fujifilm RAF embedded JPEG pointer at offset 84 (big-endian offset + length).
    if bytes.len() >= 92 && &bytes[..16] == b"FUJIFILMCCD-RAW " {
        let offset = u32::from_be_bytes([bytes[84], bytes[85], bytes[86], bytes[87]]) as usize;
        let len = u32::from_be_bytes([bytes[88], bytes[89], bytes[90], bytes[91]]) as usize;
        if let Some(end) = offset.checked_add(len) {
            if end <= bytes.len() && len >= 4 && bytes[offset] == 0xFF && bytes[offset + 1] == 0xD8
            {
                results.push(&bytes[offset..end]);
            }
        }
        return results;
    }

    // TIFF-based RAW containers (DNG, CR2, NEF, ARW, ORF, RW2, PEF, SRW).
    if bytes.len() >= 8 && is_tiff_header(&bytes[..4]) {
        let endian = match (bytes[0], bytes[1]) {
            (b'I', b'I') => Endian::Little,
            (b'M', b'M') => Endian::Big,
            _ => return results,
        };
        let ifd0_offset = endian.u32([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let mut visited = Vec::with_capacity(16);
        collect_tiff_embedded_jpegs(bytes, endian, ifd0_offset, 0, &mut visited, &mut results);
    }

    results
}

fn collect_tiff_embedded_jpegs<'a>(
    bytes: &'a [u8],
    endian: Endian,
    ifd_offset: usize,
    depth: u8,
    visited: &mut Vec<usize>,
    out: &mut Vec<&'a [u8]>,
) {
    if depth > 4 || ifd_offset == 0 || ifd_offset + 2 > bytes.len() || visited.contains(&ifd_offset)
    {
        return;
    }
    visited.push(ifd_offset);

    let count = endian.u16([bytes[ifd_offset], bytes[ifd_offset + 1]]).min(256) as usize;
    let entries_start = ifd_offset + 2;
    let Some(entries_end) = entries_start.checked_add(count * 12) else {
        return;
    };
    if entries_end > bytes.len() {
        return;
    }

    let mut jpeg_offset: Option<usize> = None;
    let mut jpeg_len: Option<usize> = None;
    let mut strip_offset: Option<usize> = None;
    let mut strip_len: Option<usize> = None;
    let mut compression: Option<u32> = None;
    let mut sub_ifds: Vec<usize> = Vec::new();

    for chunk in bytes[entries_start..entries_end].chunks_exact(12) {
        let tag = endian.u16([chunk[0], chunk[1]]);
        let field_type = endian.u16([chunk[2], chunk[3]]);
        let val_count = endian.u32([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let value_bytes = [chunk[8], chunk[9], chunk[10], chunk[11]];

        match tag {
            // Compression
            0x0103 => {
                compression = read_tiff_u32(endian, field_type, val_count, value_bytes);
            }
            // StripOffsets (single-strip JPEG)
            0x0111 if val_count == 1 => {
                strip_offset =
                    read_tiff_u32(endian, field_type, val_count, value_bytes).map(|v| v as usize);
            }
            // StripByteCounts (single-strip JPEG)
            0x0117 if val_count == 1 => {
                strip_len =
                    read_tiff_u32(endian, field_type, val_count, value_bytes).map(|v| v as usize);
            }
            // JPEGInterchangeFormat
            0x0201 => {
                jpeg_offset =
                    read_tiff_u32(endian, field_type, val_count, value_bytes).map(|v| v as usize);
            }
            // JPEGInterchangeFormatLength
            0x0202 => {
                jpeg_len =
                    read_tiff_u32(endian, field_type, val_count, value_bytes).map(|v| v as usize);
            }
            // SubIFDs
            0x014A if matches!(field_type, 4 | 13) && val_count > 0 => {
                if val_count == 1 {
                    sub_ifds.push(endian.u32(value_bytes) as usize);
                } else {
                    let list_off = endian.u32(value_bytes) as usize;
                    let capped = val_count.min(16) as usize;
                    if let Some(end) = list_off.checked_add(capped * 4) {
                        if end <= bytes.len() {
                            for item in bytes[list_off..end].chunks_exact(4) {
                                sub_ifds
                                    .push(endian.u32([item[0], item[1], item[2], item[3]]) as usize);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if let (Some(off), Some(len)) = (jpeg_offset, jpeg_len) {
        if let Some(end) = off.checked_add(len) {
            if end <= bytes.len() && len >= 4 && bytes[off] == 0xFF && bytes[off + 1] == 0xD8 {
                out.push(&bytes[off..end]);
            }
        }
    }

    if matches!(compression, Some(6 | 7)) {
        if let (Some(off), Some(len)) = (strip_offset, strip_len) {
            if let Some(end) = off.checked_add(len) {
                if end <= bytes.len() && len >= 4 && bytes[off] == 0xFF && bytes[off + 1] == 0xD8 {
                    out.push(&bytes[off..end]);
                }
            }
        }
    }

    for sub in sub_ifds {
        collect_tiff_embedded_jpegs(bytes, endian, sub, depth + 1, visited, out);
    }

    if entries_end + 4 <= bytes.len() {
        let next_ifd = endian.u32([
            bytes[entries_end],
            bytes[entries_end + 1],
            bytes[entries_end + 2],
            bytes[entries_end + 3],
        ]) as usize;
        if next_ifd > 0 {
            collect_tiff_embedded_jpegs(bytes, endian, next_ifd, depth + 1, visited, out);
        }
    }
}

/// Inspects a source photo file strictly read-only, extracting format, size, SHA-256 hash,
/// oriented EXIF/header dimensions, orientation, and capture timestamp.
pub fn inspect_photo_file(path: &Path) -> Result<Option<InspectedPhoto>, CoreError> {
    let Some(format) = classify_photo_format(path) else {
        return Ok(None);
    };

    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(CoreError::InvalidArgument(format!(
            "path is not a regular file: {}",
            path.display()
        )));
    }

    let file_size_bytes = meta.len();
    let fallback_mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);

    let mut file = File::open(path)?;
    let content_hash = hash_stream_sha256(&mut file)?;

    // Seek back to start for header/EXIF inspection. Any parse failure degrades gracefully
    // to unknown dimensions while preserving hash, size, and format.
    let parsed = if file.seek(SeekFrom::Start(0)).is_ok() {
        parse_image_header(&mut file, file_size_bytes, format).unwrap_or_default()
    } else {
        ParsedHeader::default()
    };

    let raw_width = if parsed.width > 0 {
        parsed.width
    } else {
        parsed.exif_width
    };
    let raw_height = if parsed.height > 0 {
        parsed.height
    } else {
        parsed.exif_height
    };

    let orientation = match parsed.orientation {
        1..=8 => parsed.orientation,
        _ => 1,
    };

    // EXIF orientations 5..=8 include a 90/270-degree rotation, swapping width and height.
    let (width, height) = if matches!(orientation, 5..=8) {
        (raw_height, raw_width)
    } else {
        (raw_width, raw_height)
    };

    let exif_timestamp = parsed
        .date_time_original
        .as_deref()
        .or(parsed.date_time_digitized.as_deref())
        .or(parsed.date_time.as_deref())
        .and_then(|dt| parse_exif_datetime(dt, parsed.offset_time_original.as_deref()));

    Ok(Some(InspectedPhoto {
        format,
        file_size_bytes,
        content_hash,
        width,
        height,
        exif_orientation: orientation,
        captured_unix_secs: exif_timestamp.or(fallback_mtime),
    }))
}

fn hash_stream_sha256(file: &mut File) -> Result<String, CoreError> {
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

fn parse_image_header<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
    format: PhotoFormat,
) -> Option<ParsedHeader> {
    if file_len < 4 {
        return None;
    }

    let mut magic = [0u8; 16];
    let magic_len = file_len.min(16) as usize;
    reader.read_exact(&mut magic[..magic_len]).ok()?;
    reader.seek(SeekFrom::Start(0)).ok()?;

    // JPEG magic: FF D8
    if magic_len >= 2 && magic[0] == 0xFF && magic[1] == 0xD8 {
        return parse_jpeg_header(reader, 0, file_len);
    }

    // Standard TIFF / DNG / CR2 / NEF / ARW / PEF / SRW / ORF / RW2 magic
    if magic_len >= 4 && is_tiff_header(&magic[..4]) {
        return parse_tiff_container(reader, 0, file_len);
    }

    // Fujifilm RAF magic: "FUJIFILMCCD-RAW "
    if format == PhotoFormat::Raw && magic_len >= 16 && &magic[..16] == b"FUJIFILMCCD-RAW " {
        return parse_raf_header(reader, file_len);
    }

    None
}

fn is_tiff_header(magic: &[u8]) -> bool {
    if magic.len() < 4 {
        return false;
    }
    // Little-endian TIFF (42), Olympus ORF (0x4F52), Panasonic RW2 (0x0055)
    let le = magic[0] == b'I'
        && magic[1] == b'I'
        && (matches!((magic[2], magic[3]), (42, 0) | (0x52, 0x4F) | (0x55, 0x00)));
    // Big-endian TIFF (42)
    let be = magic[0] == b'M' && magic[1] == b'M' && magic[2] == 0 && magic[3] == 42;
    le || be
}

fn parse_raf_header<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<ParsedHeader> {
    if file_len < 92 {
        return None;
    }
    reader.seek(SeekFrom::Start(84)).ok()?;
    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf).ok()?;
    let jpeg_offset = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64;
    let jpeg_len = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as u64;
    if jpeg_len < 4 || jpeg_offset.checked_add(jpeg_len)? > file_len {
        return None;
    }
    reader.seek(SeekFrom::Start(jpeg_offset)).ok()?;
    parse_jpeg_header(reader, jpeg_offset, jpeg_len)
}

fn parse_jpeg_header<R: Read + Seek>(
    reader: &mut R,
    base_offset: u64,
    region_len: u64,
) -> Option<ParsedHeader> {
    let end_offset = base_offset.checked_add(region_len)?;
    reader.seek(SeekFrom::Start(base_offset)).ok()?;

    let mut soi = [0u8; 2];
    reader.read_exact(&mut soi).ok()?;
    if soi != [0xFF, 0xD8] {
        return None;
    }

    let mut out = ParsedHeader::default();
    let mut parsed_exif = false;
    let mut parsed_sof = false;
    let mut segments_seen = 0u32;

    while segments_seen < 512 {
        segments_seen += 1;
        let pos = reader.stream_position().ok()?;
        if pos >= end_offset {
            break;
        }

        // Find next 0xFF marker prefix.
        let mut byte = [0u8; 1];
        if reader.read_exact(&mut byte).is_err() {
            break;
        }
        if byte[0] != 0xFF {
            break;
        }

        // Skip fill 0xFF bytes.
        let marker = loop {
            if reader.read_exact(&mut byte).is_err() {
                return Some(out);
            }
            if byte[0] != 0xFF {
                break byte[0];
            }
        };

        // Standalone markers with no length field.
        if marker == 0xD9 || marker == 0xDA {
            // EOI or SOS (start of entropy-coded scan): stop header walk.
            break;
        }
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }

        let mut len_bytes = [0u8; 2];
        if reader.read_exact(&mut len_bytes).is_err() {
            break;
        }
        let seg_len = u16::from_be_bytes(len_bytes) as u64;
        if seg_len < 2 {
            break;
        }
        let payload_len = seg_len - 2;
        let payload_start = reader.stream_position().ok()?;
        let next_segment = payload_start.checked_add(payload_len)?;
        if next_segment > end_offset {
            break;
        }

        // Start Of Frame markers (baseline, extended, progressive, lossless)
        let is_sof = matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        );

        if is_sof && !parsed_sof && payload_len >= 5 {
            let mut sof = [0u8; 5];
            if reader.read_exact(&mut sof).is_ok() {
                out.height = u16::from_be_bytes([sof[1], sof[2]]) as u32;
                out.width = u16::from_be_bytes([sof[3], sof[4]]) as u32;
                parsed_sof = true;
            }
        } else if marker == 0xE1 && !parsed_exif && payload_len >= 14 {
            let mut exif_prefix = [0u8; 6];
            if reader.read_exact(&mut exif_prefix).is_ok() && &exif_prefix == b"Exif\0\0" {
                let tiff_base = payload_start + 6;
                let tiff_len = payload_len - 6;
                if let Some(exif_data) = parse_tiff_container(reader, tiff_base, tiff_len) {
                    out.merge_missing(exif_data);
                    parsed_exif = true;
                }
            }
        }

        if parsed_sof && parsed_exif {
            break;
        }
        reader.seek(SeekFrom::Start(next_segment)).ok()?;
    }

    Some(out)
}

#[derive(Debug, Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: [u8; 2]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes(b),
            Self::Big => u16::from_be_bytes(b),
        }
    }

    fn u32(self, b: [u8; 4]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes(b),
            Self::Big => u32::from_be_bytes(b),
        }
    }
}

fn parse_tiff_container<R: Read + Seek>(
    reader: &mut R,
    base: u64,
    len: u64,
) -> Option<ParsedHeader> {
    if len < 8 {
        return None;
    }
    reader.seek(SeekFrom::Start(base)).ok()?;
    let mut hdr = [0u8; 8];
    reader.read_exact(&mut hdr).ok()?;

    let endian = match (hdr[0], hdr[1]) {
        (b'I', b'I') => Endian::Little,
        (b'M', b'M') => Endian::Big,
        _ => return None,
    };

    let version = endian.u16([hdr[2], hdr[3]]);
    if !matches!(version, 42 | 0x4F52 | 0x0055) {
        return None;
    }

    let ifd0_offset = endian.u32([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
    let mut out = ParsedHeader::default();
    let mut visited = Vec::with_capacity(16);

    parse_ifd(reader, base, len, endian, ifd0_offset, 0, &mut visited, &mut out);

    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn parse_ifd<R: Read + Seek>(
    reader: &mut R,
    base: u64,
    len: u64,
    endian: Endian,
    ifd_offset: u64,
    depth: u8,
    visited: &mut Vec<u64>,
    out: &mut ParsedHeader,
) {
    if depth > 4 || ifd_offset == 0 || visited.contains(&ifd_offset) {
        return;
    }
    let Some(entries_start_rel) = ifd_offset.checked_add(2) else {
        return;
    };
    if entries_start_rel > len {
        return;
    }
    visited.push(ifd_offset);

    let Some(seek_pos) = base.checked_add(ifd_offset) else {
        return;
    };
    if reader.seek(SeekFrom::Start(seek_pos)).is_err() {
        return;
    }
    let mut count_bytes = [0u8; 2];
    if reader.read_exact(&mut count_bytes).is_err() {
        return;
    }
    let entry_count = endian.u16(count_bytes).min(256) as usize;
    let entries_byte_len = (entry_count as u64) * 12;
    let Some(entries_end_rel) = entries_start_rel.checked_add(entries_byte_len) else {
        return;
    };
    if entries_end_rel > len {
        return;
    }

    let mut raw_entries = vec![0u8; entries_byte_len as usize];
    if reader.read_exact(&mut raw_entries).is_err() {
        return;
    }

    let mut ifd_width = 0u32;
    let mut ifd_height = 0u32;
    let mut new_subfile_type: Option<u32> = None;
    let mut exif_ifd_offset: Option<u64> = None;
    let mut sub_ifd_offsets: Vec<u64> = Vec::new();

    for chunk in raw_entries.chunks_exact(12) {
        let tag = endian.u16([chunk[0], chunk[1]]);
        let field_type = endian.u16([chunk[2], chunk[3]]);
        let count = endian.u32([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let value_bytes = [chunk[8], chunk[9], chunk[10], chunk[11]];

        match tag {
            // NewSubfileType
            0x00FE => {
                new_subfile_type = read_tiff_u32(endian, field_type, count, value_bytes);
            }
            // ImageWidth
            0x0100 => {
                if let Some(w) = read_tiff_u32(endian, field_type, count, value_bytes) {
                    ifd_width = w;
                }
            }
            // ImageLength (Height)
            0x0101 => {
                if let Some(h) = read_tiff_u32(endian, field_type, count, value_bytes) {
                    ifd_height = h;
                }
            }
            // Orientation
            0x0112 => {
                if out.orientation == 0 {
                    if let Some(o) = read_tiff_u32(endian, field_type, count, value_bytes) {
                        if (1..=8).contains(&o) {
                            out.orientation = o as u8;
                        }
                    }
                }
            }
            // Make
            0x010F => {
                if out.make.is_none() {
                    out.make =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // Model
            0x0110 => {
                if out.model.is_none() {
                    out.model =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // ExposureTime
            0x829A => {
                if out.exposure_time.is_none() {
                    out.exposure_time =
                        read_tiff_rational(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // FNumber
            0x829D => {
                if out.f_number.is_none() {
                    out.f_number =
                        read_tiff_rational(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // ISO (PhotographicSensitivity)
            0x8827 => {
                if out.iso.is_none() {
                    out.iso = read_tiff_u32(endian, field_type, count, value_bytes);
                }
            }
            // FocalLength
            0x920A => {
                if out.focal_length.is_none() {
                    out.focal_length =
                        read_tiff_rational(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // LensMake
            0xA433 => {
                if out.lens_make.is_none() {
                    out.lens_make =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // LensModel
            0xA434 => {
                if out.lens_model.is_none() {
                    out.lens_model =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // DateTime
            0x0132 => {
                if out.date_time.is_none() {
                    out.date_time =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // SubIFDs
            0x014A => {
                read_tiff_u32_list(
                    reader,
                    base,
                    len,
                    endian,
                    field_type,
                    count,
                    value_bytes,
                    &mut sub_ifd_offsets,
                );
            }
            // ExifIFDPointer
            0x8769 => {
                if let Some(off) = read_tiff_u32(endian, field_type, count, value_bytes) {
                    exif_ifd_offset = Some(off as u64);
                }
            }
            // DateTimeOriginal
            0x9003 => {
                if out.date_time_original.is_none() {
                    out.date_time_original =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // DateTimeDigitized
            0x9004 => {
                if out.date_time_digitized.is_none() {
                    out.date_time_digitized =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // OffsetTimeOriginal
            0x9011 => {
                if out.offset_time_original.is_none() {
                    out.offset_time_original =
                        read_tiff_ascii(reader, base, len, endian, field_type, count, value_bytes);
                }
            }
            // ExifImageWidth (PixelXDimension)
            0xA002 => {
                if let Some(w) = read_tiff_u32(endian, field_type, count, value_bytes) {
                    if w > out.exif_width {
                        out.exif_width = w;
                    }
                }
            }
            // ExifImageHeight (PixelYDimension)
            0xA003 => {
                if let Some(h) = read_tiff_u32(endian, field_type, count, value_bytes) {
                    if h > out.exif_height {
                        out.exif_height = h;
                    }
                }
            }
            _ => {}
        }
    }

    // Prefer full-resolution image dimensions (NewSubfileType == 0 or largest dimensions seen).
    if ifd_width > 0 && ifd_height > 0 {
        let current_area = (out.width as u64) * (out.height as u64);
        let candidate_area = (ifd_width as u64) * (ifd_height as u64);
        let is_full_res = new_subfile_type == Some(0);
        if is_full_res || candidate_area > current_area {
            out.width = ifd_width;
            out.height = ifd_height;
        }
    }

    let next_ifd_offset = if ifd_offset + 2 + entries_byte_len + 4 <= len {
        let mut next_bytes = [0u8; 4];
        if reader
            .seek(SeekFrom::Start(base + ifd_offset + 2 + entries_byte_len))
            .is_ok()
            && reader.read_exact(&mut next_bytes).is_ok()
        {
            Some(endian.u32(next_bytes) as u64)
        } else {
            None
        }
    } else {
        None
    };

    if let Some(off) = exif_ifd_offset {
        parse_ifd(reader, base, len, endian, off, depth + 1, visited, out);
    }

    for off in sub_ifd_offsets.into_iter().take(8) {
        parse_ifd(reader, base, len, endian, off, depth + 1, visited, out);
    }

    if let Some(off) = next_ifd_offset.filter(|&o| o > 0) {
        parse_ifd(reader, base, len, endian, off, depth + 1, visited, out);
    }
}

fn read_tiff_u32(endian: Endian, field_type: u16, count: u32, value_bytes: [u8; 4]) -> Option<u32> {
    if count == 0 {
        return None;
    }
    match field_type {
        // SHORT (2 bytes)
        3 => Some(endian.u16([value_bytes[0], value_bytes[1]]) as u32),
        // LONG (4 bytes) or IFD (13)
        4 | 13 => Some(endian.u32(value_bytes)),
        // BYTE (1 byte)
        1 => Some(value_bytes[0] as u32),
        _ => None,
    }
}

/// Reads the first unsigned RATIONAL (type 5) value at the entry's offset.
fn read_tiff_rational<R: Read + Seek>(
    reader: &mut R,
    base: u64,
    len: u64,
    endian: Endian,
    field_type: u16,
    count: u32,
    value_bytes: [u8; 4],
) -> Option<(u32, u32)> {
    if field_type != 5 || count == 0 {
        return None;
    }
    let offset = endian.u32(value_bytes) as u64;
    if offset.checked_add(8)? > len {
        return None;
    }
    reader.seek(SeekFrom::Start(base + offset)).ok()?;
    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf).ok()?;
    let num = endian.u32([buf[0], buf[1], buf[2], buf[3]]);
    let den = endian.u32([buf[4], buf[5], buf[6], buf[7]]);
    (den != 0).then_some((num, den))
}

#[allow(clippy::too_many_arguments)]
fn read_tiff_u32_list<R: Read + Seek>(
    reader: &mut R,
    base: u64,
    len: u64,
    endian: Endian,
    field_type: u16,
    count: u32,
    value_bytes: [u8; 4],
    out: &mut Vec<u64>,
) {
    if !matches!(field_type, 4 | 13) || count == 0 {
        return;
    }
    if count == 1 {
        let off = endian.u32(value_bytes) as u64;
        if off > 0 && off < len {
            out.push(off);
        }
        return;
    }
    let list_offset = endian.u32(value_bytes) as u64;
    let capped = count.min(16) as usize;
    let byte_len = (capped as u64) * 4;
    if list_offset.checked_add(byte_len).is_none_or(|end| end > len) {
        return;
    }
    if reader.seek(SeekFrom::Start(base + list_offset)).is_err() {
        return;
    }
    let mut buf = vec![0u8; byte_len as usize];
    if reader.read_exact(&mut buf).is_err() {
        return;
    }
    for chunk in buf.chunks_exact(4) {
        let off = endian.u32([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64;
        if off > 0 && off < len {
            out.push(off);
        }
    }
}

fn read_tiff_ascii<R: Read + Seek>(
    reader: &mut R,
    base: u64,
    len: u64,
    endian: Endian,
    field_type: u16,
    count: u32,
    value_bytes: [u8; 4],
) -> Option<String> {
    // ASCII = 2
    if field_type != 2 || count == 0 || count > 128 {
        return None;
    }
    let raw = if count <= 4 {
        value_bytes[..count as usize].to_vec()
    } else {
        let offset = endian.u32(value_bytes) as u64;
        if offset.checked_add(count as u64)? > len {
            return None;
        }
        reader.seek(SeekFrom::Start(base + offset)).ok()?;
        let mut buf = vec![0u8; count as usize];
        reader.read_exact(&mut buf).ok()?;
        buf
    };
    let trimmed = raw
        .split(|&b| b == 0)
        .next()
        .unwrap_or(&[])
        .trim_ascii();
    std::str::from_utf8(trimmed)
        .ok()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Parses an EXIF datetime string `"YYYY:MM:DD HH:MM:SS"` (with optional timezone offset
/// like `"+02:00"`, `"-05:00"`, or `"Z"`) into Unix epoch seconds.
pub fn parse_exif_datetime(dt: &str, tz_offset: Option<&str>) -> Option<i64> {
    let dt = dt.trim();
    if dt.len() < 19 {
        return None;
    }
    let bytes = dt.as_bytes();
    if bytes[4] != b':'
        || bytes[7] != b':'
        || bytes[10] != b' '
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year: i64 = dt[0..4].parse().ok()?;
    let month: u32 = dt[5..7].parse().ok()?;
    let day: u32 = dt[8..10].parse().ok()?;
    let hour: u32 = dt[11..13].parse().ok()?;
    let minute: u32 = dt[14..16].parse().ok()?;
    let second: u32 = dt[17..19].parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let mut secs = days * 86_400 + (hour as i64) * 3_600 + (minute as i64) * 60 + (second as i64);

    if let Some(offset_str) = tz_offset.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(offset_secs) = parse_tz_offset_secs(offset_str) {
            secs -= offset_secs;
        }
    }

    Some(secs)
}

fn parse_tz_offset_secs(s: &str) -> Option<i64> {
    if s.eq_ignore_ascii_case("Z") {
        return Some(0);
    }
    let bytes = s.as_bytes();
    if bytes.len() < 6 {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1i64,
        b'-' => -1i64,
        _ => return None,
    };
    if bytes[3] != b':' {
        return None;
    }
    let hours: i64 = s[1..3].parse().ok()?;
    let mins: i64 = s[4..6].parse().ok()?;
    if hours > 23 || mins > 59 {
        return None;
    }
    Some(sign * (hours * 3_600 + mins * 60))
}

/// Howard Hinnant's civil-from-days inverse: returns days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a minimal valid JPEG containing an APP1 EXIF block and a SOF0 header.
    pub(crate) fn build_test_jpeg(
        width: u16,
        height: u16,
        orientation: u16,
        datetime_original: Option<&str>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        // SOI
        out.extend_from_slice(&[0xFF, 0xD8]);

        // Build little-endian TIFF EXIF block
        let mut tiff = Vec::new();
        // Header: II, 42, IFD0 at offset 8
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());

        let has_dt = datetime_original.is_some();
        let ifd0_entries: u16 = if has_dt { 2 } else { 1 };
        tiff.extend_from_slice(&ifd0_entries.to_le_bytes());

        // Entry 1: Orientation (0x0112), SHORT (3), count 1, value = orientation
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());

        if let Some(dt) = datetime_original {
            // ExifIFD immediately follows IFD0 + next_ifd_offset (4 bytes)
            let exif_ifd_offset = 8u32 + 2 + (ifd0_entries as u32) * 12 + 4;
            tiff.extend_from_slice(&0x8769u16.to_le_bytes());
            tiff.extend_from_slice(&4u16.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());
            tiff.extend_from_slice(&exif_ifd_offset.to_le_bytes());

            // Next IFD = 0
            tiff.extend_from_slice(&0u32.to_le_bytes());

            // ExifIFD: 1 entry (DateTimeOriginal 0x9003)
            let mut dt_bytes = dt.as_bytes().to_vec();
            dt_bytes.push(0);
            let dt_value_offset = exif_ifd_offset + 2 + 12 + 4;

            tiff.extend_from_slice(&1u16.to_le_bytes());
            tiff.extend_from_slice(&0x9003u16.to_le_bytes());
            tiff.extend_from_slice(&2u16.to_le_bytes());
            tiff.extend_from_slice(&(dt_bytes.len() as u32).to_le_bytes());
            tiff.extend_from_slice(&dt_value_offset.to_le_bytes());
            tiff.extend_from_slice(&0u32.to_le_bytes());
            tiff.extend_from_slice(&dt_bytes);
        } else {
            tiff.extend_from_slice(&0u32.to_le_bytes());
        }

        // APP1 segment
        let app1_payload_len = 6 + tiff.len();
        let app1_len = (app1_payload_len + 2) as u16;
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&app1_len.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);

        // SOF0 segment: precision(1) + height(2) + width(2) + components(1) + 3*3
        out.extend_from_slice(&[0xFF, 0xC0]);
        out.extend_from_slice(&17u16.to_be_bytes());
        out.push(8);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.push(3);
        out.extend_from_slice(&[1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);

        // EOI
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    #[test]
    fn extracts_jpeg_dimensions_orientation_and_capture_timestamp() {
        let dir = std::env::temp_dir().join(format!("photo-meta-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("DSC0001.JPG");

        // Orientation 6 (rotate 90 CW) should swap 4000x3000 -> 3000x4000
        let bytes = build_test_jpeg(4000, 3000, 6, Some("2026:07:04 14:30:00"));
        std::fs::write(&path, &bytes).unwrap();

        let info = inspect_photo_file(&path)
            .expect("inspect should succeed")
            .expect("should be recognized as JPEG");

        assert_eq!(info.format, PhotoFormat::Jpeg);
        assert_eq!(info.file_size_bytes, bytes.len() as u64);
        assert_eq!(info.content_hash.len(), 64);
        assert_eq!(info.exif_orientation, 6);
        assert_eq!(info.width, 3000);
        assert_eq!(info.height, 4000);
        assert_eq!(
            info.captured_unix_secs,
            parse_exif_datetime("2026:07:04 14:30:00", None)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_exif_datetime_accurately() {
        assert_eq!(parse_exif_datetime("1970:01:01 00:00:00", None), Some(0));
        assert_eq!(
            parse_exif_datetime("2024:02:29 12:00:00", None),
            Some(1_709_208_000)
        );
        assert_eq!(
            parse_exif_datetime("2024:02:29 14:00:00", Some("+02:00")),
            Some(1_709_208_000)
        );
        assert_eq!(parse_exif_datetime("invalid", None), None);
    }

    #[test]
    fn prefers_full_res_subifd_over_thumbnail_in_big_endian_raw() {
        let dir = std::env::temp_dir().join(format!("photo-meta-subifd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("DSC_0100.NEF");

        // Big-endian TIFF: IFD0 has 160x120 thumbnail (NewSubfileType=1) + SubIFDs -> full-res 6000x4000 (NewSubfileType=0)
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"MM");
        tiff.extend_from_slice(&42u16.to_be_bytes());
        tiff.extend_from_slice(&8u32.to_be_bytes());

        // IFD0: 4 entries
        let subifd_offset = 8u32 + 2 + 4 * 12 + 4;
        tiff.extend_from_slice(&4u16.to_be_bytes());
        // NewSubfileType = 1 (reduced-res thumbnail)
        tiff.extend_from_slice(&0x00FEu16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        // ImageWidth = 160
        tiff.extend_from_slice(&0x0100u16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&160u32.to_be_bytes());
        // ImageLength = 120
        tiff.extend_from_slice(&0x0101u16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&120u32.to_be_bytes());
        // SubIFDs = subifd_offset
        tiff.extend_from_slice(&0x014Au16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&subifd_offset.to_be_bytes());
        // Next IFD = 0
        tiff.extend_from_slice(&0u32.to_be_bytes());

        // SubIFD: 3 entries (NewSubfileType=0, Width=6000, Height=4000)
        tiff.extend_from_slice(&3u16.to_be_bytes());
        tiff.extend_from_slice(&0x00FEu16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&0u32.to_be_bytes());
        tiff.extend_from_slice(&0x0100u16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&6000u32.to_be_bytes());
        tiff.extend_from_slice(&0x0101u16.to_be_bytes());
        tiff.extend_from_slice(&4u16.to_be_bytes());
        tiff.extend_from_slice(&1u32.to_be_bytes());
        tiff.extend_from_slice(&4000u32.to_be_bytes());
        tiff.extend_from_slice(&0u32.to_be_bytes());

        std::fs::write(&path, &tiff).unwrap();
        let info = inspect_photo_file(&path).unwrap().unwrap();
        assert_eq!(info.format, PhotoFormat::Raw);
        assert_eq!(info.width, 6000);
        assert_eq!(info.height, 4000);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handles_corrupt_empty_and_cyclic_files_without_panicking() {
        let dir = std::env::temp_dir().join(format!("photo-meta-corrupt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let empty_jpg = dir.join("empty.jpg");
        std::fs::write(&empty_jpg, []).unwrap();
        let empty_info = inspect_photo_file(&empty_jpg).unwrap().unwrap();
        assert_eq!(empty_info.width, 0);
        assert_eq!(empty_info.height, 0);
        assert_eq!(empty_info.file_size_bytes, 0);

        // Cyclic TIFF where ExifIFD points back to IFD0 (offset 8)
        let cyclic_dng = dir.join("cyclic.dng");
        let mut cyclic = Vec::new();
        cyclic.extend_from_slice(b"II");
        cyclic.extend_from_slice(&42u16.to_le_bytes());
        cyclic.extend_from_slice(&8u32.to_le_bytes());
        cyclic.extend_from_slice(&1u16.to_le_bytes());
        cyclic.extend_from_slice(&0x8769u16.to_le_bytes());
        cyclic.extend_from_slice(&4u16.to_le_bytes());
        cyclic.extend_from_slice(&1u32.to_le_bytes());
        cyclic.extend_from_slice(&8u32.to_le_bytes());
        cyclic.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&cyclic_dng, &cyclic).unwrap();

        let cyclic_info = inspect_photo_file(&cyclic_dng).unwrap().unwrap();
        assert_eq!(cyclic_info.format, PhotoFormat::Raw);
        assert_eq!(cyclic_info.width, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
