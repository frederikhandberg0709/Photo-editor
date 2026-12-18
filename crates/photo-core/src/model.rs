use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::edit::PhotoEditGraph;

/// Normalized rectangle in `[0.0, 1.0]` relative to the oriented source photo.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for NormalizedRect {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }
    }
}

/// Supported source photo format classifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhotoFormat {
    Jpeg,
    Raw,
}

/// Review catalog filter mode: `All` photos, flagged `Selects`, or edit-`Completed` photos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PhotoFilter {
    #[default]
    All,
    Selects,
    /// Photos whose Completed workflow flag (editing finished) is set.
    Completed,
}

/// Strategy used when importing source photos into a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImportMode {
    /// Reference the original source file in place without copying or altering it.
    #[default]
    ReferenceInPlace,
    /// Copy the immutable source file into the project's managed `sources/` directory.
    CopyToProject,
}

/// Optional aspect ratio lock for crop & straighten framing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum AspectRatioLock {
    Original,
    Square,
    Ratio3x2,
    Ratio4x3,
    Ratio16x9,
    Ratio4x5,
    Ratio9x16,
    Custom { width: f32, height: f32 },
}

/// Crop and straighten transform applied to the source photo layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CropAndStraighten {
    pub crop: NormalizedRect,
    /// Straighten angle in degrees (`-45.0..=45.0`).
    pub straighten_deg: f32,
    /// Clockwise 90-degree rotation steps (`0..=3`).
    pub quarter_turns: u8,
    /// Optional aspect ratio constraint for crop framing.
    #[serde(default)]
    pub aspect_ratio_lock: Option<AspectRatioLock>,
}

impl Default for CropAndStraighten {
    fn default() -> Self {
        Self {
            crop: NormalizedRect::default(),
            straighten_deg: 0.0,
            quarter_turns: 0,
            aspect_ratio_lock: None,
        }
    }
}

/// Non-destructive tonal and color adjustments on the source photo layer.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LightAndColor {
    /// Exposure offset in EV stops (`-5.0..=5.0`).
    pub exposure_ev: f32,
    /// Contrast adjustment (`-1.0..=1.0`).
    pub contrast: f32,
    /// Highlight recovery (`-1.0..=1.0`).
    pub highlights: f32,
    /// Shadow lift (`-1.0..=1.0`).
    pub shadows: f32,
    /// White balance temperature shift (`-1.0..=1.0`).
    pub temperature: f32,
    /// White balance green-magenta tint shift (`-1.0..=1.0`).
    pub tint: f32,
}

/// Complete non-destructive adjustments for the base source photo layer.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PhotoAdjustments {
    pub geometry: CropAndStraighten,
    pub light_and_color: LightAndColor,
}

/// Stroke centerline in the layer's local unit rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BrushPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlurShape {
    #[default]
    Rectangle,
    Circle,
    Ellipse,
    /// Diameter is a fraction of the shorter side of the layer.
    Brush { points: Vec<BrushPoint>, diameter: f32 },
}

/// An editable blur overlay region above the source photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlurRegionLayer {
    pub bounds: NormalizedRect,
    #[serde(default)]
    pub shape: BlurShape,
    /// Rectangle corner radius factor (0 sharp .. 1 full pill).
    pub border_radius: f32,
    /// Use a square mosaic instead of Gaussian smoothing.
    #[serde(default)]
    pub pixelated: bool,
    /// Blur intensity (`0.0..=1.0`).
    pub intensity: f32,
    pub rotation_deg: f32,
    /// Optional ID of the AI detection that spawned this blur layer.
    pub source_detection_id: Option<String>,
}

/// A placed image overlay (such as a transparent PNG station or agency logo).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacedImageLayer {
    /// Relative asset path inside the project package.
    pub asset_path: String,
    pub bounds: NormalizedRect,
    pub rotation_deg: f32,
    /// Layer opacity (`0.0..=1.0`).
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Preserve the placed image's natural aspect ratio when resizing.
    #[serde(default = "default_true")]
    pub aspect_locked: bool,
}

fn default_opacity() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

/// Payload for an entry in a photo's general layer stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LayerKind {
    SourcePhoto(PhotoAdjustments),
    BlurRegion(BlurRegionLayer),
    PlacedImage(PlacedImageLayer),
}

/// A single layer in a photo's non-destructive layer stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub kind: LayerKind,
}

