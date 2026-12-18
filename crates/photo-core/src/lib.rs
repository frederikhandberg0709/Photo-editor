pub mod cache;
pub mod controller;
pub mod decoder;
pub mod detection;
pub mod edit;
pub mod error;
pub mod export;
pub mod jobs;
pub mod metadata;
pub mod model;
pub mod package;
pub mod render;
pub mod scan;
pub mod store;
pub mod worker;

pub use cache::{
    CacheConfig, CacheKey, CacheStats, CachedImageInfo, ImageCache, ImageTier,
    DEFAULT_DISK_CACHE_BUDGET_BYTES, DEFAULT_MEMORY_CACHE_BUDGET_BYTES,
    DEFAULT_PROXY_JPEG_QUALITY, DEFAULT_PROXY_LONG_EDGE_PX, DEFAULT_THUMBNAIL_JPEG_QUALITY,
    DEFAULT_THUMBNAIL_LONG_EDGE_PX,
};
pub use controller::{
    default_newsroom_presets, import_project_asset_file, merge_export_presets,
    render_source_photo_file, render_source_photo_file_cancellable, AppController,
    ControllerRevisions, DetectionProxyResolution, ProjectCoverLookup,
};
pub use decoder::{
    DecodeMode, DecodeOptions, DecodedImage, DecodedLinearImage, DefaultImageDecoder, ImageDecoder,
    PixelFormat,
};
pub use detection::{
    pad_source_rect, project_detection_rect, project_source_detection_to_canvas,
    sanitize_detection_rect, BatchBlurOptions, BatchBlurResult, DetectedObjectInput,
    DetectionCache, DetectionProxyInput, DetectionRunReport, DetectorCacheEntry,
    DetectorSignature, ObjectDetectorProvider, ProjectedDetection, DETECTION_PADDING_MAX,
    DETECTION_PADDING_MIN, MIN_DETECTION_BOX_SIZE,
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
pub use error::{is_disk_full_io_error, CoreError};
pub use jobs::{
    stage_photo_imports, ImportCommitFn, ImportEngine, ImportEvent, ImportEventKind,
    ImportItemOutcome, ImportJobSummary, ImportPreparation, PackageEngine, PackageEvent,
    PackageImportCommitFn, PackageJobKind, PackageJobOutcome, PackageJobSummary,
};
pub use export::{
    build_export_jpeg, export_file_stem, export_photo_jpeg, export_software_name,
    read_jpeg_metadata, write_export_atomically, AtomicWriteOutcome, EmbeddedJpegMetadata,
    EncodedExport, ExportEngine, ExportEvent, ExportEventKind, ExportItemResult, ExportItemStatus,
    ExportJobSummary, ExportOutcome, ExportSettings, ExportSource, ExportedFile, ProtectedPaths,
    EXPORT_FILE_EXTENSION, EXPORT_PARTIAL_SUFFIX,
};
pub use metadata::{read_capture_exif_from_bytes, read_capture_exif_from_file, CaptureExif};
pub use model::{
    AspectRatioLock, BlurRegionLayer, BlurShape, BrushPoint, CatalogCounts, CropAndStraighten, DetectedObject,
    DetectedObjectKind, EditTool, ExportCollisionPolicy, ExportPreset, ImportFailure, ImportMode,
    ImportReport, IptcMetadata, IptcMetadataPatch, Layer, LayerKind, LightAndColor, NormalizedRect, PhotoAdjustments, PhotoFilter,
    PhotoFormat, PhotoItem, PlacedImageLayer, ProjectManifest, ProjectSummary, TabItem,
    TabViewState, WorkspaceSummary, EXPORT_MAX_LONG_EDGE_PX, EXPORT_MIN_LONG_EDGE_PX,
    EXPORT_PRESET_NAME_MAX_BYTES, IPTC_CAPTION_MAX_BYTES, IPTC_FIELD_MAX_BYTES,
    IPTC_KEYWORD_MAX_BYTES, IPTC_MAX_KEYWORDS,
};
pub use package::{
    import_project_package_into_store, inspect_project_package, write_project_package,
    PackageExportInputs, PackageExportOptions, PackageExportReport, PackageFileIntegrity,
    PackageFormat, PackageImportConflictPolicy, PackageImportOptions, PackageImportReport,
    PackageInspectionReport, PackageIntegrityIssue, PackageIntegrityPolicy, PackageIssueKind,
    PortableProjectManifest, SourceStagingMode, PACKAGE_DIR_EXTENSION, PACKAGE_FORMAT_VERSION,
    PACKAGE_MANIFEST_FILE, PACKAGE_MAX_ENTRY_COUNT, PACKAGE_MAX_MANIFEST_BYTES,
    PACKAGE_ZIP_EXTENSION,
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
pub use scan::{
    classify_import_files, scan_import_candidates, ImportCandidate, ImportScanOptions,
    ImportScanReport, IMPORT_SCAN_DEFAULT_MAX_DEPTH, IMPORT_SCAN_MAX_CANDIDATES,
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
