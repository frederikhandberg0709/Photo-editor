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

/// Review catalog filter mode (`All` photos vs flagged `Selects`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PhotoFilter {
    #[default]
    All,
    Selects,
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

/// An editable blur overlay region above the source photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlurRegionLayer {
    pub bounds: NormalizedRect,
    /// Corner radius factor (`0.0` sharp rectangle .. `1.0` full pill/ellipse).
    pub border_radius: f32,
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

/// IPTC editorial metadata embedded in exported JPEGs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IptcMetadata {
    pub caption: String,
    pub byline: String,
    pub credit: String,
}

/// Classification of an AI-detected sensitive object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetectedObjectKind {
    Face,
    LicensePlate,
    Other(String),
}

/// A single object detected by an on-device detector (e.g. Apple Neural Engine).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedObject {
    pub id: String,
    pub kind: DetectedObjectKind,
    pub bounds: NormalizedRect,
    pub confidence: f32,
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

/// Newsroom JPEG export preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPreset {
    pub id: String,
    pub name: String,
    pub max_long_edge_px: u32,
    pub jpeg_quality: u8,
    pub embed_iptc: bool,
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