/// Maximum UTF-8 byte length of an IPTC caption (Description / Caption-Abstract).
pub const IPTC_CAPTION_MAX_BYTES: usize = 8_000;
/// Maximum UTF-8 byte length of single-line IPTC fields (byline, credit, headline, city, country).
pub const IPTC_FIELD_MAX_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a single IPTC keyword.
pub const IPTC_KEYWORD_MAX_BYTES: usize = 128;
/// Maximum number of IPTC keywords per photo.
pub const IPTC_MAX_KEYWORDS: usize = 64;

/// IPTC editorial metadata embedded in exported JPEGs (IIM + synchronized XMP).
///
/// Empty strings / empty keyword lists mean "not set" and are omitted from exported files.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IptcMetadata {
    /// Description / Caption-Abstract (IIM 2:120, `dc:description`). May span multiple lines.
    pub caption: String,
    /// Creator / By-line (IIM 2:80, `dc:creator`).
    pub byline: String,
    /// Credit Line (IIM 2:110, `photoshop:Credit`).
    pub credit: String,
    /// Headline (IIM 2:105, `photoshop:Headline`).
    #[serde(default)]
    pub headline: String,
    /// City (IIM 2:90, `photoshop:City`).
    #[serde(default)]
    pub city: String,
    /// Country (IIM 2:101, `photoshop:Country`).
    #[serde(default)]
    pub country: String,
    /// Keywords (IIM 2:25 repeated, `dc:subject`).
    #[serde(default)]
    pub keywords: Vec<String>,
}

impl IptcMetadata {
    /// `true` when no editorial field is set.
    pub fn is_empty(&self) -> bool {
        self.caption.is_empty()
            && self.byline.is_empty()
            && self.credit.is_empty()
            && self.headline.is_empty()
            && self.city.is_empty()
            && self.country.is_empty()
            && self.keywords.is_empty()
    }

    /// Normalizes and validates every field:
    /// - line endings become `\n` (caption only keeps line breaks; other fields become one line),
    /// - control characters are removed and surrounding whitespace is trimmed,
    /// - keywords are trimmed, empty ones dropped, and duplicates (case-insensitive) removed,
    /// - byte lengths are checked against the `IPTC_*_MAX_*` limits.
    pub fn normalized(self) -> Result<Self, crate::error::CoreError> {
        let caption = normalize_multiline(&self.caption);
        let byline = normalize_single_line(&self.byline);
        let credit = normalize_single_line(&self.credit);
        let headline = normalize_single_line(&self.headline);
        let city = normalize_single_line(&self.city);
        let country = normalize_single_line(&self.country);

        let mut keywords: Vec<String> = Vec::with_capacity(self.keywords.len());
        let mut seen = std::collections::HashSet::new();
        for raw in &self.keywords {
            let kw = normalize_single_line(raw);
            if kw.is_empty() || !seen.insert(kw.to_lowercase()) {
                continue;
            }
            keywords.push(kw);
        }

        check_len("caption", &caption, IPTC_CAPTION_MAX_BYTES)?;
        for (name, value) in [
            ("byline", &byline),
            ("credit", &credit),
            ("headline", &headline),
            ("city", &city),
            ("country", &country),
        ] {
            check_len(name, value, IPTC_FIELD_MAX_BYTES)?;
        }
        if keywords.len() > IPTC_MAX_KEYWORDS {
            return Err(crate::error::CoreError::InvalidArgument(format!(
                "too many keywords: {} (max {IPTC_MAX_KEYWORDS})",
                keywords.len()
            )));
        }
        for kw in &keywords {
            check_len("keyword", kw, IPTC_KEYWORD_MAX_BYTES)?;
        }

        Ok(Self {
            caption,
            byline,
            credit,
            headline,
            city,
            country,
            keywords,
        })
    }

    /// Applies a batch patch, returning the patched (not yet normalized) metadata.
    pub fn patched(&self, patch: &IptcMetadataPatch) -> Self {
        let mut out = self.clone();
        let set = |field: &mut String, value: &Option<String>| {
            if let Some(v) = value {
                field.clone_from(v);
            }
        };
        set(&mut out.caption, &patch.caption);
        set(&mut out.byline, &patch.byline);
        set(&mut out.credit, &patch.credit);
        set(&mut out.headline, &patch.headline);
        set(&mut out.city, &patch.city);
        set(&mut out.country, &patch.country);
        if let Some(keywords) = &patch.keywords {
            if patch.append_keywords {
                out.keywords.extend(keywords.iter().cloned());
            } else {
                out.keywords.clone_from(keywords);
            }
        }
        out
    }
}

