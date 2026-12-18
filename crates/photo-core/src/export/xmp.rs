//! XMP packet writer and lightweight reader for the IPTC Core fields `photo-core` manages.
//!
//! IPTC IIM ↔ XMP mapping (IPTC Photo Metadata Standard / MWG guidelines):
//!
//! | Field    | IIM    | XMP                         |
//! |----------|--------|-----------------------------|
//! | caption  | 2:120  | `dc:description` (`rdf:Alt`, `x-default`) |
//! | byline   | 2:80   | `dc:creator` (`rdf:Seq`)    |
//! | credit   | 2:110  | `photoshop:Credit`          |
//! | headline | 2:105  | `photoshop:Headline`        |
//! | city     | 2:90   | `photoshop:City`            |
//! | country  | 2:101  | `photoshop:Country`         |
//! | keywords | 2:25   | `dc:subject` (`rdf:Bag`)    |
//! | date     | 2:55/60| `photoshop:DateCreated`     |

use crate::error::CoreError;
use crate::model::IptcMetadata;

/// APP1 namespace prefix identifying a standard XMP packet.
pub const XMP_APP1_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
/// Largest XMP packet that fits a single APP1 segment.
pub const XMP_MAX_PACKET_BYTES: usize = 65_533 - XMP_APP1_HEADER.len();
/// Whitespace padding appended so tools can edit the packet in place.
const XMP_PADDING_BYTES: usize = 2048;

/// Escapes text for XML element content / attribute values, encoding line breaks as
/// character references so they survive attribute-value normalization in any XML parser.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            c => out.push(c),
        }
    }
    out
}

/// Decodes the predefined XML entities and numeric character references.
pub fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';').filter(|&i| i <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Builds a complete XMP packet (`<?xpacket ...?>` wrapper included) for `metadata`.
///
/// `date_created` is an ISO 8601 timestamp for `photoshop:DateCreated`.
pub fn build_xmp_packet(
    metadata: &IptcMetadata,
    date_created: Option<&str>,
    creator_tool: &str,
) -> Result<String, CoreError> {
    let mut body = String::with_capacity(1024 + metadata.caption.len() * 2);
    let simple = |body: &mut String, tag: &str, value: &str| {
        if !value.is_empty() {
            body.push_str(&format!("   <{tag}>{}</{tag}>\n", xml_escape(value)));
        }
    };

    if !metadata.caption.is_empty() {
        body.push_str("   <dc:description>\n    <rdf:Alt>\n");
        body.push_str(&format!(
            "     <rdf:li xml:lang=\"x-default\">{}</rdf:li>\n",
            xml_escape(&metadata.caption)
        ));
        body.push_str("    </rdf:Alt>\n   </dc:description>\n");
    }
    if !metadata.byline.is_empty() {
        body.push_str("   <dc:creator>\n    <rdf:Seq>\n");
        body.push_str(&format!(
            "     <rdf:li>{}</rdf:li>\n",
            xml_escape(&metadata.byline)
        ));
        body.push_str("    </rdf:Seq>\n   </dc:creator>\n");
    }
    if !metadata.keywords.is_empty() {
        body.push_str("   <dc:subject>\n    <rdf:Bag>\n");
        for kw in &metadata.keywords {
            body.push_str(&format!("     <rdf:li>{}</rdf:li>\n", xml_escape(kw)));
        }
        body.push_str("    </rdf:Bag>\n   </dc:subject>\n");
    }
    simple(&mut body, "photoshop:Credit", &metadata.credit);
    simple(&mut body, "photoshop:Headline", &metadata.headline);
    simple(&mut body, "photoshop:City", &metadata.city);
    simple(&mut body, "photoshop:Country", &metadata.country);
    if let Some(dc) = date_created {
        simple(&mut body, "photoshop:DateCreated", dc);
    }
    simple(&mut body, "xmp:CreatorTool", creator_tool);

    let head = format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"{}\">\n\
         \x20<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
         \x20 <rdf:Description rdf:about=\"\"\n\
         \x20   xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
         \x20   xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\"\n\
         \x20   xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n",
        xml_escape(creator_tool)
    );
    let tail = "  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n";
    let end = "<?xpacket end=\"w\"?>";

    let core_len = head.len() + body.len() + tail.len() + end.len();
    if core_len > XMP_MAX_PACKET_BYTES {
        return Err(CoreError::InvalidArgument(format!(
            "XMP metadata packet is too large ({core_len} bytes, max {XMP_MAX_PACKET_BYTES})"
        )));
    }
    let padding = XMP_PADDING_BYTES.min(XMP_MAX_PACKET_BYTES - core_len);
    let mut packet = String::with_capacity(core_len + padding);
    packet.push_str(&head);
    packet.push_str(&body);
    packet.push_str(tail);
    // Padding: lines of spaces terminated by newlines.
    let mut remaining = padding;
    while remaining > 0 {
        let line = remaining.min(100);
        if line == 1 {
            packet.push('\n');
        } else {
            packet.extend(std::iter::repeat_n(' ', line - 1));
            packet.push('\n');
        }
        remaining -= line;
    }
    packet.push_str(end);
    Ok(packet)
}

