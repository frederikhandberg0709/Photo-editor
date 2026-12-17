pub mod controller;
pub mod model;

pub use controller::{AppController, ControllerRevisions, CoreError};
pub use model::{
    BlurRegionLayer, CropAndStraighten, DetectedObject, DetectedObjectKind, ExportPreset,
    IptcMetadata, Layer, LayerKind, LightAndColor, NormalizedRect, PhotoAdjustments, PhotoFormat,
    PhotoItem, PlacedImageLayer, ProjectSummary, TabItem, WorkspaceSummary,
};

/// Current schema version for serialized editable projects.
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

/// Returns the semantic version of `photo-core`.
pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