/// Partial IPTC update applied to many photos at once (e.g. batch byline/credit for selects).
/// `None` leaves a field untouched; `Some("")` clears it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IptcMetadataPatch {
    pub caption: Option<String>,
    pub byline: Option<String>,
    pub credit: Option<String>,
    pub headline: Option<String>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub keywords: Option<Vec<String>>,
    /// When `true`, `keywords` are merged into each photo's existing keywords instead of
    /// replacing them.
    #[serde(default)]
    pub append_keywords: bool,
}

fn strip_controls(s: &str, keep_newlines: bool) -> String {
    let unified = s.replace("\r\n", "\n").replace('\r', "\n");
    unified
        .chars()
        .filter_map(|c| match c {
            '\n' if keep_newlines => Some('\n'),
            '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            // Unicode line/paragraph separators.
            '\u{2028}' | '\u{2029}' => Some(if keep_newlines { '\n' } else { ' ' }),
            c => Some(c),
        })
        .collect()
}

fn normalize_single_line(s: &str) -> String {
    strip_controls(s, false).trim().to_string()
}

fn normalize_multiline(s: &str) -> String {
    let stripped = strip_controls(s, true);
    let lines: Vec<&str> = stripped.split('\n').map(str::trim_end).collect();
    lines.join("\n").trim().to_string()
}

fn check_len(field: &str, value: &str, max: usize) -> Result<(), crate::error::CoreError> {
    if value.len() > max {
        return Err(crate::error::CoreError::InvalidArgument(format!(
            "IPTC {field} is {} bytes (max {max})",
            value.len()
        )));
    }
    Ok(())
}

/// Classification of an AI-detected sensitive object.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DetectedObjectKind {
    Face,
    LicensePlate,
    Custom(String),
}

impl DetectedObjectKind {
    /// Normalizes a custom label (trimming whitespace) and returns a human-readable display label.
    pub fn sanitized(self) -> Self {
        match self {
            Self::Custom(label) => {
                let trimmed = label.trim();
                if trimmed.is_empty() {
                    Self::Custom("Object".to_string())
                } else {
                    Self::Custom(trimmed.to_string())
                }
            }
            other => other,
        }
    }

    pub fn display_label(&self) -> &str {
        match self {
            Self::Face => "Face",
            Self::LicensePlate => "License Plate",
            Self::Custom(label) => label.as_str(),
        }
    }
}

/// A single object detected by an on-device detector (e.g. Apple Neural Engine, ONNX/NNAPI)
/// in normalized coordinates (`0.0..=1.0`, top-left origin) relative to the oriented source photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedObject {
    pub id: String,
    pub kind: DetectedObjectKind,
    /// Normalized bounding box in `[0.0, 1.0]^2` relative to the oriented source photo.
    pub bounding_box: NormalizedRect,
    /// Detector confidence score clamped to `0.0..=1.0`.
    pub confidence: f32,
    /// Identifier of the detector that produced this box (e.g. `"apple.vision.face"`).
    pub detector_id: String,
}