/// Values recovered from an XMP packet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecodedXmp {
    pub metadata: IptcMetadata,
    pub date_created: Option<String>,
    pub creator_tool: Option<String>,
}

/// Returns the inner XML of the first `<tag ...>...</tag>` element.
fn element_inner<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let mut search_from = 0;
    loop {
        let start = search_from + xml[search_from..].find(&open)?;
        let after_name = start + open.len();
        let next = xml[after_name..].chars().next()?;
        if next == '>' || next.is_whitespace() || next == '/' {
            let gt = after_name + xml[after_name..].find('>')?;
            if xml[..gt].ends_with('/') {
                return Some("");
            }
            let close = format!("</{tag}>");
            let end = gt + 1 + xml[gt + 1..].find(&close)?;
            return Some(&xml[gt + 1..end]);
        }
        search_from = after_name;
    }
}

/// Returns the text of every `<rdf:li>` inside `container`, preferring `x-default` first.
fn rdf_list(container: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut default_idx = None;
    let mut rest = container;
    while let Some(start) = rest.find("<rdf:li") {
        let Some(gt) = rest[start..].find('>') else {
            break;
        };
        let open_tag = &rest[start..start + gt];
        let content_start = start + gt + 1;
        if open_tag.ends_with('/') {
            items.push(String::new());
            rest = &rest[content_start..];
            continue;
        }
        let Some(end) = rest[content_start..].find("</rdf:li>") else {
            break;
        };
        if open_tag.contains("x-default") && default_idx.is_none() {
            default_idx = Some(items.len());
        }
        items.push(xml_unescape(&rest[content_start..content_start + end]));
        rest = &rest[content_start + end + "</rdf:li>".len()..];
    }
    if let Some(idx) = default_idx {
        let item = items.remove(idx);
        items.insert(0, item);
    }
    items
}

/// Reads an attribute value `name="..."` (or single-quoted) from the packet, if present.
fn attribute_value(xml: &str, name: &str) -> Option<String> {
    let mut search_from = 0;
    while let Some(pos) = xml[search_from..].find(name) {
        let start = search_from + pos;
        let preceded_ok = xml[..start]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        let after = xml[start + name.len()..].trim_start();
        if preceded_ok {
            if let Some(after_eq) = after.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                let quote = after_eq.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let end = after_eq[1..].find(quote)?;
                    return Some(xml_unescape(&after_eq[1..1 + end]));
                }
            }
        }
        search_from = start + name.len();
    }
    None
}

fn simple_value(xml: &str, tag: &str) -> Option<String> {
    element_inner(xml, tag)
        .map(|inner| xml_unescape(inner.trim()))
        .or_else(|| attribute_value(xml, tag))
}

