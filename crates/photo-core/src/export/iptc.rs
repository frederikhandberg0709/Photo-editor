//! IPTC IIM (Information Interchange Model) encoding inside a JPEG APP13 Photoshop IRB block.
//!
//! Layout written by [`build_app13_payload`]:
//!
//! ```text
//! "Photoshop 3.0\0"
//! 8BIM 0x0404 (IPTC-NAA record)   -> IIM datasets (UTF-8, 1:90 = ESC % G)
//! 8BIM 0x0425 (IPTC digest)       -> MD5 of the 0x0404 data (marks IIM and XMP as in sync)
//! ```

use crate::error::CoreError;
use crate::model::IptcMetadata;

/// APP13 identifier prefix for Photoshop Image Resource Blocks.
pub const PHOTOSHOP_APP13_HEADER: &[u8] = b"Photoshop 3.0\0";
/// Image resource ID holding IPTC-NAA IIM data.
pub const IRB_IPTC_NAA: u16 = 0x0404;
/// Image resource ID holding the MD5 digest of the IIM block.
pub const IRB_IPTC_DIGEST: u16 = 0x0425;
/// IIM `1:90 CodedCharacterSet` value declaring UTF-8 (`ESC % G`).
pub const IIM_UTF8_MARKER: [u8; 3] = [0x1B, 0x25, 0x47];

/// IIM record 2 dataset numbers used by `photo-core`.
pub mod dataset {
    pub const RECORD_VERSION: u8 = 0;
    pub const KEYWORDS: u8 = 25;
    pub const DATE_CREATED: u8 = 55;
    pub const TIME_CREATED: u8 = 60;
    pub const BYLINE: u8 = 80;
    pub const CITY: u8 = 90;
    pub const COUNTRY: u8 = 101;
    pub const HEADLINE: u8 = 105;
    pub const CREDIT: u8 = 110;
    pub const CAPTION: u8 = 120;
}

/// IIM creation date/time (`2:55` `CCYYMMDD`, `2:60` `HHMMSS` or `HHMMSS±HHMM`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IimDateCreated {
    pub date: String,
    pub time: Option<String>,
}

/// IIM values decoded from an IPTC-NAA block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecodedIim {
    pub metadata: IptcMetadata,
    pub date_created: Option<IimDateCreated>,
    /// `true` when `1:90 CodedCharacterSet` declared UTF-8.
    pub declares_utf8: bool,
}

fn push_dataset(out: &mut Vec<u8>, record: u8, dataset: u8, data: &[u8]) -> Result<(), CoreError> {
    if data.len() > 0x7FFF {
        return Err(CoreError::InvalidArgument(format!(
            "IPTC dataset {record}:{dataset} is too large ({} bytes)",
            data.len()
        )));
    }
    out.push(0x1C);
    out.push(record);
    out.push(dataset);
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
    Ok(())
}

/// Encodes normalized `metadata` as UTF-8 IIM datasets (record 1 + record 2, ascending order).
pub fn encode_iim(
    metadata: &IptcMetadata,
    date_created: Option<&IimDateCreated>,
) -> Result<Vec<u8>, CoreError> {
    use dataset::*;
    let mut out = Vec::with_capacity(256 + metadata.caption.len());
    push_dataset(&mut out, 1, 90, &IIM_UTF8_MARKER)?;
    push_dataset(&mut out, 2, RECORD_VERSION, &4u16.to_be_bytes())?;
    for kw in &metadata.keywords {
        push_dataset(&mut out, 2, KEYWORDS, kw.as_bytes())?;
    }
    if let Some(dc) = date_created {
        push_dataset(&mut out, 2, DATE_CREATED, dc.date.as_bytes())?;
        if let Some(time) = &dc.time {
            push_dataset(&mut out, 2, TIME_CREATED, time.as_bytes())?;
        }
    }
    for (ds, value) in [
        (BYLINE, &metadata.byline),
        (CITY, &metadata.city),
        (COUNTRY, &metadata.country),
        (HEADLINE, &metadata.headline),
        (CREDIT, &metadata.credit),
        (CAPTION, &metadata.caption),
    ] {
        if !value.is_empty() {
            push_dataset(&mut out, 2, ds, value.as_bytes())?;
        }
    }
    Ok(out)
}

