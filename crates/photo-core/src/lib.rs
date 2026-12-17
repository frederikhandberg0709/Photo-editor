pub mod controller;
pub mod error;
pub mod metadata;
pub mod model;
pub mod store;

pub use controller::{default_newsroom_presets, AppController, ControllerRevisions};
pub use error::CoreError;
pub use model::{
    BlurRegionLayer, CatalogCounts, CropAndStraighten, DetectedObject, DetectedObjectKind,
    EditTool, ExportPreset, ImportFailure, ImportMode, ImportReport, IptcMetadata, Layer,
    LayerKind, LightAndColor, NormalizedRect, PhotoAdjustments, PhotoFilter, PhotoFormat,
    PhotoItem, PlacedImageLayer, ProjectManifest, ProjectSummary, TabItem, TabViewState,
    WorkspaceSummary,
};

/// Current schema version for serialized editable projects.
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

/// Returns the semantic version of `photo-core`.
pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
