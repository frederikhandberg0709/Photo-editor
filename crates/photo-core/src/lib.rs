pub mod cache;
pub mod controller;
pub mod decoder;
pub mod edit;
pub mod error;
pub mod metadata;
pub mod model;
pub mod render;
pub mod store;
pub mod worker;

pub use cache::{
    CacheConfig, CacheKey, CacheStats, CachedImageInfo, ImageCache, ImageTier,
    DEFAULT_DISK_CACHE_BUDGET_BYTES, DEFAULT_MEMORY_CACHE_BUDGET_BYTES,
    DEFAULT_PROXY_JPEG_QUALITY, DEFAULT_PROXY_LONG_EDGE_PX, DEFAULT_THUMBNAIL_JPEG_QUALITY,
    DEFAULT_THUMBNAIL_LONG_EDGE_PX,
};
pub use controller::{
    default_newsroom_presets, render_source_photo_file, AppController, ControllerRevisions,
};
pub use decoder::{
    DecodeMode, DecodeOptions, DecodedImage, DecodedLinearImage, DefaultImageDecoder, ImageDecoder,
    PixelFormat,
};
pub use edit::{
    BeforeAfterSnapshot, GestureUpdate, HistoryState, PhotoEditGraph, PhotoHistory, ResizeAnchor,
    BLUR_INTENSITY_MAX, BLUR_INTENSITY_MIN, BORDER_RADIUS_MAX, BORDER_RADIUS_MIN, CONTRAST_MAX,
    CONTRAST_MIN, CUSTOM_ASPECT_MAX, CUSTOM_ASPECT_MIN, DEFAULT_MAX_UNDO_ENTRIES, EXPOSURE_EV_MAX,
    EXPOSURE_EV_MIN, HIGHLIGHTS_MAX, HIGHLIGHTS_MIN, MIN_CROP_SIZE, MIN_OVERLAY_SIZE, OPACITY_MAX,
    OPACITY_MIN, ROTATION_DEG_MAX, ROTATION_DEG_MIN, SHADOWS_MAX, SHADOWS_MIN, SOURCE_LAYER_ID,
    SOURCE_LAYER_NAME, STRAIGHTEN_DEG_MAX, STRAIGHTEN_DEG_MIN, TEMPERATURE_MAX, TEMPERATURE_MIN,
    TINT_MAX, TINT_MIN,
};
pub use error::CoreError;
pub use model::{
    AspectRatioLock, BlurRegionLayer, CatalogCounts, CropAndStraighten, DetectedObject,
    DetectedObjectKind, EditTool, ExportPreset, ImportFailure, ImportMode, ImportReport,
    IptcMetadata, Layer, LayerKind, LightAndColor, NormalizedRect, PhotoAdjustments, PhotoFilter,
    PhotoFormat, PhotoItem, PlacedImageLayer, ProjectManifest, ProjectSummary, TabItem,
    TabViewState, WorkspaceSummary,
};
pub use render::{
    apply_blur_region, apply_light_and_color_buffer, apply_light_and_color_linear,
    apply_light_and_color_linear_buffer, apply_light_and_color_srgb, apply_quarter_turns,
    blur_region_mask_alpha, blur_sigma_for_intensity, compare_image_buffers,
    composite_placed_image, compute_safe_crop_transform, compute_wb_gains, linear_to_srgb,
    render_decoded_image, render_decoded_image_cancellable, render_linear_image,
    resample_crop_and_straighten, rounded_rect_sdf, safe_crop_bounds, sha256_hex, srgb_to_linear,
    FileOverlayAssetProvider, ImageParityMetrics, LightColorUniforms, MemoryOverlayAssetProvider,
    OverlayAssetProvider, OverlayImage, RenderOptions, RenderedImage, ResampleFilter,
    SafeCropTransform,
};
pub use worker::{
    DecodeEvent, DecodeJobStatus, DecodePriority, DecodeQueueStats, DecodeRequest, DecodeWorker,
};

/// Current schema version for serialized editable projects.
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

/// Returns the semantic version of `photo-core`.
pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