fn push_irb(out: &mut Vec<u8>, id: u16, data: &[u8]) {
    out.extend_from_slice(b"8BIM");
    out.extend_from_slice(&id.to_be_bytes());
    // Empty Pascal string name, padded to an even length.
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

/// Builds a complete APP13 payload (without marker/length) carrying `iim` and its MD5 digest.
pub fn build_app13_payload(iim: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PHOTOSHOP_APP13_HEADER.len() + iim.len() + 48);
    out.extend_from_slice(PHOTOSHOP_APP13_HEADER);
    push_irb(&mut out, IRB_IPTC_NAA, iim);
    push_irb(&mut out, IRB_IPTC_DIGEST, &md5::compute(iim).0);
    out
}

/// Splits concatenated Photoshop IRB data into `(resource_id, data)` pairs.
pub fn parse_irb_resources(mut data: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    while data.len() >= 12 && &data[..4] == b"8BIM" {
        let id = u16::from_be_bytes([data[4], data[5]]);
        let name_len = data[6] as usize;
        // Pascal string (length byte + chars) padded to even total length.
        let mut name_total = 1 + name_len;
        if name_total % 2 == 1 {
            name_total += 1;
        }
        let size_at = 6 + name_total;
        if data.len() < size_at + 4 {
            break;
        }
        let size = u32::from_be_bytes([
            data[size_at],
            data[size_at + 1],
            data[size_at + 2],
            data[size_at + 3],
        ]) as usize;
        let start = size_at + 4;
        let Some(end) = start.checked_add(size).filter(|&e| e <= data.len()) else {
            break;
        };
        out.push((id, data[start..end].to_vec()));
        let next = end + (size % 2);
        if next >= data.len() {
            break;
        }
        data = &data[next..];
    }
    out
}

/// Decodes IIM datasets (handles extended lengths; UTF-8 when declared or valid, else Latin-1).
pub fn decode_iim(data: &[u8]) -> DecodedIim {
    let mut raw: Vec<(u8, u8, Vec<u8>)> = Vec::new();
    let mut i = 0usize;
    while i + 5 <= data.len() {
        if data[i] != 0x1C {
            break;
        }
        let record = data[i + 1];
        let ds = data[i + 2];
        let len_field = u16::from_be_bytes([data[i + 3], data[i + 4]]);
        i += 5;
        let len = if len_field & 0x8000 != 0 {
            // Extended dataset: low 15 bits give the byte count of the length field.
            let n = (len_field & 0x7FFF) as usize;
            if n == 0 || n > 4 || i + n > data.len() {
                break;
            }
            let mut v = 0usize;
            for b in &data[i..i + n] {
                v = (v << 8) | *b as usize;
            }
            i += n;
            v
        } else {
            len_field as usize
        };
        let Some(end) = i.checked_add(len).filter(|&e| e <= data.len()) else {
            break;
        };
        raw.push((record, ds, data[i..end].to_vec()));
        i = end;
    }

    let declares_utf8 = raw
        .iter()
        .any(|(r, d, v)| *r == 1 && *d == 90 && v.as_slice() == IIM_UTF8_MARKER);
    let text = |bytes: &[u8]| -> String {
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) if declares_utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Err(_) => bytes.iter().map(|&b| b as char).collect(),
        }
    };

    let mut out = DecodedIim {
        declares_utf8,
        ..Default::default()
    };
    let mut date: Option<String> = None;
    let mut time: Option<String> = None;
    for (record, ds, value) in &raw {
        if *record != 2 {
            continue;
        }
        let m = &mut out.metadata;
        match *ds {
            dataset::KEYWORDS => m.keywords.push(text(value)),
            dataset::DATE_CREATED => date = Some(text(value)),
            dataset::TIME_CREATED => time = Some(text(value)),
            dataset::BYLINE if m.byline.is_empty() => m.byline = text(value),
            dataset::CITY => m.city = text(value),
            dataset::COUNTRY => m.country = text(value),
            dataset::HEADLINE => m.headline = text(value),
            dataset::CREDIT => m.credit = text(value),
            dataset::CAPTION => m.caption = text(value).replace("\r\n", "\n").replace('\r', "\n"),
            _ => {}
        }
    }
    out.date_created = date.map(|date| IimDateCreated { date, time });
    out
}