/// Catalog entry representing an imported photo in a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoItem {
    pub id: String,
    pub file_name: String,
    /// Path to the source file (original path in `ReferenceInPlace` mode, or project-managed copy).
    pub source_path: String,
    /// `true` when imported as a copy inside the project's managed `sources/` directory.
    #[serde(default)]
    pub is_managed_copy: bool,
    pub format: PhotoFormat,
    /// Oriented pixel width (accounting for EXIF orientation tags 5..=8), or `0` if unavailable.
    pub width: u32,
    /// Oriented pixel height (accounting for EXIF orientation tags 5..=8), or `0` if unavailable.
    pub height: u32,
    /// Raw EXIF orientation value (`1..=8`, default `1`).
    #[serde(default = "default_exif_orientation")]
    pub exif_orientation: u8,
    /// File size in bytes at import time.
    #[serde(default)]
    pub file_size_bytes: u64,
    /// Lowercase hex SHA-256 hash of the source file bytes.
    #[serde(default)]
    pub content_hash: String,
    /// Capture timestamp in Unix seconds (EXIF DateTimeOriginal/Digitized/DateTime, or file mtime fallback).
    #[serde(default)]
    pub captured_unix_secs: Option<i64>,
    /// Import timestamp in Unix seconds.
    #[serde(default)]
    pub imported_unix_secs: i64,
    pub is_flagged: bool,
    /// `true` if `source_path` was missing or unreadable during the last filesystem check.
    #[serde(default)]
    pub is_missing: bool,
    pub has_edits: bool,
    pub metadata: IptcMetadata,
    /// Workflow flag set by the user when the photo's editing is finished (independent of the
    /// Select flag and of `has_edits`).
    #[serde(default)]
    pub is_edit_completed: bool,
    /// When the photo was last exported (Unix seconds), recorded by
    /// [`crate::AppController::mark_photos_exported`] once the frontend has delivered the file.
    #[serde(default)]
    pub exported_unix_secs: Option<i64>,
    /// Fingerprint of the edit graph + IPTC metadata the last export was rendered from.
    #[serde(default)]
    pub exported_fingerprint: Option<String>,
    /// `true` while the last export still matches the current edits and metadata. Derived from
    /// `exported_fingerprint`; refreshed whenever the edit graph or metadata changes.
    #[serde(default)]
    pub is_export_current: bool,
}

fn default_exif_orientation() -> u8 {
    1
}

/// Failure record for an individual path during batch photo import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportFailure {
    pub path: String,
    pub reason: String,
}

/// Summary returned by a batch photo import operation.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub imported: Vec<PhotoItem>,
    pub skipped_duplicates: Vec<String>,
    pub skipped_unsupported: Vec<String>,
    pub failed: Vec<ImportFailure>,
}

/// Aggregate photo counts for the active project catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CatalogCounts {
    pub total: u32,
    pub selects: u32,
    pub completed: u32,
    pub missing: u32,
}

/// Active tool panel within an editor tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EditTool {
    #[default]
    LightAndColor,
    CropAndStraighten,
    Blur,
    PlacedImage,
    AiDetect,
    CaptionAndCredits,
}

/// Lightweight per-tab view state persisted across tab switches and sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabViewState {
    pub active_tool: EditTool,
    /// Viewport zoom scale (`1.0` = fit-to-screen).
    pub zoom_scale: f32,
    /// Normalized horizontal pan offset (`0.0` = centered).
    pub pan_x: f32,
    /// Normalized vertical pan offset (`0.0` = centered).
    pub pan_y: f32,
    /// Currently selected layer ID in this tab, if any.
    pub selected_layer_id: Option<String>,
}

impl Default for TabViewState {
    fn default() -> Self {
        Self {
            active_tool: EditTool::default(),
            zoom_scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            selected_layer_id: None,
        }
    }
}

impl TabViewState {
    /// Clamps numeric fields to valid finite ranges.
    pub fn sanitized(mut self) -> Self {
        self.zoom_scale = if self.zoom_scale.is_finite() {
            self.zoom_scale.clamp(0.1, 32.0)
        } else {
            1.0
        };
        self.pan_x = if self.pan_x.is_finite() {
            self.pan_x.clamp(-10.0, 10.0)
        } else {
            0.0
        };
        self.pan_y = if self.pan_y.is_finite() {
            self.pan_y.clamp(-10.0, 10.0)
        } else {
            0.0
        };
        self
    }
}

/// An open editor tab referencing a photo for quick multi-file editing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabItem {
    pub id: String,
    pub photo_id: String,
    pub title: String,
    pub is_flagged: bool,
    pub is_dirty: bool,
    #[serde(default)]
    pub view_state: TabViewState,
}

/// Smallest accepted non-zero `ExportPreset::max_long_edge_px`.
pub const EXPORT_MIN_LONG_EDGE_PX: u32 = 16;
/// Largest accepted `ExportPreset::max_long_edge_px` (JPEG dimension limit).
pub const EXPORT_MAX_LONG_EDGE_PX: u32 = 65_500;
/// Maximum length (bytes) of an export preset name.
pub const EXPORT_PRESET_NAME_MAX_BYTES: usize = 128;

