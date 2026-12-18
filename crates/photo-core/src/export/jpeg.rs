//! JPEG marker-segment splicing (metadata injection) and embedded-metadata inspection.

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::export::exif::EXIF_APP1_HEADER;
use crate::export::iptc::{
    decode_iim, parse_irb_resources, IimDateCreated, IRB_IPTC_DIGEST, IRB_IPTC_NAA,
    PHOTOSHOP_APP13_HEADER,
};
use crate::export::xmp::{parse_xmp_packet, XMP_APP1_HEADER};
use crate::metadata::{
    extract_icc_profile_from_bytes, read_capture_exif_from_bytes, read_exif_orientation_from_bytes,
    CaptureExif,
};
use crate::model::{IptcMetadata, PhotoFormat};

const ICC_APP2_HEADER: &[u8] = b"ICC_PROFILE\0";
/// Maximum ICC bytes per APP2 chunk (65535 - 2 length - 12 header - 2 seq/count).
const ICC_CHUNK_BYTES: usize = 65_519;
/// Maximum payload bytes of a single JPEG marker segment.
pub const MAX_SEGMENT_PAYLOAD: usize = 65_533;

/// A JPEG marker segment to insert (`marker` is the second marker byte, e.g. `0xE1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpegSegment {
    pub marker: u8,
    pub payload: Vec<u8>,
}

impl JpegSegment {
    pub fn new(marker: u8, payload: Vec<u8>) -> Self {
        Self { marker, payload }
    }
}

/// Splits an ICC profile into ordered APP2 `ICC_PROFILE` segments.
pub fn icc_profile_segments(icc: &[u8]) -> Vec<JpegSegment> {
    if icc.is_empty() {
        return Vec::new();
    }
    let chunks: Vec<&[u8]> = icc.chunks(ICC_CHUNK_BYTES).collect();
    if chunks.len() > 255 {
        return Vec::new();
    }
    let total = chunks.len() as u8;
    chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut payload = Vec::with_capacity(ICC_APP2_HEADER.len() + 2 + chunk.len());
            payload.extend_from_slice(ICC_APP2_HEADER);
            payload.push(i as u8 + 1);
            payload.push(total);
            payload.extend_from_slice(chunk);
            JpegSegment::new(0xE2, payload)
        })
        .collect()
}

struct RawSegment<'a> {
    marker: u8,
    /// Full segment bytes including `FF xx` and length.
    bytes: &'a [u8],
    payload: &'a [u8],
}

/// Walks header marker segments up to (excluding) SOS. Returns `(segments, offset_of_sos)`.
fn walk_header_segments(jpeg: &[u8]) -> Result<(Vec<RawSegment<'_>>, usize), CoreError> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return Err(CoreError::Decode(
            "not a JPEG stream (missing SOI)".to_string(),
        ));
    }
    let mut segments = Vec::new();
    let mut i = 2usize;
    loop {
        if i + 1 >= jpeg.len() {
            return Err(CoreError::Decode("truncated JPEG header".to_string()));
        }
        if jpeg[i] != 0xFF {
            return Err(CoreError::Decode(format!(
                "invalid JPEG marker at byte {i}"
            )));
        }
        let mut m = i + 1;
        while m < jpeg.len() && jpeg[m] == 0xFF {
            m += 1;
        }
        if m >= jpeg.len() {
            return Err(CoreError::Decode("truncated JPEG marker".to_string()));
        }
        let marker = jpeg[m];
        if marker == 0xDA || marker == 0xD9 {
            return Ok((segments, i));
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            i = m + 1;
            continue;
        }
        if m + 2 >= jpeg.len() {
            return Err(CoreError::Decode(
                "truncated JPEG segment length".to_string(),
            ));
        }
        let len = u16::from_be_bytes([jpeg[m + 1], jpeg[m + 2]]) as usize;
        let end = m + 1 + len;
        if len < 2 || end > jpeg.len() {
            return Err(CoreError::Decode("JPEG segment exceeds stream".to_string()));
        }
        segments.push(RawSegment {
            marker,
            bytes: &jpeg[i..end],
            payload: &jpeg[m + 3..end],
        });
        i = end;
    }
}

