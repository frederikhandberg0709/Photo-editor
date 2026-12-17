use serde::{Deserialize, Serialize};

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

/// Crop and straighten transform applied to the source photo layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CropAndStraighten {
    pub crop: NormalizedRect,
    /// Straighten angle in degrees (`-45.0..=45.0`).
    pub straighten_deg: f32,
    /// Clockwise 90-degree rotation steps (`0..=3`).
    pub quarter_turns: u8,
}

impl Default for CropAndStraighten {
    fn default() -> Self {
        Self {
            crop: NormalizedRect::default(),
            straighten_deg: 0.0,
            quarter_turns: 0,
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
    pub opacity: f32,
    /// Preserve the placed image's natural aspect ratio when resizing.
    pub aspect_locked: bool,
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

/// Lightweight summary of a photo in a project catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoItem {
    pub id: String,
    pub file_name: String,
    pub source_path: String,
    pub format: PhotoFormat,
    pub width: u32,
    pub height: u32,
    pub is_flagged: bool,
    pub has_edits: bool,
    pub metadata: IptcMetadata,
}

/// An open editor tab referencing a photo for quick multi-file editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabItem {
    pub id: String,
    pub photo_id: String,
    pub title: String,
    pub is_flagged: bool,
    pub is_dirty: bool,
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
    pub last_edited_unix_secs: i64,
    pub cover_photo_id: Option<String>,
}

/// High-level workspace snapshot exposed to frontends on startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub core_version: String,
    pub schema_version: u32,
    pub data_dir: String,
    pub project_count: u32,
    pub open_tab_count: u32,
}