/// Parses the IPTC Core fields from an XMP packet written by `photo-core` or by common tools
/// that use the standard `dc:` / `photoshop:` / `xmp:` prefixes.
pub fn parse_xmp_packet(xml: &str) -> DecodedXmp {
    let mut m = IptcMetadata::default();
    if let Some(desc) = element_inner(xml, "dc:description") {
        m.caption = rdf_list(desc).into_iter().next().unwrap_or_default();
    }
    if let Some(creator) = element_inner(xml, "dc:creator") {
        m.byline = rdf_list(creator).join("; ");
    }
    if let Some(subject) = element_inner(xml, "dc:subject") {
        m.keywords = rdf_list(subject);
    }
    m.credit = simple_value(xml, "photoshop:Credit").unwrap_or_default();
    m.headline = simple_value(xml, "photoshop:Headline").unwrap_or_default();
    m.city = simple_value(xml, "photoshop:City").unwrap_or_default();
    m.country = simple_value(xml, "photoshop:Country").unwrap_or_default();
    DecodedXmp {
        metadata: m,
        date_created: simple_value(xml, "photoshop:DateCreated"),
        creator_tool: simple_value(xml, "xmp:CreatorTool"),
    }
}

/// Converts EXIF `YYYY:MM:DD HH:MM:SS` (+ optional `±HH:MM`) to ISO 8601 for XMP.
pub fn xmp_date_from_exif(date_time: &str, offset: Option<&str>) -> Option<String> {
    let (date, time) = date_time.trim().split_once(' ')?;
    let mut parts = date.split(':');
    let (y, mo, d) = (parts.next()?, parts.next()?, parts.next()?);
    if y.len() != 4 || mo.len() != 2 || d.len() != 2 || y == "0000" {
        return None;
    }
    let time = time
        .get(..8)
        .filter(|t| t.is_ascii() && t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':')?;
    let zone = offset
        .map(str::trim)
        .filter(|o| o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) || *o == "Z")
        .unwrap_or("");
    Some(format!("{y}-{mo}-{d}T{time}{zone}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_round_trips_special_characters_and_multiline_captions() {
        let meta = IptcMetadata {
            caption: "Protesters gather <outside> \"parliament\" & 'chant'\nSecond line\n\nThird"
                .into(),
            byline: "François Müller-Lüdenscheidt".into(),
            credit: "AFP / Getty & Co.".into(),
            headline: "東京 — breaking".into(),
            city: "Zürich".into(),
            country: "Schweiz".into(),
            keywords: vec!["a&b".into(), "Ñandú".into()],
        };
        let xmp =
            build_xmp_packet(&meta, Some("2026-12-18T09:30:15+01:00"), "photo-core 0.1.0").unwrap();
        assert!(xmp.starts_with("<?xpacket begin=\"\u{FEFF}\""));
        assert!(xmp.ends_with("<?xpacket end=\"w\"?>"));
        assert!(
            !xmp.contains("Second line\n"),
            "line breaks must be escaped"
        );
        let parsed = parse_xmp_packet(&xmp);
        assert_eq!(parsed.metadata, meta);
        assert_eq!(
            parsed.date_created.as_deref(),
            Some("2026-12-18T09:30:15+01:00")
        );
        assert_eq!(parsed.creator_tool.as_deref(), Some("photo-core 0.1.0"));
    }

    #[test]
    fn reads_attribute_form_and_dates() {
        let xml = r#"<rdf:Description rdf:about="" photoshop:Credit="Reuters &amp; Co" photoshop:City='Oslo'/>"#;
        let parsed = parse_xmp_packet(xml);
        assert_eq!(parsed.metadata.credit, "Reuters & Co");
        assert_eq!(parsed.metadata.city, "Oslo");
        assert_eq!(
            xmp_date_from_exif("2026:03:04 05:06:07", Some("-05:00")).as_deref(),
            Some("2026-03-04T05:06:07-05:00")
        );
        assert_eq!(xmp_date_from_exif("0000:00:00 00:00:00", None), None);
        assert_eq!(xml_unescape("&#xC5;&#248;&bogus;&"), "Åø&bogus;&");
    }
}