/// Newsroom JPEG export preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPreset {
    pub id: String,
    pub name: String,
    /// Target maximum long edge in pixels (`0` = keep the full cropped resolution).
    pub max_long_edge_px: u32,
    /// JPEG quality (`1..=100`).
    pub jpeg_quality: u8,
    /// Embed IPTC IIM + XMP editorial metadata (caption, byline, credit, ...).
    pub embed_iptc: bool,
    /// Allow enlarging photos whose cropped long edge is smaller than `max_long_edge_px`.
    #[serde(default)]
    pub allow_upscale: bool,
    /// Carry camera EXIF (capture date, make/model, lens, exposure) into the exported JPEG.
    #[serde(default = "default_true")]
    pub preserve_camera_exif: bool,
    /// `true` for presets shipped with the app (editable and resettable, but not deletable).
    #[serde(default)]
    pub is_builtin: bool,
}

impl ExportPreset {
    /// Trims the name and validates numeric bounds.
    pub fn validated(mut self) -> Result<Self, crate::error::CoreError> {
        use crate::error::CoreError;
        self.name = normalize_single_line(&self.name);
        if self.name.is_empty() {
            return Err(CoreError::InvalidPreset(
                "export preset name cannot be empty".to_string(),
            ));
        }
        if self.name.len() > EXPORT_PRESET_NAME_MAX_BYTES {
            return Err(CoreError::InvalidPreset(format!(
                "export preset name is too long (max {EXPORT_PRESET_NAME_MAX_BYTES} bytes)"
            )));
        }
        if !(1..=100).contains(&self.jpeg_quality) {
            return Err(CoreError::InvalidPreset(format!(
                "JPEG quality must be within 1..=100 (got {})",
                self.jpeg_quality
            )));
        }
        if self.max_long_edge_px != 0
            && !(EXPORT_MIN_LONG_EDGE_PX..=EXPORT_MAX_LONG_EDGE_PX).contains(&self.max_long_edge_px)
        {
            return Err(CoreError::InvalidPreset(format!(
                "max long edge must be 0 (full resolution) or within \
                 {EXPORT_MIN_LONG_EDGE_PX}..={EXPORT_MAX_LONG_EDGE_PX} px (got {})",
                self.max_long_edge_px
            )));
        }
        if self.max_long_edge_px == 0 {
            self.allow_upscale = false;
        }
        Ok(self)
    }
}

/// How the exporter resolves an output file name that already exists at the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExportCollisionPolicy {
    /// Pick the next free name (`name.jpg`, `name-2.jpg`, `name-3.jpg`, ...). Never overwrites.
    #[default]
    Uniquify,
    /// Atomically replace the existing file (catalog source photos are never replaced).
    Overwrite,
    /// Leave the existing file untouched and report the photo as skipped.
    Skip,
}

/// Summary card for a project shown on the Projects screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub photo_count: u32,
    pub select_count: u32,
    #[serde(default)]
    pub created_unix_secs: i64,
    pub last_edited_unix_secs: i64,
    pub cover_photo_id: Option<String>,
}

/// On-disk persistent manifest for a single project (`<project_dir>/manifest.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub created_unix_secs: i64,
    pub last_edited_unix_secs: i64,
    /// Sub-second monotonic edit timestamp (milliseconds) for deterministic recency sorting.
    #[serde(default)]
    pub last_edited_unix_millis: i64,
    pub cover_photo_id: Option<String>,
    pub last_viewed_photo_id: Option<String>,
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub photos: Vec<PhotoItem>,
    #[serde(default)]
    pub open_tabs: Vec<TabItem>,
    /// Non-destructive edit graphs keyed by `photo_id`. Unedited photos may be omitted.
    #[serde(default)]
    pub photo_edits: BTreeMap<String, PhotoEditGraph>,
    /// Optional project-level newsroom export preset overrides carried with the project.
    #[serde(default)]
    pub export_preset_overrides: Vec<ExportPreset>,
}

impl ProjectManifest {
    pub fn summary(&self) -> ProjectSummary {
        let select_count = self.photos.iter().filter(|p| p.is_flagged).count() as u32;
        ProjectSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            photo_count: self.photos.len() as u32,
            select_count,
            created_unix_secs: self.created_unix_secs,
            last_edited_unix_secs: self.last_edited_unix_secs,
            cover_photo_id: self.cover_photo_id.clone(),
        }
    }
}

/// High-level workspace snapshot exposed to frontends on startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub core_version: String,
    pub schema_version: u32,
    pub data_dir: String,
    pub project_count: u32,
    pub active_project_id: Option<String>,
    pub open_tab_count: u32,
}