/// Converts EXIF `YYYY:MM:DD HH:MM:SS` (+ optional `±HH:MM` offset) into IIM date/time values.
pub fn iim_date_from_exif(date_time: &str, offset: Option<&str>) -> Option<IimDateCreated> {
    let (date_part, time_part) = date_time.trim().split_once(' ')?;
    let date: String = date_part.chars().filter(char::is_ascii_digit).collect();
    let time: String = time_part
        .chars()
        .filter(char::is_ascii_digit)
        .take(6)
        .collect();
    if date.len() != 8 || date == "00000000" {
        return None;
    }
    let time = (time.len() == 6).then(|| {
        let zone = offset
            .map(str::trim)
            .filter(|o| o.len() == 6 && (o.starts_with('+') || o.starts_with('-')))
            .map(|o| o.replace(':', ""))
            .unwrap_or_default();
        format!("{time}{zone}")
    });
    Some(IimDateCreated { date, time })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iim_round_trips_utf8_and_digest_is_md5() {
        let meta = IptcMetadata {
            caption: "Line one\nLinje to — æøå".to_string(),
            byline: "Søren Ægidius Østergård".to_string(),
            credit: "Ritzau Scanpix".to_string(),
            headline: "Ünïcödé".to_string(),
            city: "København".to_string(),
            country: "Danmark".to_string(),
            keywords: vec!["politik".to_string(), "Folketinget".to_string()],
        };
        let dc = iim_date_from_exif("2026:12:18 09:30:15", Some("+01:00")).unwrap();
        assert_eq!(dc.date, "20261218");
        assert_eq!(dc.time.as_deref(), Some("093015+0100"));
        let iim = encode_iim(&meta, Some(&dc)).unwrap();
        let decoded = decode_iim(&iim);
        assert!(decoded.declares_utf8);
        assert_eq!(decoded.metadata, meta);
        assert_eq!(decoded.date_created, Some(dc));

        let app13 = build_app13_payload(&iim);
        assert!(app13.starts_with(PHOTOSHOP_APP13_HEADER));
        let resources = parse_irb_resources(&app13[PHOTOSHOP_APP13_HEADER.len()..]);
        assert_eq!(resources.len(), 2);
        assert_eq!(resources[0], (IRB_IPTC_NAA, iim.clone()));
        assert_eq!(resources[1].0, IRB_IPTC_DIGEST);
        assert_eq!(resources[1].1, md5::compute(&iim).0.to_vec());
    }

    #[test]
    fn decodes_latin1_and_extended_lengths_without_panicking() {
        let mut data = vec![0x1C, 2, 80, 0, 4];
        data.extend_from_slice(&[b'J', 0xF8, b'r', b'n']); // "Jørn" in Latin-1
        data.extend_from_slice(&[0x1C, 2, 120, 0x80, 0x02, 0x00, 0x03]);
        data.extend_from_slice(b"abc");
        data.extend_from_slice(&[0x1C, 2, 105, 0x7F, 0xFF]); // truncated dataset
        let decoded = decode_iim(&data);
        assert_eq!(decoded.metadata.byline, "Jørn");
        assert_eq!(decoded.metadata.caption, "abc");
        assert!(!decoded.declares_utf8);
        assert_eq!(decode_iim(&[]), DecodedIim::default());
    }
}