/// Returns `true` for segments `photo-core` replaces when injecting metadata
/// (EXIF/XMP APP1, ICC APP2, Photoshop APP13).
fn is_replaced_metadata(seg: &RawSegment<'_>) -> bool {
    match seg.marker {
        0xE1 => {
            seg.payload.starts_with(EXIF_APP1_HEADER) || seg.payload.starts_with(XMP_APP1_HEADER)
        }
        0xE2 => seg.payload.starts_with(ICC_APP2_HEADER),
        0xED => seg.payload.starts_with(PHOTOSHOP_APP13_HEADER),
        _ => false,
    }
}

/// Rebuilds `jpeg` with `segments` inserted right after SOI (and after a leading JFIF APP0),
/// dropping any existing EXIF/XMP/ICC/Photoshop segments. Entropy-coded data is copied verbatim.
pub fn splice_metadata_segments(
    jpeg: &[u8],
    segments: &[JpegSegment],
) -> Result<Vec<u8>, CoreError> {
    for seg in segments {
        if seg.payload.len() > MAX_SEGMENT_PAYLOAD {
            return Err(CoreError::InvalidArgument(format!(
                "JPEG APP{} segment payload too large ({} bytes)",
                seg.marker.wrapping_sub(0xE0),
                seg.payload.len()
            )));
        }
    }
    let (existing, sos_offset) = walk_header_segments(jpeg)?;
    let extra: usize = segments.iter().map(|s| s.payload.len() + 4).sum();
    let mut out = Vec::with_capacity(jpeg.len() + extra);
    out.extend_from_slice(&[0xFF, 0xD8]);

    let mut rest = existing.iter().peekable();
    if let Some(first) = rest.peek() {
        if first.marker == 0xE0 && first.payload.starts_with(b"JFIF\0") {
            out.extend_from_slice(first.bytes);
            rest.next();
        }
    }
    for seg in segments {
        out.extend_from_slice(&[0xFF, seg.marker]);
        out.extend_from_slice(&((seg.payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&seg.payload);
    }
    for seg in rest {
        if !is_replaced_metadata(seg) {
            out.extend_from_slice(seg.bytes);
        }
    }
    out.extend_from_slice(&jpeg[sos_offset..]);
    Ok(out)
}

/// Editorial + technical metadata found in a JPEG (for round-trip verification and UI display).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EmbeddedJpegMetadata {
    pub width: u32,
    pub height: u32,
    /// IPTC IIM values (APP13), if present.
    pub iptc: Option<IptcMetadata>,
    /// IIM `2:55`/`2:60` creation date (`CCYYMMDD`) and time.
    pub iptc_date_created: Option<String>,
    pub iptc_time_created: Option<String>,
    /// `true` when IIM declares UTF-8 via `1:90`.
    pub iptc_declares_utf8: bool,
    /// `Some(true)` when the Photoshop IPTC digest (0x0425) matches the IIM block.
    pub iptc_digest_matches: Option<bool>,
    /// IPTC Core values from the XMP packet, if present.
    pub xmp: Option<IptcMetadata>,
    pub xmp_date_created: Option<String>,
    pub xmp_creator_tool: Option<String>,
    /// Raw XMP packet text.
    pub xmp_packet: Option<String>,
    /// Camera capture EXIF.
    pub exif: CaptureExif,
    /// `true` when an EXIF APP1 block is present.
    pub has_exif: bool,
    /// EXIF orientation (`1` when absent).
    pub exif_orientation: u8,
    pub icc_profile_len: u32,
}

/// Parses EXIF, XMP, IPTC IIM and ICC metadata from JPEG bytes without decoding pixels.
pub fn read_jpeg_metadata(jpeg: &[u8]) -> Result<EmbeddedJpegMetadata, CoreError> {
    let (segments, _) = walk_header_segments(jpeg)?;
    let mut out = EmbeddedJpegMetadata {
        exif_orientation: read_exif_orientation_from_bytes(jpeg, PhotoFormat::Jpeg),
        exif: read_capture_exif_from_bytes(jpeg),
        icc_profile_len: extract_icc_profile_from_bytes(jpeg).map_or(0, |p| p.len() as u32),
        ..Default::default()
    };
    let mut irb_data: Vec<u8> = Vec::new();
    for seg in &segments {
        match seg.marker {
            0xC0..=0xCF if !matches!(seg.marker, 0xC4 | 0xC8 | 0xCC) && seg.payload.len() >= 5 => {
                if out.width == 0 {
                    out.height = u16::from_be_bytes([seg.payload[1], seg.payload[2]]) as u32;
                    out.width = u16::from_be_bytes([seg.payload[3], seg.payload[4]]) as u32;
                }
            }
            0xE1 if seg.payload.starts_with(EXIF_APP1_HEADER) => out.has_exif = true,
            0xE1 if seg.payload.starts_with(XMP_APP1_HEADER) && out.xmp_packet.is_none() => {
                let text =
                    String::from_utf8_lossy(&seg.payload[XMP_APP1_HEADER.len()..]).into_owned();
                let parsed = parse_xmp_packet(&text);
                out.xmp = Some(parsed.metadata);
                out.xmp_date_created = parsed.date_created;
                out.xmp_creator_tool = parsed.creator_tool;
                out.xmp_packet = Some(text);
            }
            0xED if seg.payload.starts_with(PHOTOSHOP_APP13_HEADER) => {
                irb_data.extend_from_slice(&seg.payload[PHOTOSHOP_APP13_HEADER.len()..]);
            }
            _ => {}
        }
    }
    if !irb_data.is_empty() {
        let resources = parse_irb_resources(&irb_data);
        let iim = resources.iter().find(|(id, _)| *id == IRB_IPTC_NAA);
        let digest = resources.iter().find(|(id, _)| *id == IRB_IPTC_DIGEST);
        if let Some((_, iim)) = iim {
            let decoded = decode_iim(iim);
            out.iptc = Some(decoded.metadata);
            out.iptc_declares_utf8 = decoded.declares_utf8;
            if let Some(IimDateCreated { date, time }) = decoded.date_created {
                out.iptc_date_created = Some(date);
                out.iptc_time_created = time;
            }
            out.iptc_digest_matches =
                digest.map(|(_, d)| d.as_slice() == md5::compute(iim).0.as_slice());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_jpeg() -> Vec<u8> {
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        let pixels = vec![128u8; 8 * 4 * 3];
        image::ImageEncoder::write_image(encoder, &pixels, 8, 4, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    #[test]
    fn splices_segments_after_jfif_and_replaces_existing_metadata() {
        let base = tiny_jpeg();
        let first = splice_metadata_segments(
            &base,
            &[JpegSegment::new(0xED, {
                let mut p = PHOTOSHOP_APP13_HEADER.to_vec();
                p.extend_from_slice(b"old");
                p
            })],
        )
        .unwrap();
        let second =
            splice_metadata_segments(&first, &icc_profile_segments(&vec![7u8; 70_000])).unwrap();
        let (segs, _) = walk_header_segments(&second).unwrap();
        assert_eq!(segs[0].marker, 0xE0, "JFIF APP0 stays first");
        assert_eq!(
            segs.iter().filter(|s| s.marker == 0xED).count(),
            0,
            "old APP13 removed"
        );
        assert_eq!(segs.iter().filter(|s| s.marker == 0xE2).count(), 2);
        assert_eq!(
            extract_icc_profile_from_bytes(&second).unwrap().len(),
            70_000
        );
        let decoded = image::load_from_memory(&second).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (8, 4));
        assert_eq!(read_jpeg_metadata(&second).unwrap().width, 8);
    }

    #[test]
    fn rejects_garbage_and_oversized_segments() {
        assert!(read_jpeg_metadata(b"not a jpeg").is_err());
        assert!(read_jpeg_metadata(&[0xFF, 0xD8, 0xFF, 0xE1, 0xFF]).is_err());
        let base = tiny_jpeg();
        let err = splice_metadata_segments(&base, &[JpegSegment::new(0xE1, vec![0; 70_000])]);
        assert!(err.is_err());
    }
}
