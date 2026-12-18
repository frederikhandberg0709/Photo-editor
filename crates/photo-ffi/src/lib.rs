use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use photo_core::{
    compare_image_buffers as core_compare_image_buffers,
    compute_safe_crop_transform as core_compute_safe_crop_transform, import_project_asset_file,
    render_source_photo_file, stage_photo_imports, AppController, AspectRatioLock,
    BatchBlurOptions, BatchBlurResult, BeforeAfterSnapshot, BlurRegionLayer, CacheConfig,
    CacheStats, CachedImageInfo, CaptureExif, CatalogCounts, ControllerRevisions, CoreError,
    CropAndStraighten, DecodeEvent, DecodeJobStatus, DecodeMode, DecodeOptions, DecodePriority,
    DecodeQueueStats, DecodeRequest, DecodeWorker, DecodedImage, DefaultImageDecoder,
    DetectedObject, DetectedObjectInput, DetectedObjectKind, DetectionCache, DetectionProxyInput,
    DetectionRunReport, DetectorSignature, EditTool, EmbeddedJpegMetadata, ExportCollisionPolicy,
    ExportEngine, ExportEvent, ExportEventKind, ExportItemResult, ExportItemStatus,
    ExportJobSummary, ExportOutcome, ExportPreset, ExportedFile, GestureUpdate, HistoryState,
    ImageCache, ImageDecoder, ImageParityMetrics, ImageTier, ImportCandidate, ImportEngine,
    ImportEvent, ImportScanOptions, ImportScanReport,
    ImportEventKind, ImportFailure, ImportItemOutcome, ImportJobSummary, ImportMode, ImportReport,
    IptcMetadata, IptcMetadataPatch, Layer, LayerKind, LightAndColor, NormalizedRect,
    PackageEngine, PackageEvent, PackageExportOptions, PackageExportReport, PackageFormat,
    PackageImportConflictPolicy, PackageImportOptions, PackageImportReport,
    PackageInspectionReport, PackageIntegrityIssue, PackageIntegrityPolicy, PackageIssueKind,
    PackageJobKind, PackageJobOutcome, PackageJobSummary, PhotoAdjustments, PhotoEditGraph,
    PhotoFilter, PhotoFormat, PhotoItem, PixelFormat, PlacedImageLayer, ProjectSummary,
    ProjectedDetection, RenderOptions, RenderedImage, ResampleFilter, ResizeAnchor,
    SafeCropTransform, SourceStagingMode, TabItem, TabViewState, WorkspaceSummary,
};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PhotoFfiError {
    #[error("I/O error: {detail}")]
    Io { detail: String },
    #[error("Disk full or storage quota exceeded: {detail}")]
    DiskFull { detail: String },
    #[error("Permission denied: {detail}")]
    PermissionDenied { detail: String },
    #[error("Missing source file: {path}")]
    MissingSourceFile { path: String },
    #[error("Missing overlay asset: {path}")]
    MissingOverlayAsset { path: String },
    #[error("Unsupported camera RAW format: {detail}")]
    UnsupportedRaw { detail: String },
    #[error("Invalid export preset: {detail}")]
    InvalidPreset { detail: String },
    #[error("Corrupt or invalid serialized data: {detail}")]
    Serialization { detail: String },
    #[error("Invalid argument: {detail}")]
    InvalidArgument { detail: String },
    #[error("Not found: {detail}")]
    NotFound { detail: String },
    #[error("No active project is currently open")]
    NoActiveProject,
    #[error("Unsupported project schema version {found} (supported: {supported})")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    #[error("Image decode error: {detail}")]
    Decode { detail: String },
    #[error("Corrupt or invalid project package: {detail}")]
    CorruptPackage { detail: String },
    #[error("Integrity error: {detail}")]
    IntegrityError { detail: String },
    #[error("Operation cancelled")]
    Cancelled,
    #[error("Internal error: {detail}")]
    Internal { detail: String },
}

impl From<CoreError> for PhotoFfiError {
    fn from(value: CoreError) -> Self {
        match value {
            CoreError::Io(err) => Self::Io {
                detail: err.to_string(),
            },
            CoreError::DiskFull(detail) => Self::DiskFull { detail },
            CoreError::PermissionDenied(detail) => Self::PermissionDenied { detail },
            CoreError::MissingSourceFile { path } => Self::MissingSourceFile { path },
            CoreError::MissingOverlayAsset { path } => Self::MissingOverlayAsset { path },
            CoreError::UnsupportedRaw(detail) => Self::UnsupportedRaw { detail },
            CoreError::InvalidPreset(detail) => Self::InvalidPreset { detail },
            CoreError::Serialization(detail) => Self::Serialization { detail },
            CoreError::InvalidArgument(detail) => Self::InvalidArgument { detail },
            CoreError::NotFound(detail) => Self::NotFound { detail },
            CoreError::NoActiveProject => Self::NoActiveProject,
            CoreError::UnsupportedSchemaVersion { found, supported } => {
                Self::UnsupportedSchemaVersion { found, supported }
            }
            CoreError::Decode(detail) => Self::Decode { detail },
            CoreError::InvalidPackage(detail) => Self::CorruptPackage { detail },
            CoreError::IntegrityError(detail) => Self::IntegrityError { detail },
            CoreError::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ControllerRevisionsDto {
    pub projects: u64,
    pub catalog: u64,
    pub tabs: u64,
    pub active_photo: u64,
    pub export_presets: u64,
}

impl From<ControllerRevisions> for ControllerRevisionsDto {
    fn from(value: ControllerRevisions) -> Self {
        Self {
            projects: value.projects,
            catalog: value.catalog,
            tabs: value.tabs,
            active_photo: value.active_photo,
            export_presets: value.export_presets,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceSummaryDto {
    pub core_version: String,
    pub schema_version: u32,
    pub data_dir: String,
    pub project_count: u32,
    pub active_project_id: Option<String>,
    pub open_tab_count: u32,
}

impl From<WorkspaceSummary> for WorkspaceSummaryDto {
    fn from(value: WorkspaceSummary) -> Self {
        Self {
            core_version: value.core_version,
            schema_version: value.schema_version,
            data_dir: value.data_dir,
            project_count: value.project_count,
            active_project_id: value.active_project_id,
            open_tab_count: value.open_tab_count,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportPresetDto {
    pub id: String,
    pub name: String,
    /// Target max long edge in pixels (`0` = full cropped resolution).
    pub max_long_edge_px: u32,
    pub jpeg_quality: u8,
    pub embed_iptc: bool,
    pub allow_upscale: bool,
    pub preserve_camera_exif: bool,
    pub is_builtin: bool,
}

impl From<&ExportPreset> for ExportPresetDto {
    fn from(value: &ExportPreset) -> Self {
        Self {
            id: value.id.clone(),
            name: value.name.clone(),
            max_long_edge_px: value.max_long_edge_px,
            jpeg_quality: value.jpeg_quality,
            embed_iptc: value.embed_iptc,
            allow_upscale: value.allow_upscale,
            preserve_camera_exif: value.preserve_camera_exif,
            is_builtin: value.is_builtin,
        }
    }
}

impl From<ExportPreset> for ExportPresetDto {
    fn from(value: ExportPreset) -> Self {
        (&value).into()
    }
}

impl From<ExportPresetDto> for ExportPreset {
    fn from(value: ExportPresetDto) -> Self {
        Self {
            id: value.id,
            name: value.name,
            max_long_edge_px: value.max_long_edge_px,
            jpeg_quality: value.jpeg_quality,
            embed_iptc: value.embed_iptc,
            allow_upscale: value.allow_upscale,
            preserve_camera_exif: value.preserve_camera_exif,
            is_builtin: value.is_builtin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProjectSummaryDto {
    pub id: String,
    pub name: String,
    pub photo_count: u32,
    pub select_count: u32,
    pub created_unix_secs: i64,
    pub last_edited_unix_secs: i64,
    pub cover_photo_id: Option<String>,
}

impl From<ProjectSummary> for ProjectSummaryDto {
    fn from(value: ProjectSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            photo_count: value.photo_count,
            select_count: value.select_count,
            created_unix_secs: value.created_unix_secs,
            last_edited_unix_secs: value.last_edited_unix_secs,
            cover_photo_id: value.cover_photo_id,
        }
    }
}

impl From<&ProjectSummary> for ProjectSummaryDto {
    fn from(value: &ProjectSummary) -> Self {
        value.clone().into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PhotoFormatDto {
    Jpeg,
    Raw,
}

impl From<PhotoFormat> for PhotoFormatDto {
    fn from(value: PhotoFormat) -> Self {
        match value {
            PhotoFormat::Jpeg => Self::Jpeg,
            PhotoFormat::Raw => Self::Raw,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PhotoFilterDto {
    All,
    Selects,
    Completed,
}

impl From<PhotoFilterDto> for PhotoFilter {
    fn from(value: PhotoFilterDto) -> Self {
        match value {
            PhotoFilterDto::All => Self::All,
            PhotoFilterDto::Selects => Self::Selects,
            PhotoFilterDto::Completed => Self::Completed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ImportModeDto {
    ReferenceInPlace,
    CopyToProject,
}

impl From<ImportModeDto> for ImportMode {
    fn from(value: ImportModeDto) -> Self {
        match value {
            ImportModeDto::ReferenceInPlace => Self::ReferenceInPlace,
            ImportModeDto::CopyToProject => Self::CopyToProject,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IptcMetadataDto {
    pub caption: String,
    pub byline: String,
    pub credit: String,
    pub headline: String,
    pub city: String,
    pub country: String,
    pub keywords: Vec<String>,
}

impl From<IptcMetadata> for IptcMetadataDto {
    fn from(value: IptcMetadata) -> Self {
        Self {
            caption: value.caption,
            byline: value.byline,
            credit: value.credit,
            headline: value.headline,
            city: value.city,
            country: value.country,
            keywords: value.keywords,
        }
    }
}

impl From<IptcMetadataDto> for IptcMetadata {
    fn from(value: IptcMetadataDto) -> Self {
        Self {
            caption: value.caption,
            byline: value.byline,
            credit: value.credit,
            headline: value.headline,
            city: value.city,
            country: value.country,
            keywords: value.keywords,
        }
    }
}

/// Batch IPTC update: `None` leaves a field untouched, `Some("")` clears it.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct IptcMetadataPatchDto {
    pub caption: Option<String>,
    pub byline: Option<String>,
    pub credit: Option<String>,
    pub headline: Option<String>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub keywords: Option<Vec<String>>,
    pub append_keywords: bool,
}

impl From<IptcMetadataPatchDto> for IptcMetadataPatch {
    fn from(value: IptcMetadataPatchDto) -> Self {
        Self {
            caption: value.caption,
            byline: value.byline,
            credit: value.credit,
            headline: value.headline,
            city: value.city,
            country: value.country,
            keywords: value.keywords,
            append_keywords: value.append_keywords,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhotoItemDto {
    pub id: String,
    pub file_name: String,
    pub source_path: String,
    pub is_managed_copy: bool,
    pub format: PhotoFormatDto,
    pub width: u32,
    pub height: u32,
    pub exif_orientation: u8,
    pub file_size_bytes: u64,
    pub content_hash: String,
    pub captured_unix_secs: Option<i64>,
    pub imported_unix_secs: i64,
    pub is_flagged: bool,
    pub is_missing: bool,
    pub has_edits: bool,
    pub metadata: IptcMetadataDto,
    /// Completed workflow flag (set by the user when editing is finished).
    pub is_edit_completed: bool,
    /// When the photo was last exported (Unix seconds), if ever.
    pub exported_unix_secs: Option<i64>,
    /// `true` while the last export still matches the current edits and IPTC metadata.
    pub is_export_current: bool,
}

impl From<PhotoItem> for PhotoItemDto {
    fn from(value: PhotoItem) -> Self {
        Self {
            id: value.id,
            file_name: value.file_name,
            source_path: value.source_path,
            is_managed_copy: value.is_managed_copy,
            format: value.format.into(),
            width: value.width,
            height: value.height,
            exif_orientation: value.exif_orientation,
            file_size_bytes: value.file_size_bytes,
            content_hash: value.content_hash,
            captured_unix_secs: value.captured_unix_secs,
            imported_unix_secs: value.imported_unix_secs,
            is_flagged: value.is_flagged,
            is_missing: value.is_missing,
            has_edits: value.has_edits,
            metadata: value.metadata.into(),
            is_edit_completed: value.is_edit_completed,
            exported_unix_secs: value.exported_unix_secs,
            is_export_current: value.is_export_current,
        }
    }
}

impl From<&PhotoItem> for PhotoItemDto {
    fn from(value: &PhotoItem) -> Self {
        value.clone().into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImportFailureDto {
    pub path: String,
    pub reason: String,
}

impl From<ImportFailure> for ImportFailureDto {
    fn from(value: ImportFailure) -> Self {
        Self {
            path: value.path,
            reason: value.reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImportReportDto {
    pub imported: Vec<PhotoItemDto>,
    pub skipped_duplicates: Vec<String>,
    pub skipped_unsupported: Vec<String>,
    pub failed: Vec<ImportFailureDto>,
}

impl From<ImportReport> for ImportReportDto {
    fn from(value: ImportReport) -> Self {
        Self {
            imported: value.imported.into_iter().map(Into::into).collect(),
            skipped_duplicates: value.skipped_duplicates,
            skipped_unsupported: value.skipped_unsupported,
            failed: value.failed.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CatalogCountsDto {
    pub total: u32,
    pub selects: u32,
    pub completed: u32,
    pub missing: u32,
}

impl From<CatalogCounts> for CatalogCountsDto {
    fn from(value: CatalogCounts) -> Self {
        Self {
            total: value.total,
            selects: value.selects,
            completed: value.completed,
            missing: value.missing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EditToolDto {
    LightAndColor,
    CropAndStraighten,
    Blur,
    PlacedImage,
    AiDetect,
    CaptionAndCredits,
}

impl From<EditTool> for EditToolDto {
    fn from(value: EditTool) -> Self {
        match value {
            EditTool::LightAndColor => Self::LightAndColor,
            EditTool::CropAndStraighten => Self::CropAndStraighten,
            EditTool::Blur => Self::Blur,
            EditTool::PlacedImage => Self::PlacedImage,
            EditTool::AiDetect => Self::AiDetect,
            EditTool::CaptionAndCredits => Self::CaptionAndCredits,
        }
    }
}

impl From<EditToolDto> for EditTool {
    fn from(value: EditToolDto) -> Self {
        match value {
            EditToolDto::LightAndColor => Self::LightAndColor,
            EditToolDto::CropAndStraighten => Self::CropAndStraighten,
            EditToolDto::Blur => Self::Blur,
            EditToolDto::PlacedImage => Self::PlacedImage,
            EditToolDto::AiDetect => Self::AiDetect,
            EditToolDto::CaptionAndCredits => Self::CaptionAndCredits,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TabViewStateDto {
    pub active_tool: EditToolDto,
    pub zoom_scale: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub selected_layer_id: Option<String>,
}

impl From<TabViewState> for TabViewStateDto {
    fn from(value: TabViewState) -> Self {
        Self {
            active_tool: value.active_tool.into(),
            zoom_scale: value.zoom_scale,
            pan_x: value.pan_x,
            pan_y: value.pan_y,
            selected_layer_id: value.selected_layer_id,
        }
    }
}

impl From<TabViewStateDto> for TabViewState {
    fn from(value: TabViewStateDto) -> Self {
        Self {
            active_tool: value.active_tool.into(),
            zoom_scale: value.zoom_scale,
            pan_x: value.pan_x,
            pan_y: value.pan_y,
            selected_layer_id: value.selected_layer_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TabItemDto {
    pub id: String,
    pub photo_id: String,
    pub title: String,
    pub is_flagged: bool,
    pub is_dirty: bool,
    pub view_state: TabViewStateDto,
}

impl From<TabItem> for TabItemDto {
    fn from(value: TabItem) -> Self {
        Self {
            id: value.id,
            photo_id: value.photo_id,
            title: value.title,
            is_flagged: value.is_flagged,
            is_dirty: value.is_dirty,
            view_state: value.view_state.into(),
        }
    }
}

impl From<&TabItem> for TabItemDto {
    fn from(value: &TabItem) -> Self {
        value.clone().into()
    }
}

// -----------------------------------------------------------------------------
// Milestone 2: Non-destructive edit graph, layer stack & undo/redo DTOs
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct NormalizedRectDto {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl From<NormalizedRect> for NormalizedRectDto {
    fn from(value: NormalizedRect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

impl From<NormalizedRectDto> for NormalizedRect {
    fn from(value: NormalizedRectDto) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum AspectRatioLockDto {
    Original,
    Square,
    Ratio3x2,
    Ratio4x3,
    Ratio16x9,
    Ratio4x5,
    Ratio9x16,
    Custom { width: f32, height: f32 },
}

impl From<AspectRatioLock> for AspectRatioLockDto {
    fn from(value: AspectRatioLock) -> Self {
        match value {
            AspectRatioLock::Original => Self::Original,
            AspectRatioLock::Square => Self::Square,
            AspectRatioLock::Ratio3x2 => Self::Ratio3x2,
            AspectRatioLock::Ratio4x3 => Self::Ratio4x3,
            AspectRatioLock::Ratio16x9 => Self::Ratio16x9,
            AspectRatioLock::Ratio4x5 => Self::Ratio4x5,
            AspectRatioLock::Ratio9x16 => Self::Ratio9x16,
            AspectRatioLock::Custom { width, height } => Self::Custom { width, height },
        }
    }
}

impl From<AspectRatioLockDto> for AspectRatioLock {
    fn from(value: AspectRatioLockDto) -> Self {
        match value {
            AspectRatioLockDto::Original => Self::Original,
            AspectRatioLockDto::Square => Self::Square,
            AspectRatioLockDto::Ratio3x2 => Self::Ratio3x2,
            AspectRatioLockDto::Ratio4x3 => Self::Ratio4x3,
            AspectRatioLockDto::Ratio16x9 => Self::Ratio16x9,
            AspectRatioLockDto::Ratio4x5 => Self::Ratio4x5,
            AspectRatioLockDto::Ratio9x16 => Self::Ratio9x16,
            AspectRatioLockDto::Custom { width, height } => Self::Custom { width, height },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct CropAndStraightenDto {
    pub crop: NormalizedRectDto,
    pub straighten_deg: f32,
    pub quarter_turns: u8,
    pub aspect_ratio_lock: Option<AspectRatioLockDto>,
}

impl From<CropAndStraighten> for CropAndStraightenDto {
    fn from(value: CropAndStraighten) -> Self {
        Self {
            crop: value.crop.into(),
            straighten_deg: value.straighten_deg,
            quarter_turns: value.quarter_turns,
            aspect_ratio_lock: value.aspect_ratio_lock.map(Into::into),
        }
    }
}

impl From<CropAndStraightenDto> for CropAndStraighten {
    fn from(value: CropAndStraightenDto) -> Self {
        Self {
            crop: value.crop.into(),
            straighten_deg: value.straighten_deg,
            quarter_turns: value.quarter_turns,
            aspect_ratio_lock: value.aspect_ratio_lock.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LightAndColorDto {
    pub exposure_ev: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub temperature: f32,
    pub tint: f32,
}

impl From<LightAndColor> for LightAndColorDto {
    fn from(value: LightAndColor) -> Self {
        Self {
            exposure_ev: value.exposure_ev,
            contrast: value.contrast,
            highlights: value.highlights,
            shadows: value.shadows,
            temperature: value.temperature,
            tint: value.tint,
        }
    }
}

impl From<LightAndColorDto> for LightAndColor {
    fn from(value: LightAndColorDto) -> Self {
        Self {
            exposure_ev: value.exposure_ev,
            contrast: value.contrast,
            highlights: value.highlights,
            shadows: value.shadows,
            temperature: value.temperature,
            tint: value.tint,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct PhotoAdjustmentsDto {
    pub geometry: CropAndStraightenDto,
    pub light_and_color: LightAndColorDto,
}

impl From<PhotoAdjustments> for PhotoAdjustmentsDto {
    fn from(value: PhotoAdjustments) -> Self {
        Self {
            geometry: value.geometry.into(),
            light_and_color: value.light_and_color.into(),
        }
    }
}

impl From<PhotoAdjustmentsDto> for PhotoAdjustments {
    fn from(value: PhotoAdjustmentsDto) -> Self {
        Self {
            geometry: value.geometry.into(),
            light_and_color: value.light_and_color.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BrushPointDto {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Default, Clone, PartialEq, uniffi::Enum)]
pub enum BlurShapeDto {
    #[default]
    Rectangle,
    Circle,
    Ellipse,
    Brush { points: Vec<BrushPointDto>, diameter: f32 },
}

impl From<BlurShapeDto> for photo_core::BlurShape {
    fn from(value: BlurShapeDto) -> Self {
        match value {
            BlurShapeDto::Rectangle => Self::Rectangle,
            BlurShapeDto::Circle => Self::Circle,
            BlurShapeDto::Ellipse => Self::Ellipse,
            BlurShapeDto::Brush { points, diameter } => Self::Brush {
                points: points.into_iter().map(|p| photo_core::BrushPoint { x: p.x, y: p.y }).collect(),
                diameter,
            },
        }
    }
}

impl From<photo_core::BlurShape> for BlurShapeDto {
    fn from(value: photo_core::BlurShape) -> Self {
        match value {
            photo_core::BlurShape::Rectangle => Self::Rectangle,
            photo_core::BlurShape::Circle => Self::Circle,
            photo_core::BlurShape::Ellipse => Self::Ellipse,
            photo_core::BlurShape::Brush { points, diameter } => Self::Brush {
                points: points.into_iter().map(|p| BrushPointDto { x: p.x, y: p.y }).collect(),
                diameter,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BlurRegionLayerDto {
    pub shape: BlurShapeDto,
    pub bounds: NormalizedRectDto,
    pub border_radius: f32,
    pub intensity: f32,
    pub rotation_deg: f32,
    pub source_detection_id: Option<String>,
    #[uniffi(default = false)]
    pub pixelated: bool,
}

impl From<BlurRegionLayer> for BlurRegionLayerDto {
    fn from(value: BlurRegionLayer) -> Self {
        Self {
            bounds: value.bounds.into(),
            border_radius: value.border_radius,
            intensity: value.intensity,
            rotation_deg: value.rotation_deg,
            shape: value.shape.into(),
            pixelated: value.pixelated,
            source_detection_id: value.source_detection_id,
        }
    }
}

impl From<BlurRegionLayerDto> for BlurRegionLayer {
    fn from(value: BlurRegionLayerDto) -> Self {
        Self {
            bounds: value.bounds.into(),
            border_radius: value.border_radius,
            intensity: value.intensity,
            rotation_deg: value.rotation_deg,
            shape: value.shape.into(),
            pixelated: value.pixelated,
            source_detection_id: value.source_detection_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlacedImageLayerDto {
    pub asset_path: String,
    pub bounds: NormalizedRectDto,
    pub rotation_deg: f32,
    pub opacity: f32,
    pub aspect_locked: bool,
}

impl From<PlacedImageLayer> for PlacedImageLayerDto {
    fn from(value: PlacedImageLayer) -> Self {
        Self {
            asset_path: value.asset_path,
            bounds: value.bounds.into(),
            rotation_deg: value.rotation_deg,
            opacity: value.opacity,
            aspect_locked: value.aspect_locked,
        }
    }
}

impl From<PlacedImageLayerDto> for PlacedImageLayer {
    fn from(value: PlacedImageLayerDto) -> Self {
        Self {
            asset_path: value.asset_path,
            bounds: value.bounds.into(),
            rotation_deg: value.rotation_deg,
            opacity: value.opacity,
            aspect_locked: value.aspect_locked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum LayerKindDto {
    SourcePhoto { adjustments: PhotoAdjustmentsDto },
    BlurRegion { blur: BlurRegionLayerDto },
    PlacedImage { placed: PlacedImageLayerDto },
}

impl From<LayerKind> for LayerKindDto {
    fn from(value: LayerKind) -> Self {
        match value {
            LayerKind::SourcePhoto(adjustments) => Self::SourcePhoto {
                adjustments: adjustments.into(),
            },
            LayerKind::BlurRegion(blur) => Self::BlurRegion { blur: blur.into() },
            LayerKind::PlacedImage(placed) => Self::PlacedImage {
                placed: placed.into(),
            },
        }
    }
}

impl From<LayerKindDto> for LayerKind {
    fn from(value: LayerKindDto) -> Self {
        match value {
            LayerKindDto::SourcePhoto { adjustments } => Self::SourcePhoto(adjustments.into()),
            LayerKindDto::BlurRegion { blur } => Self::BlurRegion(blur.into()),
            LayerKindDto::PlacedImage { placed } => Self::PlacedImage(placed.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct LayerDto {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub kind: LayerKindDto,
}

impl From<Layer> for LayerDto {
    fn from(value: Layer) -> Self {
        Self {
            id: value.id,
            name: value.name,
            visible: value.visible,
            kind: value.kind.into(),
        }
    }
}

impl From<LayerDto> for Layer {
    fn from(value: LayerDto) -> Self {
        Self {
            id: value.id,
            name: value.name,
            visible: value.visible,
            kind: value.kind.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PhotoEditGraphDto {
    pub schema_version: u32,
    pub layers: Vec<LayerDto>,
}

impl From<PhotoEditGraph> for PhotoEditGraphDto {
    fn from(value: PhotoEditGraph) -> Self {
        Self {
            schema_version: value.schema_version,
            layers: value.layers.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<PhotoEditGraphDto> for PhotoEditGraph {
    fn from(value: PhotoEditGraphDto) -> Self {
        Self {
            schema_version: value.schema_version,
            layers: value.layers.into_iter().map(Into::into).collect(),
        }
        .sanitized()
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BeforeAfterSnapshotDto {
    pub photo_id: String,
    pub before: PhotoEditGraphDto,
    pub after: PhotoEditGraphDto,
    pub has_edits: bool,
}

impl From<BeforeAfterSnapshot> for BeforeAfterSnapshotDto {
    fn from(value: BeforeAfterSnapshot) -> Self {
        Self {
            photo_id: value.photo_id,
            before: value.before.into(),
            after: value.after.into(),
            has_edits: value.has_edits,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ResizeAnchorDto {
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Top,
    Bottom,
    Left,
    Right,
}

impl From<ResizeAnchorDto> for ResizeAnchor {
    fn from(value: ResizeAnchorDto) -> Self {
        match value {
            ResizeAnchorDto::Center => Self::Center,
            ResizeAnchorDto::TopLeft => Self::TopLeft,
            ResizeAnchorDto::TopRight => Self::TopRight,
            ResizeAnchorDto::BottomLeft => Self::BottomLeft,
            ResizeAnchorDto::BottomRight => Self::BottomRight,
            ResizeAnchorDto::Top => Self::Top,
            ResizeAnchorDto::Bottom => Self::Bottom,
            ResizeAnchorDto::Left => Self::Left,
            ResizeAnchorDto::Right => Self::Right,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryStateDto {
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_count: u32,
    pub redo_count: u32,
    pub next_undo_label: Option<String>,
    pub next_redo_label: Option<String>,
    pub has_active_gesture: bool,
}

impl From<HistoryState> for HistoryStateDto {
    fn from(value: HistoryState) -> Self {
        Self {
            can_undo: value.can_undo,
            can_redo: value.can_redo,
            undo_count: value.undo_count,
            redo_count: value.redo_count,
            next_undo_label: value.next_undo_label,
            next_redo_label: value.next_redo_label,
            has_active_gesture: value.has_active_gesture,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum GestureUpdateDto {
    LightAndColor {
        light_and_color: LightAndColorDto,
    },
    CropAndStraighten {
        geometry: CropAndStraightenDto,
    },
    SourceAdjustments {
        adjustments: PhotoAdjustmentsDto,
    },
    BlurRegion {
        layer_id: String,
        blur: BlurRegionLayerDto,
    },
    PlacedImage {
        layer_id: String,
        placed: PlacedImageLayerDto,
    },
    MoveLayer {
        layer_id: String,
        delta_x: f32,
        delta_y: f32,
    },
    ResizeLayer {
        layer_id: String,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchorDto,
    },
}

impl From<GestureUpdateDto> for GestureUpdate {
    fn from(value: GestureUpdateDto) -> Self {
        match value {
            GestureUpdateDto::LightAndColor { light_and_color } => {
                Self::LightAndColor(light_and_color.into())
            }
            GestureUpdateDto::CropAndStraighten { geometry } => {
                Self::CropAndStraighten(geometry.into())
            }
            GestureUpdateDto::SourceAdjustments { adjustments } => {
                Self::SourceAdjustments(adjustments.into())
            }
            GestureUpdateDto::BlurRegion { layer_id, blur } => Self::BlurRegion {
                layer_id,
                blur: blur.into(),
            },
            GestureUpdateDto::PlacedImage { layer_id, placed } => Self::PlacedImage {
                layer_id,
                placed: placed.into(),
            },
            GestureUpdateDto::MoveLayer {
                layer_id,
                delta_x,
                delta_y,
            } => Self::MoveLayer {
                layer_id,
                delta_x,
                delta_y,
            },
            GestureUpdateDto::ResizeLayer {
                layer_id,
                target_width,
                target_height,
                anchor,
            } => Self::ResizeLayer {
                layer_id,
                target_width,
                target_height,
                anchor: anchor.into(),
            },
        }
    }
}

/// Returns the semantic version of the shared Rust `photo-core` engine.
#[uniffi::export]
pub fn photo_core_version() -> String {
    photo_core::core_version().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PixelFormatDto {
    Rgb8,
    Rgba8,
}

impl From<PixelFormatDto> for PixelFormat {
    fn from(value: PixelFormatDto) -> Self {
        match value {
            PixelFormatDto::Rgb8 => Self::Rgb8,
            PixelFormatDto::Rgba8 => Self::Rgba8,
        }
    }
}

impl From<PixelFormat> for PixelFormatDto {
    fn from(value: PixelFormat) -> Self {
        match value {
            PixelFormat::Rgb8 => Self::Rgb8,
            PixelFormat::Rgba8 => Self::Rgba8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DecodeModeDto {
    FastPreview,
    FullQuality,
}

impl From<DecodeModeDto> for DecodeMode {
    fn from(value: DecodeModeDto) -> Self {
        match value {
            DecodeModeDto::FastPreview => Self::FastPreview,
            DecodeModeDto::FullQuality => Self::FullQuality,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ImageTierDto {
    Thumbnail,
    Proxy,
}

impl From<ImageTierDto> for ImageTier {
    fn from(value: ImageTierDto) -> Self {
        match value {
            ImageTierDto::Thumbnail => Self::Thumbnail,
            ImageTierDto::Proxy => Self::Proxy,
        }
    }
}

impl From<ImageTier> for ImageTierDto {
    fn from(value: ImageTier) -> Self {
        match value {
            ImageTier::Thumbnail => Self::Thumbnail,
            ImageTier::Proxy => Self::Proxy,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DecodePriorityDto {
    Low,
    Prefetch,
    Visible,
    Immediate,
}

impl From<DecodePriorityDto> for DecodePriority {
    fn from(value: DecodePriorityDto) -> Self {
        match value {
            DecodePriorityDto::Low => Self::Low,
            DecodePriorityDto::Prefetch => Self::Prefetch,
            DecodePriorityDto::Visible => Self::Visible,
            DecodePriorityDto::Immediate => Self::Immediate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CacheConfigDto {
    pub thumbnail_long_edge_px: u32,
    pub proxy_long_edge_px: u32,
    pub thumbnail_jpeg_quality: u8,
    pub proxy_jpeg_quality: u8,
    pub memory_budget_bytes: u64,
    pub disk_budget_bytes: u64,
}

impl From<CacheConfig> for CacheConfigDto {
    fn from(value: CacheConfig) -> Self {
        Self {
            thumbnail_long_edge_px: value.thumbnail_long_edge_px,
            proxy_long_edge_px: value.proxy_long_edge_px,
            thumbnail_jpeg_quality: value.thumbnail_jpeg_quality,
            proxy_jpeg_quality: value.proxy_jpeg_quality,
            memory_budget_bytes: value.memory_budget_bytes,
            disk_budget_bytes: value.disk_budget_bytes,
        }
    }
}

impl From<CacheConfigDto> for CacheConfig {
    fn from(value: CacheConfigDto) -> Self {
        Self {
            thumbnail_long_edge_px: value.thumbnail_long_edge_px,
            proxy_long_edge_px: value.proxy_long_edge_px,
            thumbnail_jpeg_quality: value.thumbnail_jpeg_quality,
            proxy_jpeg_quality: value.proxy_jpeg_quality,
            memory_budget_bytes: value.memory_budget_bytes,
            disk_budget_bytes: value.disk_budget_bytes,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CacheStatsDto {
    pub memory_bytes: u64,
    pub memory_budget_bytes: u64,
    pub memory_entries: u32,
    pub disk_bytes: u64,
    pub disk_budget_bytes: u64,
    pub disk_entries: u32,
    pub memory_hits: u64,
    pub disk_hits: u64,
    pub misses: u64,
    pub memory_evictions: u64,
    pub disk_evictions: u64,
}

impl From<CacheStats> for CacheStatsDto {
    fn from(value: CacheStats) -> Self {
        Self {
            memory_bytes: value.memory_bytes,
            memory_budget_bytes: value.memory_budget_bytes,
            memory_entries: value.memory_entries,
            disk_bytes: value.disk_bytes,
            disk_budget_bytes: value.disk_budget_bytes,
            disk_entries: value.disk_entries,
            memory_hits: value.memory_hits,
            disk_hits: value.disk_hits,
            misses: value.misses,
            memory_evictions: value.memory_evictions,
            disk_evictions: value.disk_evictions,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CachedImageInfoDto {
    pub content_hash: String,
    pub tier: ImageTierDto,
    pub disk_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub exif_orientation: u8,
    pub from_memory_cache: bool,
    pub from_disk_cache: bool,
    pub used_embedded_preview: bool,
}

impl From<CachedImageInfo> for CachedImageInfoDto {
    fn from(value: CachedImageInfo) -> Self {
        Self {
            content_hash: value.content_hash,
            tier: value.tier.into(),
            disk_path: value.disk_path.map(|p| p.to_string_lossy().into_owned()),
            width: value.width,
            height: value.height,
            original_width: value.original_width,
            original_height: value.original_height,
            exif_orientation: value.exif_orientation,
            from_memory_cache: value.from_memory_cache,
            from_disk_cache: value.from_disk_cache,
            used_embedded_preview: value.used_embedded_preview,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DecodedImageDto {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormatDto,
    pub pixels: Vec<u8>,
    pub original_width: u32,
    pub original_height: u32,
    pub exif_orientation: u8,
    pub icc_profile: Option<Vec<u8>>,
    pub used_embedded_preview: bool,
}

impl From<DecodedImage> for DecodedImageDto {
    fn from(value: DecodedImage) -> Self {
        Self {
            width: value.width,
            height: value.height,
            pixel_format: value.pixel_format.into(),
            pixels: value.pixels,
            original_width: value.original_width,
            original_height: value.original_height,
            exif_orientation: value.exif_orientation,
            icc_profile: value.icc_profile,
            used_embedded_preview: value.used_embedded_preview,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DecodeJobStatusDto {
    Completed { info: CachedImageInfoDto },
    Cancelled,
    Failed { detail: String },
}

impl From<DecodeJobStatus> for DecodeJobStatusDto {
    fn from(value: DecodeJobStatus) -> Self {
        match value {
            DecodeJobStatus::Completed(info) => Self::Completed { info: info.into() },
            DecodeJobStatus::Cancelled => Self::Cancelled,
            DecodeJobStatus::Failed(detail) => Self::Failed { detail },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DecodeEventDto {
    pub job_id: u64,
    pub photo_id: String,
    pub tier: ImageTierDto,
    pub batch_tag: Option<String>,
    pub status: DecodeJobStatusDto,
    pub worker_thread: String,
}

impl From<DecodeEvent> for DecodeEventDto {
    fn from(value: DecodeEvent) -> Self {
        Self {
            job_id: value.job_id,
            photo_id: value.photo_id,
            tier: value.tier.into(),
            batch_tag: value.batch_tag,
            status: value.status.into(),
            worker_thread: value.worker_thread,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DecodeQueueStatsDto {
    pub queued: u32,
    pub in_flight: u32,
    pub completed_total: u64,
    pub cancelled_total: u64,
    pub failed_total: u64,
    pub pending_events: u32,
    pub worker_threads: u32,
}

impl From<DecodeQueueStats> for DecodeQueueStatsDto {
    fn from(value: DecodeQueueStats) -> Self {
        Self {
            queued: value.queued,
            in_flight: value.in_flight,
            completed_total: value.completed_total,
            cancelled_total: value.cancelled_total,
            failed_total: value.failed_total,
            pending_events: value.pending_events,
            worker_threads: value.worker_threads,
        }
    }
}

// -----------------------------------------------------------------------------
// Authoritative Rendering & Layer Compositing DTOs (Milestone 4)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ResampleFilterDto {
    Lanczos3,
    CatmullRom,
    Bilinear,
}

impl From<ResampleFilterDto> for ResampleFilter {
    fn from(value: ResampleFilterDto) -> Self {
        match value {
            ResampleFilterDto::Lanczos3 => Self::Lanczos3,
            ResampleFilterDto::CatmullRom => Self::CatmullRom,
            ResampleFilterDto::Bilinear => Self::Bilinear,
        }
    }
}

impl From<ResampleFilter> for ResampleFilterDto {
    fn from(value: ResampleFilter) -> Self {
        match value {
            ResampleFilter::Lanczos3 => Self::Lanczos3,
            ResampleFilter::CatmullRom => Self::CatmullRom,
            ResampleFilter::Bilinear => Self::Bilinear,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RenderOptionsDto {
    pub pixel_format: PixelFormatDto,
    pub max_long_edge: Option<u32>,
    pub resample_filter: ResampleFilterDto,
    pub apply_edits: bool,
}

impl From<RenderOptionsDto> for RenderOptions {
    fn from(value: RenderOptionsDto) -> Self {
        Self {
            pixel_format: value.pixel_format.into(),
            max_long_edge: value.max_long_edge,
            resample_filter: value.resample_filter.into(),
            apply_edits: value.apply_edits,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RenderedImageDto {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormatDto,
    pub pixels: Vec<u8>,
    pub icc_profile: Option<Vec<u8>>,
    pub applied_overlay_count: u32,
    pub checksum_sha256: String,
}

impl From<RenderedImage> for RenderedImageDto {
    fn from(value: RenderedImage) -> Self {
        let checksum_sha256 = value.sha256_hex();
        Self {
            width: value.width,
            height: value.height,
            pixel_format: value.pixel_format.into(),
            pixels: value.pixels,
            icc_profile: value.icc_profile,
            applied_overlay_count: value.applied_overlay_count,
            checksum_sha256,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SafeCropTransformDto {
    pub source_width: u32,
    pub source_height: u32,
    pub quarter_turned_width: u32,
    pub quarter_turned_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub center_x: f32,
    pub center_y: f32,
    pub crop_width: f32,
    pub crop_height: f32,
    pub inscribed_scale: f32,
    pub straighten_deg: f32,
    pub quarter_turns: u8,
}

impl From<SafeCropTransform> for SafeCropTransformDto {
    fn from(value: SafeCropTransform) -> Self {
        Self {
            source_width: value.source_width,
            source_height: value.source_height,
            quarter_turned_width: value.quarter_turned_width,
            quarter_turned_height: value.quarter_turned_height,
            output_width: value.output_width,
            output_height: value.output_height,
            center_x: value.center_x,
            center_y: value.center_y,
            crop_width: value.crop_width,
            crop_height: value.crop_height,
            inscribed_scale: value.inscribed_scale,
            straighten_deg: value.straighten_deg,
            quarter_turns: value.quarter_turns,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ImageParityMetricsDto {
    pub psnr_db: f64,
    pub mean_delta_e: f64,
    pub max_delta_e: f64,
    pub max_channel_diff: u8,
    pub exact_match: bool,
}

impl From<ImageParityMetrics> for ImageParityMetricsDto {
    fn from(value: ImageParityMetrics) -> Self {
        Self {
            psnr_db: value.psnr_db,
            mean_delta_e: value.mean_delta_e,
            max_delta_e: value.max_delta_e,
            max_channel_diff: value.max_channel_diff,
            exact_match: value.exact_match,
        }
    }
}

/// Computes exact safe-bounds crop & straighten geometry so hardware preview viewports match
/// `photo-core`'s authoritative crop framing with zero empty black triangles.
#[uniffi::export]
pub fn compute_safe_crop_transform(
    source_width: u32,
    source_height: u32,
    geometry: CropAndStraightenDto,
) -> SafeCropTransformDto {
    core_compute_safe_crop_transform(source_width, source_height, geometry.into()).into()
}

/// Compares two identically-sized rendered buffers (e.g. Metal/Core Image live preview vs.
/// `photo-core` authoritative CPU render) and returns PSNR (dB) and CIE76 Lab ΔE metrics.
#[uniffi::export]
pub fn compare_image_buffers(
    width: u32,
    height: u32,
    pixel_format: PixelFormatDto,
    pixels_a: Vec<u8>,
    pixels_b: Vec<u8>,
) -> Result<ImageParityMetricsDto, PhotoFfiError> {
    Ok(core_compare_image_buffers(
        width,
        height,
        pixel_format.into(),
        &pixels_a,
        &pixels_b,
    )?
    .into())
}

// -----------------------------------------------------------------------------
// IPTC Metadata & Newsroom JPEG Export (Milestone 5)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ExportCollisionPolicyDto {
    /// `name.jpg`, `name-2.jpg`, ... — never overwrites.
    Uniquify,
    /// Atomically replace existing exports (catalog originals are never replaced).
    Overwrite,
    /// Leave existing files untouched and report the photo as skipped.
    Skip,
}

impl From<ExportCollisionPolicyDto> for ExportCollisionPolicy {
    fn from(value: ExportCollisionPolicyDto) -> Self {
        match value {
            ExportCollisionPolicyDto::Uniquify => Self::Uniquify,
            ExportCollisionPolicyDto::Overwrite => Self::Overwrite,
            ExportCollisionPolicyDto::Skip => Self::Skip,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportedFileDto {
    pub photo_id: String,
    pub output_path: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    pub renamed_for_collision: bool,
    pub replaced_existing: bool,
}

impl From<ExportedFile> for ExportedFileDto {
    fn from(value: ExportedFile) -> Self {
        Self {
            photo_id: value.photo_id,
            output_path: value.output_path,
            file_name: value.file_name,
            width: value.width,
            height: value.height,
            byte_len: value.byte_len,
            renamed_for_collision: value.renamed_for_collision,
            replaced_existing: value.replaced_existing,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExportOutcomeDto {
    Written { file: ExportedFileDto },
    Skipped { existing_path: String },
}

impl From<ExportOutcome> for ExportOutcomeDto {
    fn from(value: ExportOutcome) -> Self {
        match value {
            ExportOutcome::Written(file) => Self::Written { file: file.into() },
            ExportOutcome::Skipped { existing_path } => Self::Skipped { existing_path },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExportItemStatusDto {
    Completed { file: ExportedFileDto },
    Skipped { existing_path: String },
    Failed { reason: String },
    Cancelled,
}

impl From<ExportItemStatus> for ExportItemStatusDto {
    fn from(value: ExportItemStatus) -> Self {
        match value {
            ExportItemStatus::Completed(file) => Self::Completed { file: file.into() },
            ExportItemStatus::Skipped { existing_path } => Self::Skipped { existing_path },
            ExportItemStatus::Failed { reason } => Self::Failed { reason },
            ExportItemStatus::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExportEventKindDto {
    JobStarted,
    PhotoStarted { index: u32, photo_id: String },
    PhotoFinished { index: u32, photo_id: String, status: ExportItemStatusDto },
    JobFinished { was_cancelled: bool },
}

impl From<ExportEventKind> for ExportEventKindDto {
    fn from(value: ExportEventKind) -> Self {
        match value {
            ExportEventKind::JobStarted => Self::JobStarted,
            ExportEventKind::PhotoStarted { index, photo_id } => Self::PhotoStarted { index, photo_id },
            ExportEventKind::PhotoFinished {
                index,
                photo_id,
                status,
            } => Self::PhotoFinished {
                index,
                photo_id,
                status: status.into(),
            },
            ExportEventKind::JobFinished { was_cancelled } => Self::JobFinished { was_cancelled },
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ExportEventDto {
    pub job_id: u64,
    pub kind: ExportEventKindDto,
    /// Photos that reached a terminal status so far.
    pub processed: u32,
    pub total: u32,
    /// `processed / total` (`0.0..=1.0`).
    pub fraction: f32,
}

impl From<ExportEvent> for ExportEventDto {
    fn from(value: ExportEvent) -> Self {
        Self {
            fraction: value.fraction(),
            job_id: value.job_id,
            kind: value.kind.into(),
            processed: value.processed,
            total: value.total,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportItemResultDto {
    pub index: u32,
    pub photo_id: String,
    pub status: ExportItemStatusDto,
}

impl From<ExportItemResult> for ExportItemResultDto {
    fn from(value: ExportItemResult) -> Self {
        Self {
            index: value.index,
            photo_id: value.photo_id,
            status: value.status.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ExportJobSummaryDto {
    pub job_id: u64,
    pub total: u32,
    pub completed: u32,
    pub skipped: u32,
    pub failed: u32,
    pub cancelled: u32,
    pub is_finished: bool,
    pub was_cancelled: bool,
    pub results: Vec<ExportItemResultDto>,
}

impl From<ExportJobSummary> for ExportJobSummaryDto {
    fn from(value: ExportJobSummary) -> Self {
        Self {
            job_id: value.job_id,
            total: value.total,
            completed: value.completed,
            skipped: value.skipped,
            failed: value.failed,
            cancelled: value.cancelled,
            is_finished: value.is_finished,
            was_cancelled: value.was_cancelled,
            results: value.results.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ExifRationalDto {
    pub numerator: u32,
    pub denominator: u32,
}

fn rational_dto(value: Option<(u32, u32)>) -> Option<ExifRationalDto> {
    value.map(|(numerator, denominator)| ExifRationalDto {
        numerator,
        denominator,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CaptureExifDto {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens_make: Option<String>,
    pub lens_model: Option<String>,
    pub date_time: Option<String>,
    pub date_time_original: Option<String>,
    pub date_time_digitized: Option<String>,
    pub offset_time_original: Option<String>,
    pub exposure_time: Option<ExifRationalDto>,
    pub f_number: Option<ExifRationalDto>,
    pub iso: Option<u32>,
    pub focal_length: Option<ExifRationalDto>,
}

impl From<CaptureExif> for CaptureExifDto {
    fn from(value: CaptureExif) -> Self {
        Self {
            make: value.make,
            model: value.model,
            lens_make: value.lens_make,
            lens_model: value.lens_model,
            date_time: value.date_time,
            date_time_original: value.date_time_original,
            date_time_digitized: value.date_time_digitized,
            offset_time_original: value.offset_time_original,
            exposure_time: rational_dto(value.exposure_time),
            f_number: rational_dto(value.f_number),
            iso: value.iso,
            focal_length: rational_dto(value.focal_length),
        }
    }
}

/// Metadata embedded in a JPEG (IPTC IIM, XMP, EXIF, ICC) for verification and display.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmbeddedJpegMetadataDto {
    pub width: u32,
    pub height: u32,
    pub iptc: Option<IptcMetadataDto>,
    pub iptc_date_created: Option<String>,
    pub iptc_time_created: Option<String>,
    pub iptc_declares_utf8: bool,
    pub iptc_digest_matches: Option<bool>,
    pub xmp: Option<IptcMetadataDto>,
    pub xmp_date_created: Option<String>,
    pub xmp_creator_tool: Option<String>,
    pub exif: CaptureExifDto,
    pub has_exif: bool,
    pub exif_orientation: u8,
    pub icc_profile_len: u32,
}

impl From<EmbeddedJpegMetadata> for EmbeddedJpegMetadataDto {
    fn from(value: EmbeddedJpegMetadata) -> Self {
        Self {
            width: value.width,
            height: value.height,
            iptc: value.iptc.map(Into::into),
            iptc_date_created: value.iptc_date_created,
            iptc_time_created: value.iptc_time_created,
            iptc_declares_utf8: value.iptc_declares_utf8,
            iptc_digest_matches: value.iptc_digest_matches,
            xmp: value.xmp.map(Into::into),
            xmp_date_created: value.xmp_date_created,
            xmp_creator_tool: value.xmp_creator_tool,
            exif: value.exif.into(),
            has_exif: value.has_exif,
            exif_orientation: value.exif_orientation,
            icc_profile_len: value.icc_profile_len,
        }
    }
}

/// Reads IPTC/XMP/EXIF/ICC metadata embedded in a JPEG file (e.g. to verify an export).
#[uniffi::export]
pub fn read_jpeg_file_metadata(path: String) -> Result<EmbeddedJpegMetadataDto, PhotoFfiError> {
    let bytes = std::fs::read(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CoreError::MissingSourceFile { path: path.clone() }
        } else {
            CoreError::from(err)
        }
    })?;
    Ok(photo_core::read_jpeg_metadata(&bytes)?.into())
}

// -----------------------------------------------------------------------------
// Import source discovery (memory cards, external drives, Files folders)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImportCandidateDto {
    pub path: String,
    pub file_name: String,
    /// Folder relative to the scan root using `/` separators (empty for the root itself).
    pub relative_dir: String,
    pub format: PhotoFormatDto,
    pub file_size_bytes: u64,
    pub modified_unix_secs: Option<i64>,
}

impl From<ImportCandidate> for ImportCandidateDto {
    fn from(value: ImportCandidate) -> Self {
        Self {
            path: value.path.to_string_lossy().into_owned(),
            file_name: value.file_name,
            relative_dir: value.relative_dir,
            format: value.format.into(),
            file_size_bytes: value.file_size_bytes,
            modified_unix_secs: value.modified_unix_secs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImportScanReportDto {
    pub candidates: Vec<ImportCandidateDto>,
    pub raw_count: u32,
    pub jpeg_count: u32,
    pub skipped_unsupported: u32,
    pub unreadable_dirs: Vec<String>,
    pub truncated: bool,
}

impl From<ImportScanReport> for ImportScanReportDto {
    fn from(value: ImportScanReport) -> Self {
        Self {
            candidates: value.candidates.into_iter().map(Into::into).collect(),
            raw_count: value.raw_count,
            jpeg_count: value.jpeg_count,
            skipped_unsupported: value.skipped_unsupported,
            unreadable_dirs: value.unreadable_dirs,
            truncated: value.truncated,
        }
    }
}

/// Classifies a path as a supported RAW or JPEG photo from its extension (`None` if unsupported).
#[uniffi::export]
pub fn classify_photo_path(path: String) -> Option<PhotoFormatDto> {
    photo_core::metadata::classify_photo_format(Path::new(&path)).map(Into::into)
}

/// Read-only listing of supported RAW/JPEG photos under a folder (e.g. a memory card's `DCIM`
/// tree). Never reads or modifies file contents. Hidden files and symlinks are skipped.
#[uniffi::export]
pub fn scan_import_folder(
    folder_path: String,
    recursive: bool,
) -> Result<ImportScanReportDto, PhotoFfiError> {
    let options = ImportScanOptions {
        recursive,
        ..ImportScanOptions::default()
    };
    Ok(photo_core::scan_import_candidates(Path::new(&folder_path), &options)?.into())
}

/// Classifies individually picked files for import, preserving input order.
#[uniffi::export]
pub fn classify_import_files(paths: Vec<String>) -> ImportScanReportDto {
    photo_core::classify_import_files(&paths).into()
}

// -----------------------------------------------------------------------------
// Milestone 6 DTOs: Cross-Platform Project Sharing & Portable Bundles
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PackageFormatDto {
    Directory,
    ZipArchive,
}

impl From<PackageFormat> for PackageFormatDto {
    fn from(value: PackageFormat) -> Self {
        match value {
            PackageFormat::Directory => Self::Directory,
            PackageFormat::ZipArchive => Self::ZipArchive,
        }
    }
}

impl From<PackageFormatDto> for PackageFormat {
    fn from(value: PackageFormatDto) -> Self {
        match value {
            PackageFormatDto::Directory => Self::Directory,
            PackageFormatDto::ZipArchive => Self::ZipArchive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SourceStagingModeDto {
    Copy,
    HardlinkOrCopy,
}

impl From<SourceStagingModeDto> for SourceStagingMode {
    fn from(value: SourceStagingModeDto) -> Self {
        match value {
            SourceStagingModeDto::Copy => Self::Copy,
            SourceStagingModeDto::HardlinkOrCopy => Self::HardlinkOrCopy,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PackageIntegrityPolicyDto {
    Strict,
    AllowIncomplete,
}

impl From<PackageIntegrityPolicyDto> for PackageIntegrityPolicy {
    fn from(value: PackageIntegrityPolicyDto) -> Self {
        match value {
            PackageIntegrityPolicyDto::Strict => Self::Strict,
            PackageIntegrityPolicyDto::AllowIncomplete => Self::AllowIncomplete,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PackageImportConflictPolicyDto {
    CreateCopy,
    ReplaceExisting,
    FailIfExists,
}

impl From<PackageImportConflictPolicyDto> for PackageImportConflictPolicy {
    fn from(value: PackageImportConflictPolicyDto) -> Self {
        match value {
            PackageImportConflictPolicyDto::CreateCopy => Self::CreateCopy,
            PackageImportConflictPolicyDto::ReplaceExisting => Self::ReplaceExisting,
            PackageImportConflictPolicyDto::FailIfExists => Self::FailIfExists,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageExportOptionsDto {
    pub format: PackageFormatDto,
    pub staging_mode: SourceStagingModeDto,
    pub include_workspace_preset_overrides: bool,
    pub allow_missing_sources: bool,
    pub strict_source_integrity: bool,
    pub overwrite_existing: bool,
    pub compress_media: bool,
}

impl Default for PackageExportOptionsDto {
    fn default() -> Self {
        let d = PackageExportOptions::default();
        Self {
            format: d.format.into(),
            staging_mode: SourceStagingModeDto::Copy,
            include_workspace_preset_overrides: d.include_workspace_preset_overrides,
            allow_missing_sources: d.allow_missing_sources,
            strict_source_integrity: d.strict_source_integrity,
            overwrite_existing: d.overwrite_existing,
            compress_media: d.compress_media,
        }
    }
}

impl From<PackageExportOptionsDto> for PackageExportOptions {
    fn from(value: PackageExportOptionsDto) -> Self {
        Self {
            format: value.format.into(),
            staging_mode: value.staging_mode.into(),
            include_workspace_preset_overrides: value.include_workspace_preset_overrides,
            allow_missing_sources: value.allow_missing_sources,
            strict_source_integrity: value.strict_source_integrity,
            overwrite_existing: value.overwrite_existing,
            compress_media: value.compress_media,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageImportOptionsDto {
    pub integrity_policy: PackageIntegrityPolicyDto,
    pub conflict_policy: PackageImportConflictPolicyDto,
    pub import_export_presets_to_workspace: bool,
    pub open_after_import: bool,
}

impl Default for PackageImportOptionsDto {
    fn default() -> Self {
        Self {
            integrity_policy: PackageIntegrityPolicyDto::Strict,
            conflict_policy: PackageImportConflictPolicyDto::CreateCopy,
            import_export_presets_to_workspace: false,
            open_after_import: false,
        }
    }
}

impl From<PackageImportOptionsDto> for PackageImportOptions {
    fn from(value: PackageImportOptionsDto) -> Self {
        Self {
            integrity_policy: value.integrity_policy.into(),
            conflict_policy: value.conflict_policy.into(),
            import_export_presets_to_workspace: value.import_export_presets_to_workspace,
            open_after_import: value.open_after_import,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PackageIssueKindDto {
    MissingSourceFile,
    CorruptSourceFile,
    MissingAssetFile,
    CorruptAssetFile,
}

impl From<PackageIssueKind> for PackageIssueKindDto {
    fn from(value: PackageIssueKind) -> Self {
        match value {
            PackageIssueKind::MissingSourceFile => Self::MissingSourceFile,
            PackageIssueKind::CorruptSourceFile => Self::CorruptSourceFile,
            PackageIssueKind::MissingAssetFile => Self::MissingAssetFile,
            PackageIssueKind::CorruptAssetFile => Self::CorruptAssetFile,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageIntegrityIssueDto {
    pub kind: PackageIssueKindDto,
    pub relative_path: String,
    pub photo_id: Option<String>,
    pub expected_sha256: Option<String>,
    pub actual_sha256: Option<String>,
    pub detail: String,
}

impl From<PackageIntegrityIssue> for PackageIntegrityIssueDto {
    fn from(value: PackageIntegrityIssue) -> Self {
        Self {
            kind: value.kind.into(),
            relative_path: value.relative_path,
            photo_id: value.photo_id,
            expected_sha256: value.expected_sha256,
            actual_sha256: value.actual_sha256,
            detail: value.detail,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageExportReportDto {
    pub package_path: String,
    pub format: PackageFormatDto,
    pub project_id: String,
    pub project_name: String,
    pub photo_count: u32,
    pub bundled_source_count: u32,
    pub bundled_asset_count: u32,
    pub deduplicated_asset_references: u32,
    pub export_preset_override_count: u32,
    pub total_bytes: u64,
    pub missing_source_photo_ids: Vec<String>,
    pub warnings: Vec<String>,
}

impl From<PackageExportReport> for PackageExportReportDto {
    fn from(value: PackageExportReport) -> Self {
        Self {
            package_path: value.package_path.to_string_lossy().into_owned(),
            format: value.format.into(),
            project_id: value.project_id,
            project_name: value.project_name,
            photo_count: value.photo_count,
            bundled_source_count: value.bundled_source_count,
            bundled_asset_count: value.bundled_asset_count,
            deduplicated_asset_references: value.deduplicated_asset_references,
            export_preset_override_count: value.export_preset_override_count,
            total_bytes: value.total_bytes,
            missing_source_photo_ids: value.missing_source_photo_ids,
            warnings: value.warnings,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageInspectionReportDto {
    pub package_path: String,
    pub format: PackageFormatDto,
    pub schema_version: u32,
    pub package_format_version: u32,
    pub project_id: String,
    pub project_name: String,
    pub photo_count: u32,
    pub select_count: u32,
    pub open_tab_count: u32,
    pub asset_count: u32,
    pub export_preset_override_count: u32,
    pub total_bytes: u64,
    pub is_valid: bool,
    pub issues: Vec<PackageIntegrityIssueDto>,
}

impl From<PackageInspectionReport> for PackageInspectionReportDto {
    fn from(value: PackageInspectionReport) -> Self {
        Self {
            package_path: value.package_path.to_string_lossy().into_owned(),
            format: value.format.into(),
            schema_version: value.schema_version,
            package_format_version: value.package_format_version,
            project_id: value.project_id,
            project_name: value.project_name,
            photo_count: value.photo_count,
            select_count: value.select_count,
            open_tab_count: value.open_tab_count,
            asset_count: value.asset_count,
            export_preset_override_count: value.export_preset_override_count,
            total_bytes: value.total_bytes,
            is_valid: value.is_valid,
            issues: value.issues.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageImportReportDto {
    pub project: ProjectSummaryDto,
    pub original_project_id: String,
    pub reassigned_project_id: bool,
    pub imported_photo_count: u32,
    pub missing_photo_count: u32,
    pub imported_asset_count: u32,
    pub export_preset_override_count: u32,
    pub integrity_issues: Vec<PackageIntegrityIssueDto>,
}

impl From<PackageImportReport> for PackageImportReportDto {
    fn from(value: PackageImportReport) -> Self {
        Self {
            project: value.project.into(),
            original_project_id: value.original_project_id,
            reassigned_project_id: value.reassigned_project_id,
            imported_photo_count: value.imported_photo_count,
            missing_photo_count: value.missing_photo_count,
            imported_asset_count: value.imported_asset_count,
            export_preset_override_count: value.export_preset_override_count,
            integrity_issues: value.integrity_issues.into_iter().map(Into::into).collect(),
        }
    }
}

/// Inspects and SHA-256 verifies a `.photoproject` directory or `.photoproject.zip` archive
/// without needing a controller lock or modifying any workspace state.
#[uniffi::export]
pub fn inspect_project_package(
    package_path: String,
) -> Result<PackageInspectionReportDto, PhotoFfiError> {
    Ok(photo_core::inspect_project_package(std::path::Path::new(&package_path))?.into())
}

// -----------------------------------------------------------------------------
// Milestone 7 DTOs & Callback Interface: AI Detection & Multi-Select Blur
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DetectedObjectKindDto {
    Face,
    LicensePlate,
    Custom { label: String },
}

impl From<DetectedObjectKind> for DetectedObjectKindDto {
    fn from(value: DetectedObjectKind) -> Self {
        match value {
            DetectedObjectKind::Face => Self::Face,
            DetectedObjectKind::LicensePlate => Self::LicensePlate,
            DetectedObjectKind::Custom(label) => Self::Custom { label },
        }
    }
}

impl From<DetectedObjectKindDto> for DetectedObjectKind {
    fn from(value: DetectedObjectKindDto) -> Self {
        match value {
            DetectedObjectKindDto::Face => Self::Face,
            DetectedObjectKindDto::LicensePlate => Self::LicensePlate,
            DetectedObjectKindDto::Custom { label } => Self::Custom(label),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DetectorSignatureDto {
    pub detector_id: String,
    pub detector_version: String,
}

impl From<DetectorSignature> for DetectorSignatureDto {
    fn from(value: DetectorSignature) -> Self {
        Self {
            detector_id: value.detector_id,
            detector_version: value.detector_version,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DetectedObjectDto {
    pub id: String,
    pub kind: DetectedObjectKindDto,
    pub bounding_box: NormalizedRectDto,
    pub confidence: f32,
    pub detector_id: String,
}

impl From<DetectedObject> for DetectedObjectDto {
    fn from(value: DetectedObject) -> Self {
        Self {
            id: value.id,
            kind: value.kind.into(),
            bounding_box: value.bounding_box.into(),
            confidence: value.confidence,
            detector_id: value.detector_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DetectedObjectInputDto {
    pub id: Option<String>,
    pub kind: DetectedObjectKindDto,
    pub bounding_box: NormalizedRectDto,
    pub confidence: f32,
}

impl From<DetectedObjectInputDto> for DetectedObjectInput {
    fn from(value: DetectedObjectInputDto) -> Self {
        Self {
            id: value.id,
            kind: value.kind.into(),
            bounding_box: value.bounding_box.into(),
            confidence: value.confidence,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DetectionProxyInputDto {
    pub photo_id: String,
    pub content_hash: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormatDto,
    pub pixels: Vec<u8>,
    pub disk_path: Option<String>,
}

impl From<DetectionProxyInput> for DetectionProxyInputDto {
    fn from(value: DetectionProxyInput) -> Self {
        Self {
            photo_id: value.photo_id,
            content_hash: value.content_hash,
            width: value.width,
            height: value.height,
            pixel_format: value.pixel_format.into(),
            pixels: value.pixels,
            disk_path: value.disk_path.map(|p| p.to_string_lossy().into_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ProjectedDetectionDto {
    pub detection: DetectedObjectDto,
    pub canvas_bounds: Option<NormalizedRectDto>,
    pub oriented_bounds: Option<NormalizedRectDto>,
    pub rotation_deg: f32,
    pub is_visible_in_crop: bool,
    pub is_selected: bool,
    pub linked_blur_layer_id: Option<String>,
}

impl From<ProjectedDetection> for ProjectedDetectionDto {
    fn from(value: ProjectedDetection) -> Self {
        Self {
            detection: value.detection.into(),
            canvas_bounds: value.canvas_bounds.map(Into::into),
            oriented_bounds: value.oriented_bounds.map(Into::into),
            rotation_deg: value.rotation_deg,
            is_visible_in_crop: value.is_visible_in_crop,
            is_selected: value.is_selected,
            linked_blur_layer_id: value.linked_blur_layer_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DetectionRunReportDto {
    pub photo_id: String,
    pub detector_id: String,
    pub detector_version: String,
    pub cache_hit: bool,
    pub detector_objects: Vec<DetectedObjectDto>,
    pub projected_detections: Vec<ProjectedDetectionDto>,
}

impl From<DetectionRunReport> for DetectionRunReportDto {
    fn from(value: DetectionRunReport) -> Self {
        Self {
            photo_id: value.photo_id,
            detector_id: value.detector_id,
            detector_version: value.detector_version,
            cache_hit: value.cache_hit,
            detector_objects: value.detector_objects.into_iter().map(Into::into).collect(),
            projected_detections: value
                .projected_detections
                .into_iter()
                .map(Into::into)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct BatchBlurOptionsDto {
    pub border_radius: f32,
    pub intensity: f32,
    pub padding: f32,
    pub link_to_detection: bool,
    pub update_existing_linked: bool,
    pub clear_selection_after: bool,
}

impl Default for BatchBlurOptionsDto {
    fn default() -> Self {
        let d = BatchBlurOptions::default();
        Self {
            border_radius: d.border_radius,
            intensity: d.intensity,
            padding: d.padding,
            link_to_detection: d.link_to_detection,
            update_existing_linked: d.update_existing_linked,
            clear_selection_after: d.clear_selection_after,
        }
    }
}

impl From<BatchBlurOptionsDto> for BatchBlurOptions {
    fn from(value: BatchBlurOptionsDto) -> Self {
        Self {
            border_radius: value.border_radius,
            intensity: value.intensity,
            padding: value.padding,
            link_to_detection: value.link_to_detection,
            update_existing_linked: value.update_existing_linked,
            clear_selection_after: value.clear_selection_after,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BatchBlurResultDto {
    pub created_layers: Vec<LayerDto>,
    pub updated_layers: Vec<LayerDto>,
    pub skipped_duplicate_detection_ids: Vec<String>,
    pub skipped_outside_crop_detection_ids: Vec<String>,
}

impl From<BatchBlurResult> for BatchBlurResultDto {
    fn from(value: BatchBlurResult) -> Self {
        Self {
            created_layers: value.created_layers.into_iter().map(Into::into).collect(),
            updated_layers: value.updated_layers.into_iter().map(Into::into).collect(),
            skipped_duplicate_detection_ids: value.skipped_duplicate_detection_ids,
            skipped_outside_crop_detection_ids: value.skipped_outside_crop_detection_ids,
        }
    }
}

/// Platform-implemented callback interface for on-device hardware-accelerated object detection
/// (e.g. Apple Neural Engine via Vision / Core ML, Android NNAPI, Desktop ONNX/DirectML).
#[uniffi::export(callback_interface)]
pub trait PlatformObjectDetector: Send + Sync {
    fn detector_id(&self) -> String;
    fn detector_version(&self) -> String;
    fn detect_objects(
        &self,
        input: DetectionProxyInputDto,
    ) -> Result<Vec<DetectedObjectInputDto>, PhotoFfiError>;
}

// -----------------------------------------------------------------------------
// Milestone 8 DTOs: Background Photo Import & Portable Package Job Queues
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
#[allow(clippy::large_enum_variant)]
pub enum ImportItemOutcomeDto {
    Imported { photo: PhotoItemDto },
    SkippedDuplicate { path: String },
    SkippedUnsupported { path: String },
    Failed { path: String, reason: String },
    Cancelled { path: String },
}

impl From<ImportItemOutcome> for ImportItemOutcomeDto {
    fn from(value: ImportItemOutcome) -> Self {
        match value {
            ImportItemOutcome::Imported(photo) => Self::Imported {
                photo: (*photo).into(),
            },
            ImportItemOutcome::SkippedDuplicate { path } => Self::SkippedDuplicate { path },
            ImportItemOutcome::SkippedUnsupported { path } => Self::SkippedUnsupported { path },
            ImportItemOutcome::Failed { path, reason } => Self::Failed { path, reason },
            ImportItemOutcome::Cancelled { path } => Self::Cancelled { path },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
#[allow(clippy::large_enum_variant)]
pub enum ImportEventKindDto {
    JobStarted,
    PhotoProcessed {
        index: u32,
        outcome: ImportItemOutcomeDto,
    },
    JobFinished {
        was_cancelled: bool,
    },
}

impl From<ImportEventKind> for ImportEventKindDto {
    fn from(value: ImportEventKind) -> Self {
        match value {
            ImportEventKind::JobStarted => Self::JobStarted,
            ImportEventKind::PhotoProcessed { index, outcome } => Self::PhotoProcessed {
                index,
                outcome: outcome.into(),
            },
            ImportEventKind::JobFinished { was_cancelled } => Self::JobFinished { was_cancelled },
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ImportEventDto {
    pub job_id: u64,
    pub kind: ImportEventKindDto,
    pub processed: u32,
    pub total: u32,
    pub fraction: f32,
}

impl From<ImportEvent> for ImportEventDto {
    fn from(value: ImportEvent) -> Self {
        Self {
            fraction: value.fraction(),
            job_id: value.job_id,
            kind: value.kind.into(),
            processed: value.processed,
            total: value.total,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImportJobSummaryDto {
    pub job_id: u64,
    pub project_id: String,
    pub total: u32,
    pub imported: u32,
    pub skipped_duplicates: u32,
    pub skipped_unsupported: u32,
    pub failed: u32,
    pub cancelled: u32,
    pub is_finished: bool,
    pub was_cancelled: bool,
    pub report: ImportReportDto,
}

impl From<ImportJobSummary> for ImportJobSummaryDto {
    fn from(value: ImportJobSummary) -> Self {
        Self {
            job_id: value.job_id,
            project_id: value.project_id,
            total: value.total,
            imported: value.imported,
            skipped_duplicates: value.skipped_duplicates,
            skipped_unsupported: value.skipped_unsupported,
            failed: value.failed,
            cancelled: value.cancelled,
            is_finished: value.is_finished,
            was_cancelled: value.was_cancelled,
            report: value.report.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PackageJobKindDto {
    Export,
    Import,
}

impl From<PackageJobKind> for PackageJobKindDto {
    fn from(value: PackageJobKind) -> Self {
        match value {
            PackageJobKind::Export => Self::Export,
            PackageJobKind::Import => Self::Import,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PackageJobOutcomeDto {
    Running,
    ExportCompleted { report: PackageExportReportDto },
    ImportCompleted { report: PackageImportReportDto },
    Cancelled,
    Failed { reason: String },
}

impl From<PackageJobOutcome> for PackageJobOutcomeDto {
    fn from(value: PackageJobOutcome) -> Self {
        match value {
            PackageJobOutcome::Running => Self::Running,
            PackageJobOutcome::ExportCompleted(report) => Self::ExportCompleted {
                report: report.into(),
            },
            PackageJobOutcome::ImportCompleted(report) => Self::ImportCompleted {
                report: report.into(),
            },
            PackageJobOutcome::Cancelled => Self::Cancelled,
            PackageJobOutcome::Failed { reason } => Self::Failed { reason },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageEventDto {
    pub job_id: u64,
    pub kind: PackageJobKindDto,
    pub outcome: PackageJobOutcomeDto,
}

impl From<PackageEvent> for PackageEventDto {
    fn from(value: PackageEvent) -> Self {
        Self {
            job_id: value.job_id,
            kind: value.kind.into(),
            outcome: value.outcome.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PackageJobSummaryDto {
    pub job_id: u64,
    pub kind: PackageJobKindDto,
    pub is_finished: bool,
    pub was_cancelled: bool,
    pub outcome: PackageJobOutcomeDto,
}

impl From<PackageJobSummary> for PackageJobSummaryDto {
    fn from(value: PackageJobSummary) -> Self {
        Self {
            job_id: value.job_id,
            kind: value.kind.into(),
            is_finished: value.is_finished,
            was_cancelled: value.was_cancelled,
            outcome: value.outcome.into(),
        }
    }
}

/// Thread-safe UniFFI facade over `photo_core::AppController`.
///
/// Concurrency contract (Milestone 8):
/// - Interactive reads use shared `RwLock::read()`, allowing parallel UI readers.
/// - Interactive edit/tab/undo mutations hold `RwLock::write()` only for microsecond in-memory
///   updates and compact atomic writes (never blocked on `fsync` or background workers).
/// - Cache, decode worker, export engine, import engine, and package engine handles are stored
///   directly as `Arc`s so polling, cancellation, and stats never touch the controller lock.
/// - Heavy I/O (photo import inspection/copying, asset import, missing-file stat, RAW/JPEG decode,
///   authoritative rendering, batch export, bundle zipping/unzipping, and AI detection inference)
///   executes completely outside the controller lock.
#[derive(uniffi::Object)]
pub struct PhotoController {
    inner: Arc<RwLock<AppController>>,
    cache: Arc<ImageCache>,
    detection_cache: Arc<DetectionCache>,
    decode_worker: Arc<DecodeWorker>,
    export_engine: Arc<ExportEngine>,
    import_engine: Arc<ImportEngine>,
    package_engine: Arc<PackageEngine>,
}

impl Drop for PhotoController {
    fn drop(&mut self) {
        self.decode_worker.cancel_all();
        self.export_engine.cancel_all();
        self.import_engine.cancel_all();
        self.package_engine.cancel_all();
        if let Ok(mut guard) = self.inner.write() {
            let _ = guard.flush_persistence();
        }
    }
}

#[uniffi::export]
impl PhotoController {
    #[uniffi::constructor]
    pub fn new(data_dir: String) -> Result<Self, PhotoFfiError> {
        let controller = AppController::new(&data_dir)?;
        let cache = controller.image_cache();
        let detection_cache = controller.detection_cache();
        let decode_worker = controller.decode_worker();
        let export_engine = controller.export_engine();
        let import_engine = controller.import_engine();
        let package_engine = controller.package_engine();
        Ok(Self {
            inner: Arc::new(RwLock::new(controller)),
            cache,
            detection_cache,
            decode_worker,
            export_engine,
            import_engine,
            package_engine,
        })
    }

    /// Flushes any deferred index persistence and background durability `fsync`s to disk.
    pub fn flush_persistence(&self) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        guard.flush_persistence()?;
        Ok(())
    }

    pub fn revisions(&self) -> Result<ControllerRevisionsDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.revisions().into())
    }

    pub fn workspace_summary(&self) -> Result<WorkspaceSummaryDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.workspace_summary().into())
    }

    pub fn export_presets(&self) -> Result<Vec<ExportPresetDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.export_presets().iter().map(Into::into).collect())
    }

    // -------------------------------------------------------------------------
    // Projects
    // -------------------------------------------------------------------------

    pub fn list_projects(&self) -> Result<Vec<ProjectSummaryDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.list_projects().iter().map(Into::into).collect())
    }

    pub fn active_project(&self) -> Result<Option<ProjectSummaryDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.active_project().map(Into::into))
    }

    pub fn active_project_id(&self) -> Result<Option<String>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.active_project_id().map(ToString::to_string))
    }

    pub fn create_project(&self, name: String) -> Result<ProjectSummaryDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.create_project(&name)?.into())
    }

    pub fn open_project(&self, project_id: String) -> Result<ProjectSummaryDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.open_project(&project_id)?.into())
    }

    pub fn close_project(&self) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        guard.close_project();
        Ok(())
    }

    pub fn rename_project(
        &self,
        project_id: String,
        new_name: String,
    ) -> Result<ProjectSummaryDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.rename_project(&project_id, &new_name)?.into())
    }

    pub fn delete_project(&self, project_id: String) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        guard.delete_project(&project_id)?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Catalog & Import (lock-free staging + background ImportEngine)
    // -------------------------------------------------------------------------

    /// Synchronously imports photos with all EXIF inspection, SHA-256 hashing, and managed-copy
    /// I/O running completely outside the controller lock.
    pub fn import_photos(
        &self,
        paths: Vec<String>,
        mode: ImportModeDto,
    ) -> Result<ImportReportDto, PhotoFfiError> {
        let prep = {
            let guard = self.read()?;
            guard.prepare_photo_import()?
        };
        let report = stage_photo_imports(&prep, &paths, mode.into(), None, |_, _| {});
        if !report.imported.is_empty() {
            let mut guard = self.write()?;
            guard.commit_staged_imports(&prep.project_id, &report.imported)?;
        }
        Ok(report.into())
    }

    /// Starts a non-blocking background photo import job. Heavy inspection, hashing, and copying
    /// run off the caller thread; imported photos commit automatically upon completion.
    pub fn start_import_photos(
        &self,
        paths: Vec<String>,
        mode: ImportModeDto,
    ) -> Result<u64, PhotoFfiError> {
        let prep = {
            let guard = self.read()?;
            guard.prepare_photo_import()?
        };
        let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let weak_ctrl = Arc::downgrade(&self.inner);
        let commit_hook = Box::new(move |project_id: &str, items: &[PhotoItem]| {
            if let Some(ctrl_arc) = weak_ctrl.upgrade() {
                if let Ok(mut guard) = ctrl_arc.write() {
                    guard.commit_staged_imports(project_id, items)?;
                }
            }
            Ok(())
        });
        Ok(self
            .import_engine
            .start_import(prep, path_bufs, mode.into(), Some(commit_hook))?)
    }

    pub fn cancel_import(&self, job_id: u64) -> Result<bool, PhotoFfiError> {
        Ok(self.import_engine.cancel_job(job_id))
    }

    pub fn cancel_all_imports(&self) -> Result<u32, PhotoFfiError> {
        Ok(self.import_engine.cancel_all() as u32)
    }

    pub fn drain_import_events(&self) -> Result<Vec<ImportEventDto>, PhotoFfiError> {
        Ok(self
            .import_engine
            .drain_events()
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn import_job_summary(
        &self,
        job_id: u64,
    ) -> Result<Option<ImportJobSummaryDto>, PhotoFfiError> {
        Ok(self.import_engine.job_summary(job_id).map(Into::into))
    }

    /// Blocks (without holding any controller lock) until the import job finishes or times out.
    pub fn wait_for_import_job(
        &self,
        job_id: u64,
        timeout_ms: u64,
    ) -> Result<Option<ImportJobSummaryDto>, PhotoFfiError> {
        Ok(self
            .import_engine
            .wait_for_job(job_id, Duration::from_millis(timeout_ms))
            .map(Into::into))
    }

    pub fn list_photos(&self, filter: PhotoFilterDto) -> Result<Vec<PhotoItemDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard
            .list_photos(filter.into())
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn get_photo(&self, photo_id: String) -> Result<Option<PhotoItemDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.get_photo(&photo_id).map(Into::into))
    }

    pub fn catalog_counts(&self) -> Result<CatalogCountsDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.catalog_counts().into())
    }

    /// Checks filesystem availability of catalog source photos completely outside controller locks.
    pub fn refresh_missing_status(&self) -> Result<u32, PhotoFfiError> {
        let (project_id, snapshot) = {
            let guard = self.read()?;
            guard.snapshot_missing_status_paths()?
        };
        let mut updates = Vec::new();
        let mut missing_count = 0u32;
        for (photo_id, source_path, prev_missing) in snapshot {
            let is_missing = !Path::new(&source_path).is_file();
            if is_missing {
                missing_count += 1;
            }
            if is_missing != prev_missing {
                updates.push((photo_id, is_missing));
            }
        }
        if updates.is_empty() {
            return Ok(missing_count);
        }
        let mut guard = self.write()?;
        Ok(guard.apply_missing_status_updates(&project_id, &updates)?)
    }

    pub fn remove_photos(&self, photo_ids: Vec<String>) -> Result<u32, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.remove_photos(&photo_ids)?)
    }

    /// Relinks a non-managed external catalog photo to a new filesystem path (e.g. after resolving
    /// a security-scoped bookmark or remounting an external volume). Filesystem `stat` runs outside
    /// the controller lock.
    pub fn relink_photo_source(
        &self,
        photo_id: String,
        new_source_path: String,
    ) -> Result<PhotoItemDto, PhotoFfiError> {
        let trimmed = new_source_path.trim().to_string();
        if trimmed.is_empty() {
            return Err(PhotoFfiError::InvalidArgument {
                detail: "relink source path must not be empty".to_string(),
            });
        }
        if !Path::new(&trimmed).is_file() {
            return Err(PhotoFfiError::MissingSourceFile { path: trimmed });
        }
        let mut guard = self.write()?;
        Ok(guard
            .apply_relinked_photo_source(&photo_id, &trimmed)?
            .into())
    }

    // -------------------------------------------------------------------------
    // Review & Selects
    // -------------------------------------------------------------------------

    pub fn toggle_flag(&self, photo_id: String) -> Result<bool, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.toggle_flag(&photo_id)?)
    }

    pub fn toggle_flags(&self, photo_ids: Vec<String>) -> Result<Vec<PhotoItemDto>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .toggle_flags(&photo_ids)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn set_flagged(
        &self,
        photo_ids: Vec<String>,
        is_flagged: bool,
    ) -> Result<u32, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.set_flagged(&photo_ids, is_flagged)?)
    }

    /// Sets the Completed workflow flag; returns how many photos changed.
    pub fn set_edit_completed(
        &self,
        photo_ids: Vec<String>,
        completed: bool,
    ) -> Result<u32, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.set_edit_completed(&photo_ids, completed)?)
    }

    /// Toggles the Completed workflow flag and returns the new state.
    pub fn toggle_edit_completed(&self, photo_id: String) -> Result<bool, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.toggle_edit_completed(&photo_id)?)
    }

    /// Records that `photo_ids` were exported and delivered with their current edits and
    /// metadata (call after the file reached its destination, e.g. the Photos library).
    pub fn mark_photos_exported(&self, photo_ids: Vec<String>) -> Result<u32, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.mark_photos_exported(&photo_ids)?)
    }

    pub fn last_viewed_photo_id(&self) -> Result<Option<String>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.last_viewed_photo_id().map(ToString::to_string))
    }

    pub fn set_last_viewed_photo(&self, photo_id: Option<String>) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        guard.set_last_viewed_photo(photo_id.as_deref())?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Multi-Photo Tabs
    // -------------------------------------------------------------------------

    pub fn list_tabs(&self) -> Result<Vec<TabItemDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.list_tabs().iter().map(Into::into).collect())
    }

    pub fn active_tab_id(&self) -> Result<Option<String>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.active_tab_id().map(ToString::to_string))
    }

    pub fn active_tab(&self) -> Result<Option<TabItemDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.active_tab().map(Into::into))
    }

    pub fn open_tab(&self, photo_id: String) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.open_tab(&photo_id)?.into())
    }

    pub fn activate_tab(&self, tab_id: String) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.activate_tab(&tab_id)?.into())
    }

    pub fn reorder_tab(&self, tab_id: String, to_index: u32) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        guard.reorder_tab(&tab_id, to_index as usize)?;
        Ok(())
    }

    pub fn close_tab(&self, tab_id: String) -> Result<Option<String>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.close_tab(&tab_id)?)
    }

    pub fn close_all_tabs(&self) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        guard.close_all_tabs()?;
        Ok(())
    }

    pub fn update_tab_view_state(
        &self,
        tab_id: String,
        view_state: TabViewStateDto,
    ) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.update_tab_view_state(&tab_id, view_state.into())?.into())
    }

    pub fn set_tab_dirty(
        &self,
        tab_id: String,
        is_dirty: bool,
    ) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.set_tab_dirty(&tab_id, is_dirty)?.into())
    }

    // -------------------------------------------------------------------------
    // Non-Destructive Edit Graph, Layer Stack & Undo/Redo
    // -------------------------------------------------------------------------

    pub fn get_edit_graph(&self, photo_id: String) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.get_edit_graph(&photo_id)?.into())
    }

    pub fn get_before_after_snapshot(
        &self,
        photo_id: String,
    ) -> Result<BeforeAfterSnapshotDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.get_before_after_snapshot(&photo_id)?.into())
    }

    pub fn history_state(&self, photo_id: String) -> Result<HistoryStateDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.history_state(&photo_id)?.into())
    }

    pub fn update_light_and_color(
        &self,
        photo_id: String,
        light_and_color: LightAndColorDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .update_light_and_color(&photo_id, light_and_color.into())?
            .into())
    }

    pub fn update_crop_and_straighten(
        &self,
        photo_id: String,
        geometry: CropAndStraightenDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .update_crop_and_straighten(&photo_id, geometry.into())?
            .into())
    }

    pub fn update_source_adjustments(
        &self,
        photo_id: String,
        adjustments: PhotoAdjustmentsDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .update_source_adjustments(&photo_id, adjustments.into())?
            .into())
    }

    pub fn rotate_photo_quarter_turn(
        &self,
        photo_id: String,
        clockwise: bool,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .rotate_photo_quarter_turn(&photo_id, clockwise)?
            .into())
    }

    pub fn set_crop_aspect_ratio_lock(
        &self,
        photo_id: String,
        lock: Option<AspectRatioLockDto>,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .set_crop_aspect_ratio_lock(&photo_id, lock.map(Into::into))?
            .into())
    }

    pub fn resize_crop(
        &self,
        photo_id: String,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchorDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .resize_crop(&photo_id, target_width, target_height, anchor.into())?
            .into())
    }

    pub fn add_blur_region(
        &self,
        photo_id: String,
        name: Option<String>,
        blur: BlurRegionLayerDto,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .add_blur_region(&photo_id, name.as_deref(), blur.into())?
            .into())
    }

    pub fn add_placed_image(
        &self,
        photo_id: String,
        name: Option<String>,
        placed: PlacedImageLayerDto,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .add_placed_image(&photo_id, name.as_deref(), placed.into())?
            .into())
    }

    pub fn update_blur_region(
        &self,
        photo_id: String,
        layer_id: String,
        blur: BlurRegionLayerDto,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .update_blur_region(&photo_id, &layer_id, blur.into())?
            .into())
    }

    pub fn update_placed_image(
        &self,
        photo_id: String,
        layer_id: String,
        placed: PlacedImageLayerDto,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .update_placed_image(&photo_id, &layer_id, placed.into())?
            .into())
    }

    pub fn move_overlay_layer(
        &self,
        photo_id: String,
        layer_id: String,
        delta_x: f32,
        delta_y: f32,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .move_overlay_layer(&photo_id, &layer_id, delta_x, delta_y)?
            .into())
    }

    pub fn resize_overlay_layer(
        &self,
        photo_id: String,
        layer_id: String,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchorDto,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .resize_overlay_layer(
                &photo_id,
                &layer_id,
                target_width,
                target_height,
                anchor.into(),
            )?
            .into())
    }

    pub fn rename_layer(
        &self,
        photo_id: String,
        layer_id: String,
        new_name: String,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.rename_layer(&photo_id, &layer_id, &new_name)?.into())
    }

    pub fn set_layer_visible(
        &self,
        photo_id: String,
        layer_id: String,
        visible: bool,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .set_layer_visible(&photo_id, &layer_id, visible)?
            .into())
    }

    pub fn toggle_layer_visibility(
        &self,
        photo_id: String,
        layer_id: String,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.toggle_layer_visibility(&photo_id, &layer_id)?.into())
    }

    pub fn reorder_layer(
        &self,
        photo_id: String,
        layer_id: String,
        to_overlay_index: u32,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .reorder_layer(&photo_id, &layer_id, to_overlay_index as usize)?
            .into())
    }

    pub fn duplicate_layer(
        &self,
        photo_id: String,
        layer_id: String,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.duplicate_layer(&photo_id, &layer_id)?.into())
    }

    pub fn delete_layer(
        &self,
        photo_id: String,
        layer_id: String,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.delete_layer(&photo_id, &layer_id)?.into())
    }

    pub fn reset_photo_edits(
        &self,
        photo_id: String,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.reset_photo_edits(&photo_id)?.into())
    }

    pub fn begin_gesture(
        &self,
        photo_id: String,
        label: String,
    ) -> Result<String, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.begin_gesture(&photo_id, &label)?)
    }

    pub fn update_gesture(
        &self,
        photo_id: String,
        update: GestureUpdateDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.update_gesture(&photo_id, update.into())?.into())
    }

    pub fn commit_gesture(&self, photo_id: String) -> Result<bool, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.commit_gesture(&photo_id)?)
    }

    pub fn cancel_gesture(
        &self,
        photo_id: String,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.cancel_gesture(&photo_id)?.into())
    }

    pub fn undo(&self, photo_id: String) -> Result<Option<PhotoEditGraphDto>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.undo(&photo_id)?.map(Into::into))
    }

    pub fn redo(&self, photo_id: String) -> Result<Option<PhotoEditGraphDto>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.redo(&photo_id)?.map(Into::into))
    }

    // -------------------------------------------------------------------------
    // Decoding, multi-tier cache & background decode worker (Milestone 3)
    // -------------------------------------------------------------------------

    pub fn cache_config(&self) -> Result<CacheConfigDto, PhotoFfiError> {
        Ok(self.cache.config().into())
    }

    pub fn set_cache_config(&self, config: CacheConfigDto) -> Result<(), PhotoFfiError> {
        Ok(self.cache.set_config(config.into())?)
    }

    pub fn cache_stats(&self) -> Result<CacheStatsDto, PhotoFfiError> {
        Ok(self.cache.stats().into())
    }

    pub fn clear_memory_cache(&self) -> Result<(), PhotoFfiError> {
        self.cache.clear_memory();
        Ok(())
    }

    pub fn clear_disk_cache(&self) -> Result<(), PhotoFfiError> {
        Ok(self.cache.clear_all()?)
    }

    /// Synchronously decodes a photo without holding any controller lock during pixel decoding.
    pub fn decode_photo(
        &self,
        photo_id: String,
        mode: DecodeModeDto,
        pixel_format: PixelFormatDto,
        max_long_edge: Option<u32>,
    ) -> Result<DecodedImageDto, PhotoFfiError> {
        let (source_path, _) = self.read()?.resolve_photo_source(&photo_id)?;
        let options = DecodeOptions {
            mode: mode.into(),
            pixel_format: pixel_format.into(),
            max_long_edge,
            apply_exif_orientation: true,
        };
        let decoded = DefaultImageDecoder::new().decode_file(&source_path, &options)?;
        Ok(decoded.into())
    }

    /// Checks memory/disk cache for a ready thumbnail or proxy path without decoding pixels.
    pub fn lookup_cached_rendition(
        &self,
        photo_id: String,
        tier: ImageTierDto,
    ) -> Result<Option<CachedImageInfoDto>, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        let key = self.cache.key_for(&hash, tier.into());
        Ok(self.cache.lookup_info(&key).map(Into::into))
    }

    /// Loads a cached thumbnail or proxy buffer from memory/disk cache (or `None` if uncached).
    pub fn load_cached_rendition(
        &self,
        photo_id: String,
        tier: ImageTierDto,
        pixel_format: PixelFormatDto,
    ) -> Result<Option<DecodedImageDto>, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        let key = self.cache.key_for(&hash, tier.into());
        Ok(self
            .cache
            .get_or_load(&key, pixel_format.into())?
            .map(|(img, _)| (*img).clone().into()))
    }

    /// Returns a cached thumbnail/proxy info, generating and caching it if missing (off controller lock).
    pub fn get_or_generate_rendition_info(
        &self,
        photo_id: String,
        tier: ImageTierDto,
    ) -> Result<CachedImageInfoDto, PhotoFfiError> {
        let (source_path, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        let core_tier: ImageTier = tier.into();
        let key = self.cache.key_for(&hash, core_tier);
        if let Some(info) = self.cache.lookup_info(&key) {
            return Ok(info.into());
        }
        let options = self
            .cache
            .config()
            .decode_options_for(core_tier, PixelFormat::Rgba8);
        let decoded = Arc::new(DefaultImageDecoder::new().decode_file(&source_path, &options)?);
        let info = self.cache.put(key, decoded)?;
        Ok(info.into())
    }

    /// Checks memory/disk cache for any project's cover thumbnail without opening the project or
    /// decoding pixels. Inactive project manifests are read completely outside controller locks.
    pub fn lookup_project_cover_thumbnail(
        &self,
        project_id: String,
    ) -> Result<Option<CachedImageInfoDto>, PhotoFfiError> {
        let lookup = self.read()?.prepare_project_cover_lookup(&project_id)?;
        let Some((_, hash)) = lookup.resolve()? else {
            return Ok(None);
        };
        let key = self.cache.key_for(&hash, ImageTier::Thumbnail);
        Ok(self.cache.lookup_info(&key).map(Into::into))
    }

    /// Returns cached thumbnail info for any project's cover photo, generating and caching it if
    /// missing (works for inactive projects without opening them; runs completely outside controller
    /// locks). Returns `None` if the project currently has no photos.
    pub fn get_or_generate_project_cover_thumbnail(
        &self,
        project_id: String,
    ) -> Result<Option<CachedImageInfoDto>, PhotoFfiError> {
        self.get_or_generate_project_cover_rendition(project_id, ImageTierDto::Thumbnail)
    }

    /// Like [`Self::get_or_generate_project_cover_thumbnail`] but for any cache tier, so large
    /// project cards can use the `Proxy` tier instead of a small grid thumbnail.
    pub fn get_or_generate_project_cover_rendition(
        &self,
        project_id: String,
        tier: ImageTierDto,
    ) -> Result<Option<CachedImageInfoDto>, PhotoFfiError> {
        let lookup = self.read()?.prepare_project_cover_lookup(&project_id)?;
        let Some((source_path, hash)) = lookup.resolve()? else {
            return Ok(None);
        };
        let core_tier: ImageTier = tier.into();
        let key = self.cache.key_for(&hash, core_tier);
        if let Some(info) = self.cache.lookup_info(&key) {
            return Ok(Some(info.into()));
        }
        let options = self
            .cache
            .config()
            .decode_options_for(core_tier, PixelFormat::Rgba8);
        let decoded = Arc::new(DefaultImageDecoder::new().decode_file(&source_path, &options)?);
        let info = self.cache.put(key, decoded)?;
        Ok(Some(info.into()))
    }

    pub fn enqueue_rendition(
        &self,
        photo_id: String,
        tier: ImageTierDto,
        priority: DecodePriorityDto,
        batch_tag: Option<String>,
    ) -> Result<u64, PhotoFfiError> {
        let (source_path, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        Ok(self.decode_worker.enqueue(DecodeRequest {
            photo_id,
            source_path,
            content_hash: hash,
            tier: tier.into(),
            priority: priority.into(),
            batch_tag,
        }))
    }

    pub fn enqueue_rendition_batch(
        &self,
        photo_ids: Vec<String>,
        tier: ImageTierDto,
        priority: DecodePriorityDto,
        batch_tag: Option<String>,
    ) -> Result<Vec<u64>, PhotoFfiError> {
        let core_tier: ImageTier = tier.into();
        let core_priority: DecodePriority = priority.into();
        let requests: Vec<DecodeRequest> = {
            let guard = self.read()?;
            let mut reqs = Vec::with_capacity(photo_ids.len());
            for photo_id in photo_ids {
                let (source_path, hash) = guard.resolve_photo_source(&photo_id)?;
                reqs.push(DecodeRequest {
                    photo_id,
                    source_path,
                    content_hash: hash,
                    tier: core_tier,
                    priority: core_priority,
                    batch_tag: batch_tag.clone(),
                });
            }
            reqs
        };
        Ok(self.decode_worker.enqueue_batch(requests))
    }

    pub fn reprioritize_decode_job(
        &self,
        job_id: u64,
        priority: DecodePriorityDto,
    ) -> Result<bool, PhotoFfiError> {
        Ok(self.decode_worker.reprioritize_job(job_id, priority.into()))
    }

    pub fn cancel_decode_job(&self, job_id: u64) -> Result<bool, PhotoFfiError> {
        Ok(self.decode_worker.cancel_job(job_id))
    }

    pub fn cancel_decode_batch(&self, batch_tag: String) -> Result<u32, PhotoFfiError> {
        Ok(self.decode_worker.cancel_batch(&batch_tag) as u32)
    }

    pub fn cancel_all_decodes(&self) -> Result<u32, PhotoFfiError> {
        Ok(self.decode_worker.cancel_all() as u32)
    }

    pub fn drain_decode_events(&self) -> Result<Vec<DecodeEventDto>, PhotoFfiError> {
        Ok(self
            .decode_worker
            .drain_events()
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn wait_for_decode_job(
        &self,
        job_id: u64,
        timeout_ms: u64,
    ) -> Result<Option<DecodeEventDto>, PhotoFfiError> {
        Ok(self
            .decode_worker
            .wait_for_job(job_id, Duration::from_millis(timeout_ms))
            .map(Into::into))
    }

    pub fn wait_for_decode_idle(&self, timeout_ms: u64) -> Result<bool, PhotoFfiError> {
        Ok(self
            .decode_worker
            .wait_for_idle(Duration::from_millis(timeout_ms)))
    }

    pub fn decode_queue_stats(&self) -> Result<DecodeQueueStatsDto, PhotoFfiError> {
        Ok(self.decode_worker.stats().into())
    }

    // -------------------------------------------------------------------------
    // Authoritative Rendering & Layer Compositing (Milestone 4)
    // -------------------------------------------------------------------------

    /// Validates and copies a placed-image asset (e.g. transparent PNG logo) into the active
    /// project's `assets/` folder without altering the original file or holding controller locks.
    pub fn import_project_asset(&self, source_path: String) -> Result<String, PhotoFfiError> {
        let (project_id, store) = self.read()?.prepare_asset_import()?;
        Ok(import_project_asset_file(
            &store,
            &project_id,
            Path::new(&source_path),
        )?)
    }

    /// Resolves a placed-image `asset_path` (e.g. `assets/<hash>_logo.png`) to its absolute path
    /// on disk for hardware-accelerated GPU preview loading. Rejects path traversal and checks
    /// filesystem existence outside controller locks.
    pub fn resolve_project_asset_path(&self, asset_path: String) -> Result<String, PhotoFfiError> {
        let resolved = self.read()?.resolve_project_asset_path_unchecked(&asset_path)?;
        if !resolved.is_file() {
            return Err(PhotoFfiError::MissingOverlayAsset {
                path: resolved.display().to_string(),
            });
        }
        Ok(resolved.to_string_lossy().into_owned())
    }

    /// Computes safe-bounds crop & straighten geometry for a catalog photo (any fallback decode
    /// runs outside controller locks).
    pub fn compute_safe_crop_bounds(
        &self,
        photo_id: String,
        geometry: CropAndStraightenDto,
    ) -> Result<SafeCropTransformDto, PhotoFfiError> {
        let (source_path, width, height) = self.read()?.resolve_crop_bounds_inputs(&photo_id)?;
        let (w, h) = if width > 0 && height > 0 {
            (width, height)
        } else {
            let decoded = DefaultImageDecoder::new().decode_file(
                &source_path,
                &DecodeOptions::full_quality(PixelFormat::Rgb8),
            )?;
            (decoded.original_width, decoded.original_height)
        };
        Ok(core_compute_safe_crop_transform(w, h, geometry.into()).into())
    }

    /// Authoritatively renders a catalog photo using its persisted edit graph without holding
    /// the controller lock during decoding or pixel compositing.
    pub fn render_photo(
        &self,
        photo_id: String,
        options: RenderOptionsDto,
    ) -> Result<RenderedImageDto, PhotoFfiError> {
        let (source_path, format, graph, project_dir) =
            self.read()?.resolve_render_inputs(&photo_id)?;
        let rendered = render_source_photo_file(
            &source_path,
            format,
            &graph,
            project_dir,
            &options.into(),
        )?;
        Ok(rendered.into())
    }

    /// Authoritatively renders a catalog photo using an explicit edit graph without holding
    /// the controller lock during decoding or pixel compositing.
    pub fn render_photo_with_graph(
        &self,
        photo_id: String,
        edit_graph: PhotoEditGraphDto,
        options: RenderOptionsDto,
    ) -> Result<RenderedImageDto, PhotoFfiError> {
        let (source_path, format, _, project_dir) =
            self.read()?.resolve_render_inputs(&photo_id)?;
        let core_graph: PhotoEditGraph = edit_graph.into();
        let rendered = render_source_photo_file(
            &source_path,
            format,
            &core_graph,
            project_dir,
            &options.into(),
        )?;
        Ok(rendered.into())
    }

    // -------------------------------------------------------------------------
    // IPTC Metadata & Newsroom JPEG Export (Milestone 5)
    // -------------------------------------------------------------------------

    pub fn photo_metadata(&self, photo_id: String) -> Result<IptcMetadataDto, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.photo_metadata(&photo_id)?.into())
    }

    /// Replaces a photo's caption/byline/credit/... (normalized + validated) and persists it.
    pub fn update_photo_metadata(
        &self,
        photo_id: String,
        metadata: IptcMetadataDto,
    ) -> Result<PhotoItemDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.update_photo_metadata(&photo_id, metadata.into())?.into())
    }

    /// Batch-applies a patch (e.g. byline + credit) to many photos. Returns how many changed.
    pub fn apply_metadata_to_photos(
        &self,
        photo_ids: Vec<String>,
        patch: IptcMetadataPatchDto,
    ) -> Result<u32, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.apply_metadata_to_photos(&photo_ids, &patch.into())?)
    }

    pub fn get_export_preset(
        &self,
        preset_id: String,
    ) -> Result<Option<ExportPresetDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.get_export_preset(&preset_id).map(Into::into))
    }

    /// Creates a custom preset (`id` / `is_builtin` of the draft are ignored).
    pub fn create_export_preset(
        &self,
        draft: ExportPresetDto,
    ) -> Result<ExportPresetDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.create_export_preset(draft.into())?.into())
    }

    pub fn update_export_preset(
        &self,
        preset: ExportPresetDto,
    ) -> Result<ExportPresetDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.update_export_preset(preset.into())?.into())
    }

    pub fn delete_export_preset(&self, preset_id: String) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.delete_export_preset(&preset_id)?)
    }

    pub fn reset_export_preset(&self, preset_id: String) -> Result<ExportPresetDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.reset_export_preset(&preset_id)?.into())
    }

    /// Exports one photo on the calling thread (call from a background queue). The controller
    /// read lock is only held while resolving inputs, never while rendering or writing.
    pub fn export_photo(
        &self,
        photo_id: String,
        preset_id: String,
        destination_dir: String,
        collision_policy: ExportCollisionPolicyDto,
    ) -> Result<ExportOutcomeDto, PhotoFfiError> {
        let (source, settings) = {
            let guard = self.read()?;
            let source = guard.prepare_export_sources(&[photo_id])?.remove(0);
            let settings =
                guard.prepare_export_settings(&preset_id, &destination_dir, collision_policy.into())?;
            (source, settings)
        };
        Ok(photo_core::export_photo_jpeg(&source, &settings, None)?.into())
    }

    /// Exports one photo using an explicit/ad-hoc `ExportPresetDto` without mutating saved presets.
    pub fn export_photo_with_preset(
        &self,
        photo_id: String,
        preset: ExportPresetDto,
        destination_dir: String,
        collision_policy: ExportCollisionPolicyDto,
    ) -> Result<ExportOutcomeDto, PhotoFfiError> {
        let (source, settings) = {
            let guard = self.read()?;
            let source = guard.prepare_export_sources(&[photo_id])?.remove(0);
            let settings = guard.prepare_export_settings_with_preset(
                preset.into(),
                &destination_dir,
                collision_policy.into(),
            )?;
            (source, settings)
        };
        Ok(photo_core::export_photo_jpeg(&source, &settings, None)?.into())
    }

    /// Starts a background batch export; poll `drain_export_events` for per-photo progress.
    /// `max_parallel = 0` picks an automatic, memory-friendly concurrency.
    pub fn start_export(
        &self,
        photo_ids: Vec<String>,
        preset_id: String,
        destination_dir: String,
        collision_policy: ExportCollisionPolicyDto,
        max_parallel: u32,
    ) -> Result<u64, PhotoFfiError> {
        let (sources, mut settings) = {
            let guard = self.read()?;
            (
                guard.prepare_export_sources(&photo_ids)?,
                guard.prepare_export_settings(&preset_id, &destination_dir, collision_policy.into())?,
            )
        };
        settings.max_parallel = max_parallel;
        Ok(self.export_engine.start_batch(sources, settings)?)
    }

    /// Starts a background batch export using an explicit/ad-hoc `ExportPresetDto` without mutating
    /// saved workspace or project presets.
    pub fn start_export_with_preset(
        &self,
        photo_ids: Vec<String>,
        preset: ExportPresetDto,
        destination_dir: String,
        collision_policy: ExportCollisionPolicyDto,
        max_parallel: u32,
    ) -> Result<u64, PhotoFfiError> {
        let (sources, mut settings) = {
            let guard = self.read()?;
            (
                guard.prepare_export_sources(&photo_ids)?,
                guard.prepare_export_settings_with_preset(
                    preset.into(),
                    &destination_dir,
                    collision_policy.into(),
                )?,
            )
        };
        settings.max_parallel = max_parallel;
        Ok(self.export_engine.start_batch(sources, settings)?)
    }

    pub fn cancel_export(&self, job_id: u64) -> Result<bool, PhotoFfiError> {
        Ok(self.export_engine.cancel_job(job_id))
    }

    pub fn cancel_all_exports(&self) -> Result<u32, PhotoFfiError> {
        Ok(self.export_engine.cancel_all() as u32)
    }

    pub fn drain_export_events(&self) -> Result<Vec<ExportEventDto>, PhotoFfiError> {
        Ok(self
            .export_engine
            .drain_events()
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn export_job_summary(
        &self,
        job_id: u64,
    ) -> Result<Option<ExportJobSummaryDto>, PhotoFfiError> {
        Ok(self.export_engine.job_summary(job_id).map(Into::into))
    }

    /// Blocks (without holding any controller lock) until the job finishes or times out.
    pub fn wait_for_export_job(
        &self,
        job_id: u64,
        timeout_ms: u64,
    ) -> Result<Option<ExportJobSummaryDto>, PhotoFfiError> {
        Ok(self
            .export_engine
            .wait_for_job(job_id, Duration::from_millis(timeout_ms))
            .map(Into::into))
    }

    // -------------------------------------------------------------------------
    // Milestone 6 & 8: Project Export Preset Overrides & Portable Bundles
    // -------------------------------------------------------------------------

    pub fn project_export_preset_overrides(&self) -> Result<Vec<ExportPresetDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard
            .project_export_preset_overrides()
            .iter()
            .map(Into::into)
            .collect())
    }

    pub fn set_project_export_preset_overrides(
        &self,
        presets: Vec<ExportPresetDto>,
    ) -> Result<Vec<ExportPresetDto>, PhotoFfiError> {
        let mut guard = self.write()?;
        let core_presets = presets.into_iter().map(Into::into).collect();
        Ok(guard
            .set_project_export_preset_overrides(core_presets)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn effective_export_presets(&self) -> Result<Vec<ExportPresetDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard
            .effective_export_presets()
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Exports any project in the workspace to a portable `.photoproject` directory or
    /// `.photoproject.zip` archive. Heavy file copying and zipping run outside the controller lock.
    pub fn export_project_package(
        &self,
        project_id: String,
        destination_path: String,
        options: PackageExportOptionsDto,
    ) -> Result<PackageExportReportDto, PhotoFfiError> {
        let core_options: PackageExportOptions = options.into();
        let inputs = {
            let guard = self.read()?;
            guard.prepare_project_package_inputs(&project_id, &core_options)?
        };
        Ok(photo_core::write_project_package(
            &inputs,
            Path::new(&destination_path),
            &core_options,
        )?
        .into())
    }

    /// Exports the active project to a portable `.photoproject` directory or `.photoproject.zip`
    /// archive. Heavy file copying and zipping run outside the controller lock.
    pub fn export_active_project_package(
        &self,
        destination_path: String,
        options: PackageExportOptionsDto,
    ) -> Result<PackageExportReportDto, PhotoFfiError> {
        let core_options: PackageExportOptions = options.into();
        let inputs = {
            let guard = self.read()?;
            let active_id = guard
                .active_project_id()
                .ok_or(CoreError::NoActiveProject)?
                .to_string();
            guard.prepare_project_package_inputs(&active_id, &core_options)?
        };
        Ok(photo_core::write_project_package(
            &inputs,
            Path::new(&destination_path),
            &core_options,
        )?
        .into())
    }

    /// Starts a non-blocking background portable project package export (directory or ZIP).
    pub fn start_export_project_package(
        &self,
        project_id: String,
        destination_path: String,
        options: PackageExportOptionsDto,
    ) -> Result<u64, PhotoFfiError> {
        let core_options: PackageExportOptions = options.into();
        let inputs = {
            let guard = self.read()?;
            guard.prepare_project_package_inputs(&project_id, &core_options)?
        };
        Ok(self.package_engine.start_export(
            inputs,
            PathBuf::from(destination_path),
            core_options,
        )?)
    }

    /// Starts a non-blocking background portable package export of the active project.
    pub fn start_export_active_project_package(
        &self,
        destination_path: String,
        options: PackageExportOptionsDto,
    ) -> Result<u64, PhotoFfiError> {
        let core_options: PackageExportOptions = options.into();
        let inputs = {
            let guard = self.read()?;
            let active_id = guard
                .active_project_id()
                .ok_or(CoreError::NoActiveProject)?
                .to_string();
            guard.prepare_project_package_inputs(&active_id, &core_options)?
        };
        Ok(self.package_engine.start_export(
            inputs,
            PathBuf::from(destination_path),
            core_options,
        )?)
    }

    /// Read-only inspection and SHA-256 verification of a portable project package.
    pub fn inspect_project_package(
        &self,
        package_path: String,
    ) -> Result<PackageInspectionReportDto, PhotoFfiError> {
        Ok(photo_core::inspect_project_package(Path::new(&package_path))?.into())
    }

    /// Verifies and transactionally imports a `.photoproject` directory or `.photoproject.zip`
    /// archive into this workspace. Heavy ZIP extraction and SHA-256 verification execute
    /// completely outside controller locks.
    pub fn import_project_package(
        &self,
        package_path: String,
        options: PackageImportOptionsDto,
    ) -> Result<PackageImportReportDto, PhotoFfiError> {
        let core_options: PackageImportOptions = options.into();
        let (store, existing_ids) = {
            let guard = self.read()?;
            guard.prepare_project_package_import()
        };
        let (manifest, report) = photo_core::import_project_package_into_store(
            &store,
            Path::new(&package_path),
            &core_options,
            &existing_ids,
        )?;
        let mut guard = self.write()?;
        Ok(guard
            .commit_imported_project_package(manifest, report, &core_options)?
            .into())
    }

    /// Starts a non-blocking background portable package import with automatic workspace commit.
    pub fn start_import_project_package(
        &self,
        package_path: String,
        options: PackageImportOptionsDto,
    ) -> Result<u64, PhotoFfiError> {
        let core_options: PackageImportOptions = options.into();
        let (store, existing_ids) = {
            let guard = self.read()?;
            guard.prepare_project_package_import()
        };
        let weak_ctrl = Arc::downgrade(&self.inner);
        let commit_hook = Box::new(
            move |manifest, report, opts: &PackageImportOptions| -> Result<PackageImportReport, CoreError> {
                if let Some(ctrl_arc) = weak_ctrl.upgrade() {
                    if let Ok(mut guard) = ctrl_arc.write() {
                        return guard.commit_imported_project_package(manifest, report, opts);
                    }
                }
                Ok(report)
            },
        );
        Ok(self.package_engine.start_import(
            store,
            PathBuf::from(package_path),
            core_options,
            existing_ids,
            Some(commit_hook),
        )?)
    }

    pub fn cancel_package_job(&self, job_id: u64) -> Result<bool, PhotoFfiError> {
        Ok(self.package_engine.cancel_job(job_id))
    }

    pub fn cancel_all_package_jobs(&self) -> Result<u32, PhotoFfiError> {
        Ok(self.package_engine.cancel_all() as u32)
    }

    pub fn drain_package_events(&self) -> Result<Vec<PackageEventDto>, PhotoFfiError> {
        Ok(self
            .package_engine
            .drain_events()
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn package_job_summary(
        &self,
        job_id: u64,
    ) -> Result<Option<PackageJobSummaryDto>, PhotoFfiError> {
        Ok(self.package_engine.job_summary(job_id).map(Into::into))
    }

    /// Blocks (without holding any controller lock) until the package job finishes or times out.
    pub fn wait_for_package_job(
        &self,
        job_id: u64,
        timeout_ms: u64,
    ) -> Result<Option<PackageJobSummaryDto>, PhotoFfiError> {
        Ok(self
            .package_engine
            .wait_for_job(job_id, Duration::from_millis(timeout_ms))
            .map(Into::into))
    }

    // -------------------------------------------------------------------------
    // Milestone 7: AI Detection Contract & Multi-Select Blur Workflows
    // -------------------------------------------------------------------------

    pub fn has_cached_detections(
        &self,
        photo_id: String,
        detector_id: String,
        detector_version: String,
    ) -> Result<bool, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        let sig = DetectorSignature::new(detector_id, detector_version)?;
        Ok(self.detection_cache.has_cached(&hash, &sig))
    }

    pub fn cached_detector_signatures(
        &self,
        photo_id: String,
    ) -> Result<Vec<DetectorSignatureDto>, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        Ok(self
            .detection_cache
            .cached_signatures(&hash)
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn detections_for_photo(
        &self,
        photo_id: String,
    ) -> Result<Vec<DetectedObjectDto>, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        Ok(self
            .detection_cache
            .get_all_for_photo(&hash)
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn projected_detections(
        &self,
        photo_id: String,
    ) -> Result<Vec<ProjectedDetectionDto>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard
            .projected_detections(&photo_id)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Loads or generates the oriented proxy image for native on-device detection without holding
    /// any controller lock during decoding.
    pub fn prepare_detection_proxy(
        &self,
        photo_id: String,
    ) -> Result<DetectionProxyInputDto, PhotoFfiError> {
        let resolution = self.read()?.resolve_detection_proxy_inputs(&photo_id)?;
        Ok(resolution.load_or_generate_proxy()?.into())
    }

    /// Ingests detected bounding boxes produced by a native platform detector on the oriented
    /// proxy image. Detection cache disk persistence runs outside controller locks.
    pub fn submit_detections(
        &self,
        photo_id: String,
        detector_id: String,
        detector_version: String,
        detections: Vec<DetectedObjectInputDto>,
    ) -> Result<Vec<ProjectedDetectionDto>, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        let sig = DetectorSignature::new(detector_id, detector_version)?;
        let core_inputs: Vec<DetectedObjectInput> =
            detections.into_iter().map(Into::into).collect();
        let _ = self.detection_cache.put(&hash, &sig, &core_inputs)?;

        let mut guard = self.write()?;
        guard.sync_detection_selections_for_photo(&photo_id, &hash, true);
        Ok(guard
            .projected_detections(&photo_id)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Runs a platform detector callback against `photo_id` with content-hash + version caching.
    /// Proxy decoding, native inference, and cache persistence all run completely outside controller locks.
    pub fn run_object_detector(
        &self,
        photo_id: String,
        detector: Box<dyn PlatformObjectDetector>,
        force_rerun: bool,
    ) -> Result<DetectionRunReportDto, PhotoFfiError> {
        let sig = DetectorSignature::new(detector.detector_id(), detector.detector_version())?;
        let resolution = {
            let guard = self.read()?;
            let res = guard.resolve_detection_proxy_inputs(&photo_id)?;
            if !force_rerun {
                if let Some(cached) = self.detection_cache.get_for_detector(&res.content_hash, &sig)
                {
                    let projected = guard.projected_detections(&photo_id)?;
                    return Ok(DetectionRunReport {
                        photo_id,
                        detector_id: sig.detector_id,
                        detector_version: sig.detector_version,
                        cache_hit: true,
                        detector_objects: cached,
                        projected_detections: projected,
                    }
                    .into());
                }
            }
            res
        };

        // Run proxy generation, platform ML inference, and disk cache write outside controller locks.
        let proxy = resolution.load_or_generate_proxy()?;
        let raw_dtos = detector.detect_objects(proxy.into())?;
        let raw_inputs: Vec<DetectedObjectInput> = raw_dtos.into_iter().map(Into::into).collect();
        let detector_objects = self
            .detection_cache
            .put(&resolution.content_hash, &sig, &raw_inputs)?;

        let mut guard = self.write()?;
        guard.sync_detection_selections_for_photo(&photo_id, &resolution.content_hash, true);
        let projected = guard.projected_detections(&photo_id)?;

        Ok(DetectionRunReport {
            photo_id,
            detector_id: sig.detector_id,
            detector_version: sig.detector_version,
            cache_hit: false,
            detector_objects,
            projected_detections: projected,
        }
        .into())
    }

    pub fn clear_detections(
        &self,
        photo_id: String,
        detector_id: Option<String>,
    ) -> Result<bool, PhotoFfiError> {
        let (_, hash) = self.read()?.resolve_photo_source(&photo_id)?;
        let removed = self
            .detection_cache
            .clear_photo(&hash, detector_id.as_deref())?;
        if removed {
            let mut guard = self.write()?;
            guard.sync_detection_selections_for_photo(&photo_id, &hash, true);
        }
        Ok(removed)
    }

    pub fn clear_all_detection_caches(&self) -> Result<(), PhotoFfiError> {
        self.detection_cache.clear_all()?;
        let mut guard = self.write()?;
        guard.clear_all_detection_selections();
        Ok(())
    }

    pub fn toggle_detection_selection(
        &self,
        photo_id: String,
        detection_id: String,
    ) -> Result<bool, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.toggle_detection_selection(&photo_id, &detection_id)?)
    }

    pub fn set_detection_selection(
        &self,
        photo_id: String,
        detection_ids: Vec<String>,
    ) -> Result<Vec<String>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.set_detection_selection(&photo_id, &detection_ids)?)
    }

    pub fn select_all_detections(&self, photo_id: String) -> Result<Vec<String>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.select_all_detections(&photo_id)?)
    }

    pub fn select_all_by_kind(
        &self,
        photo_id: String,
        kind: DetectedObjectKindDto,
    ) -> Result<Vec<String>, PhotoFfiError> {
        let mut guard = self.write()?;
        let core_kind: DetectedObjectKind = kind.into();
        Ok(guard.select_all_by_kind(&photo_id, &core_kind)?)
    }

    pub fn clear_detection_selection(&self, photo_id: String) -> Result<(), PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard.clear_detection_selection(&photo_id)?)
    }

    pub fn selected_detection_ids(&self, photo_id: String) -> Result<Vec<String>, PhotoFfiError> {
        let guard = self.read()?;
        Ok(guard.selected_detection_ids(&photo_id)?)
    }

    pub fn create_blur_layers_from_selection(
        &self,
        photo_id: String,
        border_radius: f32,
        intensity: f32,
        padding: f32,
    ) -> Result<BatchBlurResultDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .create_blur_layers_from_selection(&photo_id, border_radius, intensity, padding)?
            .into())
    }

    pub fn create_blur_layers_from_selection_with_options(
        &self,
        photo_id: String,
        options: BatchBlurOptionsDto,
    ) -> Result<BatchBlurResultDto, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .create_blur_layers_from_selection_with_options(&photo_id, options.into())?
            .into())
    }

    pub fn realign_detection_blur_layers(
        &self,
        photo_id: String,
        padding: f32,
    ) -> Result<Vec<LayerDto>, PhotoFfiError> {
        let mut guard = self.write()?;
        Ok(guard
            .realign_detection_blur_layers(&photo_id, padding)?
            .into_iter()
            .map(Into::into)
            .collect())
    }
}

impl PhotoController {
    fn read(&self) -> Result<RwLockReadGuard<'_, AppController>, PhotoFfiError> {
        self.inner.read().map_err(|err| PhotoFfiError::Internal {
            detail: format!("controller rwlock poisoned: {err}"),
        })
    }

    fn write(&self) -> Result<RwLockWriteGuard<'_, AppController>, PhotoFfiError> {
        self.inner.write().map_err(|err| PhotoFfiError::Internal {
            detail: format!("controller rwlock poisoned: {err}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_project_cover_rendition_supports_proxy_tier() {
        let root = std::env::temp_dir().join(format!("photo-ffi-cover-{}", uuid::Uuid::new_v4()));
        let src = root.join("IMG_0001.jpg");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&src, build_ffi_jpeg(3000, 2000, 3, 85)).unwrap();

        let ctrl = PhotoController::new(root.join("data").to_string_lossy().into_owned()).unwrap();
        let project = ctrl.create_project("Cover".into()).unwrap();
        assert!(ctrl
            .get_or_generate_project_cover_rendition(project.id.clone(), ImageTierDto::Proxy)
            .unwrap()
            .is_none());
        ctrl.import_photos(
            vec![src.to_string_lossy().into_owned()],
            ImportModeDto::CopyToProject,
        )
        .unwrap();
        let thumb = ctrl
            .get_or_generate_project_cover_thumbnail(project.id.clone())
            .unwrap()
            .unwrap();
        let proxy = ctrl
            .get_or_generate_project_cover_rendition(project.id, ImageTierDto::Proxy)
            .unwrap()
            .unwrap();
        assert_eq!(thumb.tier, ImageTierDto::Thumbnail);
        assert_eq!(proxy.tier, ImageTierDto::Proxy);
        assert!(proxy.width.max(proxy.height) > thumb.width.max(thumb.height));
        assert!(proxy.disk_path.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_scans_import_folder_and_classifies_picked_files() {
        let root = std::env::temp_dir().join(format!("photo-ffi-scan-{}", uuid::Uuid::new_v4()));
        let dcim = root.join("DCIM/100NIKON");
        std::fs::create_dir_all(&dcim).unwrap();
        std::fs::write(dcim.join("DSC_0002.NEF"), b"nef").unwrap();
        std::fs::write(dcim.join("DSC_0001.JPG"), b"jpg").unwrap();
        std::fs::write(dcim.join("._DSC_0001.JPG"), b"appledouble").unwrap();
        std::fs::write(dcim.join("clip.mov"), b"mov").unwrap();

        let report = scan_import_folder(root.to_string_lossy().into_owned(), true).unwrap();
        let names: Vec<_> = report.candidates.iter().map(|c| c.file_name.as_str()).collect();
        assert_eq!(names, vec!["DSC_0001.JPG", "DSC_0002.NEF"]);
        assert_eq!(report.candidates[0].format, PhotoFormatDto::Jpeg);
        assert_eq!(report.candidates[1].format, PhotoFormatDto::Raw);
        assert_eq!(report.candidates[0].relative_dir, "DCIM/100NIKON");
        assert_eq!((report.raw_count, report.jpeg_count), (1, 1));
        assert_eq!(report.skipped_unsupported, 1);

        let flat = scan_import_folder(root.to_string_lossy().into_owned(), false).unwrap();
        assert!(flat.candidates.is_empty());

        let picked = classify_import_files(vec![
            dcim.join("DSC_0002.NEF").to_string_lossy().into_owned(),
            dcim.join("clip.mov").to_string_lossy().into_owned(),
        ]);
        assert_eq!(picked.candidates.len(), 1);
        assert_eq!(picked.skipped_unsupported, 1);

        assert_eq!(classify_photo_path("IMG_1.CR3".into()), Some(PhotoFormatDto::Raw));
        assert_eq!(classify_photo_path("IMG_1.jpeg".into()), Some(PhotoFormatDto::Jpeg));
        assert_eq!(classify_photo_path("IMG_1.HEIC".into()), None);
        assert!(scan_import_folder(root.join("missing").to_string_lossy().into_owned(), true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn controller_exposes_summary_and_presets() {
        let dir = std::env::temp_dir().join(format!("photo-ffi-test-{}", uuid::Uuid::new_v4()));
        let controller = PhotoController::new(dir.to_string_lossy().into_owned())
            .expect("FFI controller should initialize");

        let summary = controller.workspace_summary().expect("summary");
        assert_eq!(summary.core_version, photo_core_version());
        assert_eq!(summary.schema_version, photo_core::PROJECT_SCHEMA_VERSION);
        assert_eq!(controller.export_presets().expect("presets").len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ffi_end_to_end_project_catalog_selects_tabs_and_revisions() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m1-{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("data");
        let src_dir = root.join("photos");
        std::fs::create_dir_all(&src_dir).unwrap();

        let p1 = src_dir.join("NEWS_001.jpg");
        let p2 = src_dir.join("NEWS_002.dng");
        // Minimal valid JPEG SOI + EOI & minimal TIFF header
        std::fs::write(&p1, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
        std::fs::write(&p2, b"II*\0\x08\0\0\0\0\0").unwrap();

        let ctrl = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();
        let r0 = ctrl.revisions().unwrap();
        assert_eq!(r0.projects, 0);
        assert_eq!(r0.catalog, 0);
        assert_eq!(r0.tabs, 0);
        assert_eq!(r0.active_photo, 0);
        assert_eq!(r0.export_presets, 0);

        let proj = ctrl.create_project("Breaking News".to_string()).unwrap();
        let r1 = ctrl.revisions().unwrap();
        assert!(r1.projects > r0.projects);
        assert!(r1.catalog > r0.catalog);

        let report = ctrl
            .import_photos(
                vec![
                    p1.to_string_lossy().into_owned(),
                    p2.to_string_lossy().into_owned(),
                ],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 2);
        let r2 = ctrl.revisions().unwrap();
        assert!(r2.catalog > r1.catalog);
        assert!(r2.projects > r1.projects);

        let id1 = report.imported[0].id.clone();
        let id2 = report.imported[1].id.clone();
        assert!(ctrl.toggle_flag(id1.clone()).unwrap());
        assert_eq!(ctrl.list_photos(PhotoFilterDto::Selects).unwrap().len(), 1);
        assert_eq!(ctrl.list_photos(PhotoFilterDto::All).unwrap().len(), 2);

        let t1 = ctrl.open_tab(id1.clone()).unwrap();
        let t2 = ctrl.open_tab(id2.clone()).unwrap();
        let r3 = ctrl.revisions().unwrap();
        assert!(r3.tabs > r2.tabs);
        assert!(r3.active_photo > r2.active_photo);

        ctrl.reorder_tab(t2.id.clone(), 0).unwrap();
        assert_eq!(ctrl.list_tabs().unwrap()[0].id, t2.id);

        ctrl.update_tab_view_state(
            t1.id.clone(),
            TabViewStateDto {
                active_tool: EditToolDto::CropAndStraighten,
                zoom_scale: 1.5,
                pan_x: 0.1,
                pan_y: -0.2,
                selected_layer_id: None,
            },
        )
        .unwrap();
        ctrl.set_tab_dirty(t1.id.clone(), true).unwrap();

        // Reopen in a fresh PhotoController to verify persistence over FFI.
        let ctrl2 = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();
        let projects = ctrl2.list_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].photo_count, 2);
        assert_eq!(projects[0].select_count, 1);

        ctrl2.open_project(proj.id.clone()).unwrap();
        let restored_tabs = ctrl2.list_tabs().unwrap();
        assert_eq!(restored_tabs.len(), 2);
        assert_eq!(restored_tabs[0].id, t2.id);
        assert_eq!(
            restored_tabs[1].view_state.active_tool,
            EditToolDto::CropAndStraighten
        );
        assert!(restored_tabs[1].is_dirty);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_milestone2_edit_graph_layers_gestures_undo_redo_and_before_after() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m2-{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("data");
        let src_dir = root.join("photos");
        std::fs::create_dir_all(&src_dir).unwrap();

        let p1 = src_dir.join("FIELD_001.jpg");
        std::fs::write(&p1, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();

        let ctrl = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();
        let proj = ctrl.create_project("Field Desk".to_string()).unwrap();
        let report = ctrl
            .import_photos(
                vec![p1.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        let photo_id = report.imported[0].id.clone();

        // Coalesced exposure slider gesture over FFI.
        ctrl.begin_gesture(photo_id.clone(), "Exposure".to_string())
            .unwrap();
        for i in 1..=5 {
            ctrl.update_gesture(
                photo_id.clone(),
                GestureUpdateDto::LightAndColor {
                    light_and_color: LightAndColorDto {
                        exposure_ev: i as f32 * 0.25,
                        contrast: 0.1,
                        highlights: 0.0,
                        shadows: 0.2,
                        temperature: 0.0,
                        tint: 0.0,
                    },
                },
            )
            .unwrap();
        }
        assert!(ctrl.commit_gesture(photo_id.clone()).unwrap());
        assert_eq!(ctrl.history_state(photo_id.clone()).unwrap().undo_count, 1);

        // Add blur & aspect-locked logo layers, reorder, resize, duplicate, delete.
        let blur = ctrl
            .add_blur_region(
                photo_id.clone(),
                Some("Face".to_string()),
                BlurRegionLayerDto {
                    bounds: NormalizedRectDto {
                        x: 0.2,
                        y: 0.2,
                        width: 0.2,
                        height: 0.2,
                    },
                    border_radius: 1.0,
                    intensity: 0.8,
                    rotation_deg: 0.0,
                    shape: Default::default(),
                    pixelated: false,
                    source_detection_id: None,
                },
            )
            .unwrap();
        let logo = ctrl
            .add_placed_image(
                photo_id.clone(),
                Some("Logo".to_string()),
                PlacedImageLayerDto {
                    asset_path: "assets/logo.png".to_string(),
                    bounds: NormalizedRectDto {
                        x: 0.7,
                        y: 0.8,
                        width: 0.2,
                        height: 0.1,
                    },
                    rotation_deg: 0.0,
                    opacity: 0.9,
                    aspect_locked: true,
                },
            )
            .unwrap();

        let resized_logo = ctrl
            .resize_overlay_layer(
                photo_id.clone(),
                logo.id.clone(),
                0.3,
                0.5,
                ResizeAnchorDto::TopLeft,
            )
            .unwrap();
        if let LayerKindDto::PlacedImage { placed } = resized_logo.kind {
            assert!(((placed.bounds.width / placed.bounds.height) - 2.0).abs() < 1e-5);
        } else {
            panic!("expected PlacedImageDto");
        }

        let reordered = ctrl
            .reorder_layer(photo_id.clone(), logo.id.clone(), 0)
            .unwrap();
        assert_eq!(reordered.layers.len(), 3);
        assert_eq!(reordered.layers[1].id, logo.id);
        assert_eq!(reordered.layers[2].id, blur.id);

        // Before/After snapshot is read-only and reflects edits.
        let snap = ctrl.get_before_after_snapshot(photo_id.clone()).unwrap();
        assert!(snap.has_edits);
        assert_eq!(snap.before.layers.len(), 1);
        assert_eq!(snap.after.layers.len(), 3);

        // Reset + undo reset restores full stack.
        let reset = ctrl.reset_photo_edits(photo_id.clone()).unwrap();
        assert_eq!(reset.layers.len(), 1);
        let undone = ctrl.undo(photo_id.clone()).unwrap().expect("undo reset");
        assert_eq!(undone.layers.len(), 3);

        // Reopen in fresh controller and verify persistence.
        let ctrl2 = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();
        ctrl2.open_project(proj.id).unwrap();
        let restored = ctrl2.get_edit_graph(photo_id).unwrap();
        assert_eq!(restored, undone);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_milestone3_decode_cache_and_background_worker() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m3-{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("data");
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();

        // Build a real 360x240 JPEG file using photo_core::DecodedImage::encode_jpeg.
        let mut pixels = vec![0u8; 360 * 240 * 3];
        for px in pixels.chunks_exact_mut(3) {
            px[0] = 210;
            px[1] = 80;
            px[2] = 40;
        }
        let encoded = DecodedImage {
            width: 360,
            height: 240,
            pixel_format: PixelFormat::Rgb8,
            pixels,
            original_width: 360,
            original_height: 240,
            exif_orientation: 1,
            icc_profile: None,
            used_embedded_preview: false,
        }
        .encode_jpeg(85)
        .unwrap();

        let photo_path = src_dir.join("FFI_M3_001.JPG");
        std::fs::write(&photo_path, &encoded).unwrap();

        let ctrl = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();
        ctrl.create_project("FFI M3 Decode".to_string()).unwrap();
        let report = ctrl
            .import_photos(
                vec![photo_path.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        let photo_id = report.imported[0].id.clone();

        // Sync decode through FFI.
        let decoded = ctrl
            .decode_photo(
                photo_id.clone(),
                DecodeModeDto::FullQuality,
                PixelFormatDto::Rgba8,
                Some(180),
            )
            .unwrap();
        assert_eq!((decoded.width, decoded.height), (180, 120));
        assert_eq!(decoded.pixels.len(), 180 * 120 * 4);

        // Background thumbnail enqueue -> wait -> drain -> cache lookup & load.
        let job_id = ctrl
            .enqueue_rendition(
                photo_id.clone(),
                ImageTierDto::Thumbnail,
                DecodePriorityDto::Visible,
                Some("ffi-grid".to_string()),
            )
            .unwrap();
        let event = ctrl
            .wait_for_decode_job(job_id, 10_000)
            .unwrap()
            .expect("decode job should complete");
        assert!(event.worker_thread.starts_with("photo-decode-"));
        match event.status {
            DecodeJobStatusDto::Completed { info } => {
                assert_eq!((info.width, info.height), (320, 213));
                assert!(info.disk_path.is_some());
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        let cached_info = ctrl
            .lookup_cached_rendition(photo_id.clone(), ImageTierDto::Thumbnail)
            .unwrap()
            .expect("thumbnail should be cached");
        assert!(cached_info.from_memory_cache);

        let loaded = ctrl
            .load_cached_rendition(
                photo_id.clone(),
                ImageTierDto::Thumbnail,
                PixelFormatDto::Rgb8,
            )
            .unwrap()
            .expect("should load cached pixels");
        assert_eq!((loaded.width, loaded.height), (320, 213));
        assert_eq!(loaded.pixels.len(), 320 * 213 * 3);

        let stats = ctrl.cache_stats().unwrap();
        assert!(stats.memory_entries >= 1);
        assert!(stats.disk_entries >= 1);

        let qstats = ctrl.decode_queue_stats().unwrap();
        assert_eq!(qstats.completed_total, 1);
        assert_eq!(qstats.queued, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_milestone4_authoritative_render_crop_blur_logo_and_parity() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m4-{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("data");
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();

        // Create a 240x160 checkerboard + color-ramp JPEG fixture.
        let (w, h) = (240u32, 160u32);
        let mut pixels = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 3) as usize;
                let check = if ((x / 8) + (y / 8)) % 2 == 0 { 220 } else { 40 };
                pixels[idx] = check;
                pixels[idx + 1] = ((x * 255) / w) as u8;
                pixels[idx + 2] = ((y * 255) / h) as u8;
            }
        }
        let encoded_jpg = DecodedImage {
            width: w,
            height: h,
            pixel_format: PixelFormat::Rgb8,
            pixels,
            original_width: w,
            original_height: h,
            exif_orientation: 1,
            icc_profile: None,
            used_embedded_preview: false,
        }
        .encode_jpeg(92)
        .unwrap();
        let photo_path = src_dir.join("ENG_M4.JPG");
        std::fs::write(&photo_path, &encoded_jpg).unwrap();

        // Create a real transparent PNG logo (minimal 1x1 or 4x4 via photo_core's image encoder?
        // Actually we can write a valid tiny RGBA PNG using raw PNG chunks — or build an uncompressed
        // 2x2 RGBA PNG with opaque red top row and transparent bottom row!).
        let png_bytes = build_minimal_rgba_png_2x2();
        let logo_path = src_dir.join("station_logo.png");
        std::fs::write(&logo_path, &png_bytes).unwrap();

        let ctrl = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();
        ctrl.create_project("FFI M4 Render".to_string()).unwrap();
        let report = ctrl
            .import_photos(
                vec![photo_path.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        let photo_id = report.imported[0].id.clone();

        // Import transparent PNG logo into project assets without modifying original.
        let asset_rel = ctrl
            .import_project_asset(logo_path.to_string_lossy().into_owned())
            .unwrap();
        assert!(asset_rel.starts_with("assets/"));
        assert_eq!(std::fs::read(&logo_path).unwrap(), png_bytes);

        // Apply Light & Color, Crop & Straighten, Blur Region, and Placed Logo over FFI.
        ctrl.update_light_and_color(
            photo_id.clone(),
            LightAndColorDto {
                exposure_ev: 0.4,
                contrast: 0.25,
                highlights: -0.3,
                shadows: 0.35,
                temperature: 0.2,
                tint: -0.1,
            },
        )
        .unwrap();
        let geom = CropAndStraightenDto {
            crop: NormalizedRectDto {
                x: 0.05,
                y: 0.05,
                width: 0.9,
                height: 0.9,
            },
            straighten_deg: 6.0,
            quarter_turns: 0,
            aspect_ratio_lock: None,
        };
        ctrl.update_crop_and_straighten(photo_id.clone(), geom)
            .unwrap();
        ctrl.add_blur_region(
            photo_id.clone(),
            Some("Face".to_string()),
            BlurRegionLayerDto {
                bounds: NormalizedRectDto {
                    x: 0.2,
                    y: 0.2,
                    width: 0.3,
                    height: 0.3,
                },
                border_radius: 1.0,
                intensity: 0.75,
                rotation_deg: 10.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: None,
            },
        )
        .unwrap();
        ctrl.add_placed_image(
            photo_id.clone(),
            Some("Logo".to_string()),
            PlacedImageLayerDto {
                asset_path: asset_rel,
                bounds: NormalizedRectDto {
                    x: 0.7,
                    y: 0.75,
                    width: 0.2,
                    height: 0.15,
                },
                rotation_deg: 0.0,
                opacity: 0.9,
                aspect_locked: true,
            },
        )
        .unwrap();

        let safe = ctrl
            .compute_safe_crop_bounds(photo_id.clone(), geom)
            .unwrap();
        let safe_standalone = compute_safe_crop_transform(w, h, geom);
        assert_eq!(safe, safe_standalone);

        let opts = RenderOptionsDto {
            pixel_format: PixelFormatDto::Rgba8,
            max_long_edge: None,
            resample_filter: ResampleFilterDto::Lanczos3,
            apply_edits: true,
        };
        let render1 = ctrl.render_photo(photo_id.clone(), opts).unwrap();
        let render2 = ctrl.render_photo(photo_id.clone(), opts).unwrap();
        assert_eq!((render1.width, render1.height), (safe.output_width, safe.output_height));
        assert_eq!(render1.applied_overlay_count, 2);
        assert_eq!(render1.checksum_sha256, render2.checksum_sha256);

        let parity = compare_image_buffers(
            render1.width,
            render1.height,
            PixelFormatDto::Rgba8,
            render1.pixels.clone(),
            render2.pixels,
        )
        .unwrap();
        assert!(parity.exact_match);
        assert!(parity.psnr_db.is_infinite());
        assert_eq!(parity.mean_delta_e, 0.0);

        // Rendering with apply_edits=false yields the unedited source dimensions.
        let before = ctrl
            .render_photo(
                photo_id,
                RenderOptionsDto {
                    pixel_format: PixelFormatDto::Rgb8,
                    max_long_edge: None,
                    resample_filter: ResampleFilterDto::Lanczos3,
                    apply_edits: false,
                },
            )
            .unwrap();
        assert_eq!((before.width, before.height), (w, h));
        assert_eq!(before.applied_overlay_count, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    fn build_minimal_rgba_png_2x2() -> Vec<u8> {
        // Minimal valid 2x2 8-bit RGBA PNG (uncompressed zlib stored block):
        // Row 0: opaque red, opaque green; Row 1: semi-transparent blue, fully transparent.
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }
        fn adler32(data: &[u8]) -> u32 {
            let (mut a, mut b) = (1u32, 0u32);
            for &byte in data {
                a = (a + byte as u32) % 65521;
                b = (b + a) % 65521;
            }
            (b << 16) | a
        }
        fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            let mut crc_in = Vec::with_capacity(4 + payload.len());
            crc_in.extend_from_slice(tag);
            crc_in.extend_from_slice(payload);
            out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
        }

        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&2u32.to_be_bytes()); // width
        ihdr.extend_from_slice(&2u32.to_be_bytes()); // height
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_chunk(&mut png, b"IHDR", &ihdr);

        let raw_scanlines: [u8; 18] = [
            0, 255, 0, 0, 255, 0, 255, 0, 255, // row 0 (filter=0)
            0, 0, 0, 255, 128, 0, 0, 0, 0, // row 1 (filter=0)
        ];
        let mut zlib = vec![0x78, 0x01, 0x01]; // zlib header + final stored block
        let len = raw_scanlines.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw_scanlines);
        zlib.extend_from_slice(&adler32(&raw_scanlines).to_be_bytes());
        push_chunk(&mut png, b"IDAT", &zlib);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn ffi_milestone5_iptc_presets_batch_export_and_metadata_readback() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m5-{}", uuid::Uuid::new_v4()));
        let src_dir = root.join("card");
        std::fs::create_dir_all(&src_dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..3u32 {
            let (w, h) = (120 + i * 10, 80);
            let jpeg = DecodedImage {
                width: w,
                height: h,
                pixel_format: PixelFormat::Rgb8,
                pixels: vec![(40 * i) as u8; (w * h * 3) as usize],
                original_width: w,
                original_height: h,
                exif_orientation: 1,
                icc_profile: None,
                used_embedded_preview: false,
            }
            .encode_jpeg(90)
            .unwrap();
            let p = src_dir.join(format!("FFI_{i}.jpg"));
            std::fs::write(&p, jpeg).unwrap();
            paths.push(p.to_string_lossy().into_owned());
        }

        let ctrl = PhotoController::new(root.join("data").to_string_lossy().into_owned()).unwrap();
        ctrl.create_project("FFI Export".into()).unwrap();
        let report = ctrl.import_photos(paths, ImportModeDto::ReferenceInPlace).unwrap();
        let ids: Vec<String> = report.imported.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids.len(), 3);

        let updated = ctrl
            .update_photo_metadata(
                ids[0].clone(),
                IptcMetadataDto {
                    caption: "Første linje\r\nAndra raden".into(),
                    byline: "Jürgen Kühn".into(),
                    credit: "dpa".into(),
                    headline: String::new(),
                    city: "Hamburg".into(),
                    country: String::new(),
                    keywords: vec!["hafen".into()],
                },
            )
            .unwrap();
        assert_eq!(updated.metadata.caption, "Første linje\nAndra raden");
        let changed = ctrl
            .apply_metadata_to_photos(
                ids.clone(),
                IptcMetadataPatchDto {
                    credit: Some("dpa / Picture Alliance".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(changed, 3);

        let rev = ctrl.revisions().unwrap().export_presets;
        let presets = ctrl.export_presets().unwrap();
        assert_eq!(presets.len(), 3);
        let custom = ctrl
            .create_export_preset(ExportPresetDto {
                id: String::new(),
                name: "Thumb 64".into(),
                max_long_edge_px: 64,
                ..presets[0].clone()
            })
            .unwrap();
        assert!(!custom.is_builtin);
        assert!(ctrl.revisions().unwrap().export_presets > rev);
        assert!(matches!(
            ctrl.update_export_preset(ExportPresetDto { jpeg_quality: 0, ..custom.clone() }),
            Err(PhotoFfiError::InvalidPreset { .. })
        ));

        let dest = root.join("out").to_string_lossy().into_owned();
        let job = ctrl
            .start_export(ids.clone(), custom.id.clone(), dest.clone(), ExportCollisionPolicyDto::Uniquify, 0)
            .unwrap();
        let summary = ctrl.wait_for_export_job(job, 60_000).unwrap().expect("finished");
        assert_eq!((summary.completed, summary.total), (3, 3));
        let events = ctrl.drain_export_events().unwrap();
        let last = events.last().unwrap();
        assert!(matches!(last.kind, ExportEventKindDto::JobFinished { was_cancelled: false }));
        assert_eq!(last.fraction, 1.0);

        let ExportItemStatusDto::Completed { file } = &summary.results[0].status else {
            panic!("{:?}", summary.results[0].status)
        };
        assert_eq!((file.width, file.height), (64, 43));
        let meta = read_jpeg_file_metadata(file.output_path.clone()).unwrap();
        let iptc = meta.iptc.unwrap();
        assert_eq!(iptc.byline, "Jürgen Kühn");
        assert_eq!(iptc.credit, "dpa / Picture Alliance");
        assert_eq!(iptc.caption, "Første linje\nAndra raden");
        assert_eq!(meta.xmp.unwrap(), iptc);
        assert_eq!(meta.iptc_digest_matches, Some(true));
        assert_eq!(meta.exif_orientation, 1);

        let single = ctrl
            .export_photo(ids[1].clone(), custom.id.clone(), dest.clone(), ExportCollisionPolicyDto::Skip)
            .unwrap();
        assert!(matches!(single, ExportOutcomeDto::Skipped { .. }));
        let single = ctrl
            .export_photo(ids[1].clone(), "full-res".into(), dest, ExportCollisionPolicyDto::Uniquify)
            .unwrap();
        let ExportOutcomeDto::Written { file } = single else { panic!() };
        assert_eq!((file.file_name.as_str(), file.width), ("FFI_1-2.jpg", 130));

        assert!(!ctrl.cancel_export(9_999).unwrap());
        ctrl.delete_export_preset(custom.id).unwrap();
        assert!(ctrl.reset_export_preset("wire-standard".into()).unwrap().is_builtin);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_milestone6_portable_bundle_roundtrip_and_integrity() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m6-{}", uuid::Uuid::new_v4()));
        let src_dir = root.join("card");
        std::fs::create_dir_all(&src_dir).unwrap();

        let (w, h) = (120u32, 80u32);
        let jpeg = DecodedImage {
            width: w,
            height: h,
            pixel_format: PixelFormat::Rgb8,
            pixels: vec![135u8; (w * h * 3) as usize],
            original_width: w,
            original_height: h,
            exif_orientation: 1,
            icc_profile: None,
            used_embedded_preview: false,
        }
        .encode_jpeg(90)
        .unwrap();
        let photo_path = src_dir.join("FFI_M6.jpg");
        std::fs::write(&photo_path, &jpeg).unwrap();
        let logo_path = src_dir.join("logo.png");
        std::fs::write(&logo_path, build_minimal_rgba_png_2x2()).unwrap();

        let ctrl_a = PhotoController::new(root.join("ws_a").to_string_lossy().into_owned()).unwrap();
        let proj = ctrl_a.create_project("FFI Handoff".into()).unwrap();
        let report = ctrl_a
            .import_photos(
                vec![photo_path.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        let photo_id = report.imported[0].id.clone();
        ctrl_a.toggle_flag(photo_id.clone()).unwrap();
        let tab = ctrl_a.open_tab(photo_id.clone()).unwrap();
        let asset = ctrl_a
            .import_project_asset(logo_path.to_string_lossy().into_owned())
            .unwrap();
        ctrl_a
            .add_blur_region(
                photo_id.clone(),
                Some("Face".into()),
                BlurRegionLayerDto {
                    bounds: NormalizedRectDto {
                        x: 0.2,
                        y: 0.2,
                        width: 0.25,
                        height: 0.25,
                    },
                    border_radius: 1.0,
                    intensity: 0.8,
                    rotation_deg: 0.0,
                    shape: Default::default(),
                    pixelated: false,
                    source_detection_id: None,
                },
            )
            .unwrap();
        ctrl_a
            .add_placed_image(
                photo_id.clone(),
                Some("Logo".into()),
                PlacedImageLayerDto {
                    asset_path: asset,
                    bounds: NormalizedRectDto {
                        x: 0.7,
                        y: 0.7,
                        width: 0.2,
                        height: 0.2,
                    },
                    rotation_deg: 0.0,
                    opacity: 0.9,
                    aspect_locked: true,
                },
            )
            .unwrap();
        ctrl_a
            .update_photo_metadata(
                photo_id.clone(),
                IptcMetadataDto {
                    caption: "Field handoff caption".into(),
                    byline: "Maja Lind".into(),
                    credit: "DR".into(),
                    headline: String::new(),
                    city: "Aarhus".into(),
                    country: "Danmark".into(),
                    keywords: vec!["news".into()],
                },
            )
            .unwrap();
        ctrl_a
            .set_project_export_preset_overrides(vec![ExportPresetDto {
                id: "wire-standard".into(),
                name: "Wire Q89".into(),
                max_long_edge_px: 100,
                jpeg_quality: 89,
                embed_iptc: true,
                allow_upscale: false,
                preserve_camera_exif: true,
                is_builtin: true,
            }])
            .unwrap();

        let render_opts = RenderOptionsDto {
            pixel_format: PixelFormatDto::Rgba8,
            max_long_edge: None,
            resample_filter: ResampleFilterDto::Lanczos3,
            apply_edits: true,
        };
        let ref_render = ctrl_a.render_photo(photo_id.clone(), render_opts).unwrap();

        let zip_path = root.join("FFI_Handoff.photoproject.zip");
        let dir_path = root.join("FFI_Handoff.photoproject");
        let export_zip = ctrl_a
            .export_active_project_package(
                zip_path.to_string_lossy().into_owned(),
                PackageExportOptionsDto::default(),
            )
            .unwrap();
        assert_eq!(export_zip.bundled_source_count, 1);
        assert_eq!(export_zip.bundled_asset_count, 1);
        assert_eq!(export_zip.export_preset_override_count, 1);

        ctrl_a
            .export_project_package(
                proj.id.clone(),
                dir_path.to_string_lossy().into_owned(),
                PackageExportOptionsDto {
                    format: PackageFormatDto::Directory,
                    ..Default::default()
                },
            )
            .unwrap();

        let inspected = inspect_project_package(zip_path.to_string_lossy().into_owned()).unwrap();
        assert!(inspected.is_valid);
        assert_eq!(inspected.select_count, 1);
        assert_eq!(inspected.open_tab_count, 1);

        // Delete original source card + workspace A, then import into fresh workspace B.
        drop(ctrl_a);
        std::fs::remove_dir_all(&src_dir).unwrap();
        std::fs::remove_dir_all(root.join("ws_a")).unwrap();

        let ctrl_b = PhotoController::new(root.join("ws_b").to_string_lossy().into_owned()).unwrap();
        let imported = ctrl_b
            .import_project_package(
                zip_path.to_string_lossy().into_owned(),
                PackageImportOptionsDto {
                    open_after_import: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(imported.project.id, proj.id);
        assert_eq!(imported.imported_photo_count, 1);
        assert_eq!(imported.imported_asset_count, 1);
        assert_eq!(ctrl_b.list_tabs().unwrap()[0].id, tab.id);
        assert_eq!(
            ctrl_b.photo_metadata(photo_id.clone()).unwrap().byline,
            "Maja Lind"
        );
        assert_eq!(
            ctrl_b.effective_export_presets().unwrap()[0].max_long_edge_px,
            100
        );
        assert_eq!(
            ctrl_b
                .render_photo(photo_id, render_opts)
                .unwrap()
                .checksum_sha256,
            ref_render.checksum_sha256
        );

        // Corrupt a file inside the directory bundle and verify IntegrityError over FFI.
        let src_entry = std::fs::read_dir(dir_path.join("sources"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut bytes = std::fs::read(&src_entry).unwrap();
        bytes[0] ^= 0xFF;
        std::fs::write(&src_entry, bytes).unwrap();

        let bad_inspect = ctrl_b
            .inspect_project_package(dir_path.to_string_lossy().into_owned())
            .unwrap();
        assert!(!bad_inspect.is_valid);
        assert_eq!(bad_inspect.issues[0].kind, PackageIssueKindDto::CorruptSourceFile);

        assert!(matches!(
            ctrl_b.import_project_package(
                dir_path.to_string_lossy().into_owned(),
                PackageImportOptionsDto::default(),
            ),
            Err(PhotoFfiError::IntegrityError { .. })
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_milestone7_callback_ingestion_multiselect_batch_blur_and_crop_alignment() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct MockFfiFaceDetector {
            calls: Arc<AtomicUsize>,
        }
        impl PlatformObjectDetector for MockFfiFaceDetector {
            fn detector_id(&self) -> String {
                "apple.vision.face".into()
            }
            fn detector_version(&self) -> String {
                "vn-rev3".into()
            }
            fn detect_objects(
                &self,
                input: DetectionProxyInputDto,
            ) -> Result<Vec<DetectedObjectInputDto>, PhotoFfiError> {
                assert!(input.width > 0 && input.height > 0);
                assert!(!input.pixels.is_empty());
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![
                    DetectedObjectInputDto {
                        id: Some("ffi-face-1".into()),
                        kind: DetectedObjectKindDto::Face,
                        bounding_box: NormalizedRectDto {
                            x: 0.25,
                            y: 0.25,
                            width: 0.15,
                            height: 0.20,
                        },
                        confidence: 0.96,
                    },
                    DetectedObjectInputDto {
                        id: Some("ffi-face-2".into()),
                        kind: DetectedObjectKindDto::Face,
                        bounding_box: NormalizedRectDto {
                            x: 0.55,
                            y: 0.30,
                            width: 0.14,
                            height: 0.18,
                        },
                        confidence: 0.91,
                    },
                ])
            }
        }

        let root = std::env::temp_dir().join(format!("photo-ffi-m7-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let (w, h) = (320u32, 240u32);
        let jpeg = DecodedImage {
            width: w,
            height: h,
            pixel_format: PixelFormat::Rgb8,
            pixels: vec![140u8; (w * h * 3) as usize],
            original_width: w,
            original_height: h,
            exif_orientation: 1,
            icc_profile: None,
            used_embedded_preview: false,
        }
        .encode_jpeg(90)
        .unwrap();
        let photo_path = root.join("FFI_M7.jpg");
        std::fs::write(&photo_path, jpeg).unwrap();

        let ctrl = PhotoController::new(root.join("data").to_string_lossy().into_owned()).unwrap();
        ctrl.create_project("FFI AI Blur".into()).unwrap();
        let imp = ctrl
            .import_photos(
                vec![photo_path.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        let photo_id = imp.imported[0].id.clone();

        // 1. Run mock Apple Neural Engine callback detector twice -> second call hits cache!
        let calls = Arc::new(AtomicUsize::new(0));
        let run1 = ctrl
            .run_object_detector(
                photo_id.clone(),
                Box::new(MockFfiFaceDetector {
                    calls: Arc::clone(&calls),
                }),
                false,
            )
            .unwrap();
        assert!(!run1.cache_hit);
        assert_eq!(run1.detector_objects.len(), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let run2 = ctrl
            .run_object_detector(
                photo_id.clone(),
                Box::new(MockFfiFaceDetector {
                    calls: Arc::clone(&calls),
                }),
                false,
            )
            .unwrap();
        assert!(run2.cache_hit);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 2. Also submit a license plate detection via direct ingestion API.
        ctrl.submit_detections(
            photo_id.clone(),
            "apple.coreml.plate".into(),
            "plate-v1".into(),
            vec![DetectedObjectInputDto {
                id: Some("ffi-plate-1".into()),
                kind: DetectedObjectKindDto::LicensePlate,
                bounding_box: NormalizedRectDto {
                    x: 0.35,
                    y: 0.70,
                    width: 0.22,
                    height: 0.09,
                },
                confidence: 0.94,
            }],
        )
        .unwrap();
        assert_eq!(ctrl.cached_detector_signatures(photo_id.clone()).unwrap().len(), 2);

        // 3. Apply Crop & Straighten, verify projected detections remain aligned.
        ctrl.update_crop_and_straighten(
            photo_id.clone(),
            CropAndStraightenDto {
                crop: NormalizedRectDto {
                    x: 0.10,
                    y: 0.10,
                    width: 0.80,
                    height: 0.80,
                },
                straighten_deg: 8.0,
                quarter_turns: 0,
                aspect_ratio_lock: None,
            },
        )
        .unwrap();
        let projected = ctrl.projected_detections(photo_id.clone()).unwrap();
        assert_eq!(projected.len(), 3);
        assert!(projected.iter().all(|p| p.is_visible_in_crop));
        assert!(projected.iter().all(|p| (p.rotation_deg - 8.0).abs() < 1e-5));

        // 4. Multi-select a subset (1 face + 1 plate) and apply blur in ONE undo step!
        ctrl.select_all_by_kind(photo_id.clone(), DetectedObjectKindDto::Face)
            .unwrap();
        assert!(!ctrl
            .toggle_detection_selection(photo_id.clone(), "ffi-face-2".into())
            .unwrap());
        ctrl.select_all_by_kind(photo_id.clone(), DetectedObjectKindDto::LicensePlate)
            .unwrap();
        assert_eq!(
            ctrl.selected_detection_ids(photo_id.clone()).unwrap(),
            vec!["ffi-face-1", "ffi-plate-1"]
        );

        let before_undo_count = ctrl.history_state(photo_id.clone()).unwrap().undo_count;
        let result = ctrl
            .create_blur_layers_from_selection(photo_id.clone(), 0.75, 0.85, 0.08)
            .unwrap();
        assert_eq!(result.created_layers.len(), 2);
        assert_eq!(
            ctrl.history_state(photo_id.clone()).unwrap().undo_count,
            before_undo_count + 1
        );
        assert_eq!(ctrl.get_edit_graph(photo_id.clone()).unwrap().layers.len(), 3);

        // Verify blur layer carries aligned rotation_deg and chosen border_radius/intensity.
        for layer in &result.created_layers {
            let LayerKindDto::BlurRegion { blur } = &layer.kind else {
                panic!("expected BlurRegion");
            };
            assert!((blur.border_radius - 0.75).abs() < 1e-6);
            assert!((blur.intensity - 0.85).abs() < 1e-6);
            assert!((blur.rotation_deg - 8.0).abs() < 1e-5);
            assert!(blur.source_detection_id.is_some());
        }

        // Single undo removes both blur layers cleanly.
        let undone = ctrl.undo(photo_id.clone()).unwrap().expect("undo batch blur");
        assert_eq!(undone.layers.len(), 1);
        let redone = ctrl.redo(photo_id).unwrap().expect("redo batch blur");
        assert_eq!(redone.layers.len(), 3);

        let _ = std::fs::remove_dir_all(&root);
    }

    fn build_ffi_jpeg(w: u32, h: u32, seed: u8, quality: u8) -> Vec<u8> {
        let mut pixels = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 3) as usize;
                pixels[idx] = ((x + seed as u32 * 5) % 256) as u8;
                pixels[idx + 1] = ((y + seed as u32 * 11) % 256) as u8;
                pixels[idx + 2] = (((x ^ y) + seed as u32 * 17) % 256) as u8;
            }
        }
        DecodedImage {
            width: w,
            height: h,
            pixel_format: PixelFormat::Rgb8,
            pixels,
            original_width: w,
            original_height: h,
            exif_orientation: 1,
            icc_profile: None,
            used_embedded_preview: false,
        }
        .encode_jpeg(quality)
        .unwrap()
    }

    fn build_unsupported_raw_fixture() -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        let entries: u16 = 3;
        tiff.extend_from_slice(&entries.to_le_bytes());
        let make = b"ProtoCam\0";
        let model = b"Z-999\0";
        let data_start = 8u32 + 2 + (entries as u32) * 12 + 4;
        // Compression = 99
        tiff.extend_from_slice(&0x0103u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&99u16.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        // Make
        tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(make.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&data_start.to_le_bytes());
        // Model
        tiff.extend_from_slice(&0x0110u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(model.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&(data_start + make.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(make);
        tiff.extend_from_slice(model);
        tiff
    }

    #[test]
    fn ffi_milestone8_typed_errors_and_background_import_package_queues() {
        let root = std::env::temp_dir().join(format!("photo-ffi-m8-{}", uuid::Uuid::new_v4()));
        let data_a = root.join("ws-a");
        let data_b = root.join("ws-b");
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();

        let ctrl = PhotoController::new(data_a.to_string_lossy().into_owned()).unwrap();
        let proj = ctrl.create_project("FFI M8 Queues".into()).unwrap();

        // 1. Typed error propagation over FFI.
        assert!(matches!(
            read_jpeg_file_metadata(src_dir.join("missing.jpg").to_string_lossy().into_owned()),
            Err(PhotoFfiError::MissingSourceFile { .. })
        ));
        assert!(matches!(
            ctrl.import_project_asset(src_dir.join("missing.png").to_string_lossy().into_owned()),
            Err(PhotoFfiError::MissingOverlayAsset { .. })
        ));
        assert!(matches!(
            ctrl.delete_export_preset("wire-standard".into()),
            Err(PhotoFfiError::InvalidPreset { .. })
        ));
        let bad_pkg = root.join("broken.photoproject.zip");
        std::fs::write(&bad_pkg, b"not-a-zip").unwrap();
        assert!(matches!(
            ctrl.inspect_project_package(bad_pkg.to_string_lossy().into_owned()),
            Err(PhotoFfiError::CorruptPackage { .. })
        ));
        // DiskFull & PermissionDenied map cleanly through From<CoreError>.
        let disk_full: PhotoFfiError = CoreError::from(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "disk full",
        ))
        .into();
        assert!(matches!(disk_full, PhotoFfiError::DiskFull { .. }));
        let perm_denied: PhotoFfiError = CoreError::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "permission denied",
        ))
        .into();
        assert!(matches!(perm_denied, PhotoFfiError::PermissionDenied { .. }));

        // Unsupported camera RAW -> PhotoFfiError::UnsupportedRaw.
        let raw_path = src_dir.join("PROTO.ARW");
        std::fs::write(&raw_path, build_unsupported_raw_fixture()).unwrap();
        let raw_rep = ctrl
            .import_photos(
                vec![raw_path.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        let raw_id = raw_rep.imported[0].id.clone();
        assert!(matches!(
            ctrl.decode_photo(
                raw_id,
                DecodeModeDto::FullQuality,
                PixelFormatDto::Rgb8,
                None
            ),
            Err(PhotoFfiError::UnsupportedRaw { .. })
        ));

        // 2. Non-blocking background import via start_import_photos (commits automatically).
        let mut jpg_paths = Vec::new();
        for i in 0..8u8 {
            let p = src_dir.join(format!("BG_{i:02}.jpg"));
            std::fs::write(&p, build_ffi_jpeg(160, 120, i, 88)).unwrap();
            jpg_paths.push(p.to_string_lossy().into_owned());
        }
        let imp_job = ctrl
            .start_import_photos(jpg_paths, ImportModeDto::ReferenceInPlace)
            .unwrap();
        let imp_summary = ctrl
            .wait_for_import_job(imp_job, 30_000)
            .unwrap()
            .expect("background import should finish");
        assert_eq!(imp_summary.imported, 8);
        assert!(imp_summary.is_finished);
        assert!(!imp_summary.was_cancelled);
        // Automatically committed to catalog (1 RAW + 8 JPEGs = 9 photos).
        assert_eq!(ctrl.catalog_counts().unwrap().total, 9);
        let imp_events = ctrl.drain_import_events().unwrap();
        assert!(matches!(
            imp_events.last().unwrap().kind,
            ImportEventKindDto::JobFinished {
                was_cancelled: false
            }
        ));

        // 3. Non-blocking background package export & import via PackageEngine.
        let bundle_zip = root.join("AsyncExport.photoproject.zip");
        let exp_job = ctrl
            .start_export_active_project_package(
                bundle_zip.to_string_lossy().into_owned(),
                PackageExportOptionsDto::default(),
            )
            .unwrap();
        let exp_summary = ctrl
            .wait_for_package_job(exp_job, 30_000)
            .unwrap()
            .expect("background package export should finish");
        assert!(matches!(
            exp_summary.outcome,
            PackageJobOutcomeDto::ExportCompleted { ref report } if report.photo_count == 9
        ));

        let ctrl_b = PhotoController::new(data_b.to_string_lossy().into_owned()).unwrap();
        let pkg_imp_job = ctrl_b
            .start_import_project_package(
                bundle_zip.to_string_lossy().into_owned(),
                PackageImportOptionsDto {
                    open_after_import: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let pkg_imp_summary = ctrl_b
            .wait_for_package_job(pkg_imp_job, 30_000)
            .unwrap()
            .expect("background package import should finish");
        assert!(matches!(
            pkg_imp_summary.outcome,
            PackageJobOutcomeDto::ImportCompleted { ref report }
                if report.project.id == proj.id && report.imported_photo_count == 9
        ));
        assert_eq!(ctrl_b.active_project_id().unwrap().as_deref(), Some(proj.id.as_str()));
        assert_eq!(ctrl_b.catalog_counts().unwrap().total, 9);
        ctrl_b.flush_persistence().unwrap();

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_milestone8_stress_interactive_edits_under_2ms_during_50_photo_batch_export() {
        use std::time::Instant;

        let root = std::env::temp_dir().join(format!("photo-ffi-m8-stress-{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("ws");
        let src_dir = root.join("photos");
        let extra_dir = root.join("extra-import");
        let export_dir = root.join("export-out");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&extra_dir).unwrap();

        let mut paths = Vec::with_capacity(50);
        for i in 0..50u8 {
            let p = src_dir.join(format!("FFI_WIRE_{i:03}.jpg"));
            std::fs::write(&p, build_ffi_jpeg(640, 480, i, 90)).unwrap();
            paths.push(p.to_string_lossy().into_owned());
        }
        let mut extra_paths = Vec::with_capacity(10);
        for i in 0..10u8 {
            let p = extra_dir.join(format!("EXTRA_{i:02}.jpg"));
            std::fs::write(&p, build_ffi_jpeg(320, 240, 100 + i, 85)).unwrap();
            extra_paths.push(p.to_string_lossy().into_owned());
        }

        let ctrl = Arc::new(PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap());
        ctrl.create_project("FFI Concurrency Benchmark".into()).unwrap();
        let report = ctrl
            .import_photos(paths, ImportModeDto::ReferenceInPlace)
            .unwrap();
        let photo_ids: Vec<String> = report.imported.iter().map(|p| p.id.clone()).collect();
        assert_eq!(photo_ids.len(), 50);

        for pid in &photo_ids {
            ctrl.update_light_and_color(
                pid.clone(),
                LightAndColorDto {
                    exposure_ev: 0.3,
                    contrast: 0.2,
                    highlights: -0.25,
                    shadows: 0.25,
                    temperature: 0.1,
                    tint: -0.05,
                },
            )
            .unwrap();
            ctrl.add_blur_region(
                pid.clone(),
                Some("Face".into()),
                BlurRegionLayerDto {
                    bounds: NormalizedRectDto {
                        x: 0.2,
                        y: 0.2,
                        width: 0.2,
                        height: 0.2,
                    },
                    border_radius: 1.0,
                    intensity: 0.75,
                    rotation_deg: 0.0,
                    shape: Default::default(),
                    pixelated: false,
                    source_detection_id: None,
                },
            )
            .unwrap();
        }

        let p0 = photo_ids[0].clone();
        let p1 = photo_ids[1].clone();
        let tab0 = ctrl.open_tab(p0.clone()).unwrap();
        let tab1 = ctrl.open_tab(p1.clone()).unwrap();

        // Launch ALL heavy background operations simultaneously:
        // 1) 50-photo batch JPEG export
        // 2) 50 background thumbnail decodes
        // 3) Background ZIP package export
        // 4) Background import of 10 additional photos
        let export_job = ctrl
            .start_export(
                photo_ids.clone(),
                "full-res".into(),
                export_dir.to_string_lossy().into_owned(),
                ExportCollisionPolicyDto::Uniquify,
                2,
            )
            .unwrap();
        let _decode_jobs = ctrl
            .enqueue_rendition_batch(
                photo_ids.clone(),
                ImageTierDto::Thumbnail,
                DecodePriorityDto::Visible,
                Some("ffi-stress".into()),
            )
            .unwrap();
        let pkg_job = ctrl
            .start_export_active_project_package(
                root.join("LiveBundle.photoproject.zip")
                    .to_string_lossy()
                    .into_owned(),
                PackageExportOptionsDto::default(),
            )
            .unwrap();
        let import_job = ctrl
            .start_import_photos(extra_paths, ImportModeDto::ReferenceInPlace)
            .unwrap();

        // Also run a concurrent UI reader thread polling revisions & tabs continuously.
        let reader_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_ctrl = Arc::clone(&ctrl);
        let reader_stop_clone = Arc::clone(&reader_stop);
        let reader_handle = std::thread::spawn(move || {
            while !reader_stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = reader_ctrl.revisions().unwrap();
                let _ = reader_ctrl.list_tabs().unwrap();
                let _ = reader_ctrl.catalog_counts().unwrap();
                std::thread::yield_now();
            }
        });

        let mut gesture_latencies = Vec::new();
        let mut mutation_latencies = Vec::new();

        // Confirm 50-photo batch export is actively running.
        assert!(!ctrl
            .export_job_summary(export_job)
            .unwrap()
            .unwrap()
            .is_finished);

        ctrl.begin_gesture(p0.clone(), "Exposure".into()).unwrap();
        for i in 1..=30 {
            let t0 = Instant::now();
            ctrl.update_gesture(
                p0.clone(),
                GestureUpdateDto::LightAndColor {
                    light_and_color: LightAndColorDto {
                        exposure_ev: -0.5 + i as f32 * 0.04,
                        contrast: 0.2,
                        highlights: -0.25,
                        shadows: 0.25,
                        temperature: 0.1,
                        tint: -0.05,
                    },
                },
            )
            .unwrap();
            gesture_latencies.push(t0.elapsed());
        }
        let t0 = Instant::now();
        ctrl.commit_gesture(p0.clone()).unwrap();
        mutation_latencies.push(t0.elapsed());

        for i in 0..8 {
            let t0 = Instant::now();
            ctrl.update_light_and_color(
                p0.clone(),
                LightAndColorDto {
                    exposure_ev: i as f32 * 0.1,
                    contrast: 0.1,
                    highlights: 0.0,
                    shadows: 0.0,
                    temperature: 0.0,
                    tint: 0.0,
                },
            )
            .unwrap();
            mutation_latencies.push(t0.elapsed());

            let t0 = Instant::now();
            ctrl.undo(p0.clone()).unwrap();
            mutation_latencies.push(t0.elapsed());

            let t0 = Instant::now();
            ctrl.redo(p0.clone()).unwrap();
            mutation_latencies.push(t0.elapsed());

            let t0 = Instant::now();
            ctrl.activate_tab(if i % 2 == 0 {
                tab0.id.clone()
            } else {
                tab1.id.clone()
            })
            .unwrap();
            mutation_latencies.push(t0.elapsed());
        }

        // Verify the 50-photo batch export was still running during interactive edits!
        assert!(
            !ctrl
                .export_job_summary(export_job)
                .unwrap()
                .unwrap()
                .is_finished,
            "50-photo batch export should still be active during interactive FFI edits"
        );

        reader_stop.store(true, std::sync::atomic::Ordering::Relaxed);
        reader_handle.join().unwrap();

        let exp_summary = ctrl
            .wait_for_export_job(export_job, 120_000)
            .unwrap()
            .expect("50-photo export should complete");
        assert_eq!(exp_summary.completed, 50);
        assert_eq!(exp_summary.failed, 0);

        let pkg_summary = ctrl
            .wait_for_package_job(pkg_job, 60_000)
            .unwrap()
            .expect("package export should complete");
        assert!(matches!(
            pkg_summary.outcome,
            PackageJobOutcomeDto::ExportCompleted { .. }
        ));

        let imp_summary = ctrl
            .wait_for_import_job(import_job, 60_000)
            .unwrap()
            .expect("background import should complete");
        assert_eq!(imp_summary.imported, 10);
        assert_eq!(ctrl.catalog_counts().unwrap().total, 60);
        assert!(ctrl.wait_for_decode_idle(60_000).unwrap());

        gesture_latencies.sort();
        mutation_latencies.sort();
        let gesture_p95 = gesture_latencies[(gesture_latencies.len() * 95) / 100];
        let mutation_median = mutation_latencies[mutation_latencies.len() / 2];
        let mutation_p95 = mutation_latencies[(mutation_latencies.len() * 95) / 100];

        assert!(
            gesture_p95 < Duration::from_millis(2),
            "FFI gesture p95 {gesture_p95:?} exceeded 2 ms budget during 50-photo export"
        );
        assert!(
            mutation_median < Duration::from_millis(2),
            "FFI edit mutation median {mutation_median:?} exceeded 2 ms budget during 50-photo export"
        );
        assert!(
            mutation_p95 < Duration::from_millis(2),
            "FFI edit mutation p95 {mutation_p95:?} exceeded 2 ms budget during 50-photo export"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ffi_pre_ios_helpers_cover_thumbnails_asset_resolution_relink_and_adhoc_export() {
        let root = std::env::temp_dir().join(format!(
            "photo-ffi-pre-ios-{}",
            std::process::id() ^ 0x51a7_9921
        ));
        let _ = std::fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        let src_dir = root.join("sources");
        let relocated_dir = root.join("relocated");
        let export_dir = root.join("exports");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&relocated_dir).unwrap();
        std::fs::create_dir_all(&export_dir).unwrap();

        let jpg_a = src_dir.join("scene_a.jpg");
        let jpg_b = src_dir.join("scene_b.jpg");
        let logo_png = src_dir.join("station_logo.png");
        std::fs::write(&jpg_a, build_ffi_jpeg(640, 400, 11, 88)).unwrap();
        std::fs::write(&jpg_b, build_ffi_jpeg(480, 320, 29, 88)).unwrap();
        std::fs::write(&logo_png, build_minimal_rgba_png_2x2()).unwrap();

        let ctrl = PhotoController::new(data_dir.to_string_lossy().into_owned()).unwrap();

        // 1. Inactive project cover thumbnails (empty project -> None, populated -> cached/generated,
        //    and disk cache still serves cover even after external source goes offline).
        let proj_empty = ctrl.create_project("Empty Shoot".to_string()).unwrap();
        assert!(ctrl
            .lookup_project_cover_thumbnail(proj_empty.id.clone())
            .unwrap()
            .is_none());
        assert!(ctrl
            .get_or_generate_project_cover_thumbnail(proj_empty.id.clone())
            .unwrap()
            .is_none());

        let proj_a = ctrl.create_project("Field Shoot A".to_string()).unwrap();
        let report_a = ctrl
            .import_photos(
                vec![jpg_a.to_string_lossy().into_owned()],
                ImportModeDto::ReferenceInPlace,
            )
            .unwrap();
        assert_eq!(report_a.imported.len(), 1);
        let photo_a_id = report_a.imported[0].id.clone();

        // Open a second project so proj_a is inactive, then also test with no active project.
        let proj_b = ctrl.create_project("Field Shoot B".to_string()).unwrap();
        ctrl.import_photos(
            vec![jpg_b.to_string_lossy().into_owned()],
            ImportModeDto::CopyToProject,
        )
        .unwrap();

        // Lookup misses before generation, then generation succeeds for inactive proj_a.
        assert!(ctrl
            .lookup_project_cover_thumbnail(proj_a.id.clone())
            .unwrap()
            .is_none());
        let cover_a = ctrl
            .get_or_generate_project_cover_thumbnail(proj_a.id.clone())
            .unwrap()
            .expect("inactive project should generate cover thumbnail");
        assert!(cover_a.width <= 320 && cover_a.height <= 320);
        let cover_disk_path = cover_a.disk_path.clone().expect("cover should be cached on disk");
        assert!(Path::new(&cover_disk_path).is_file());

        // Close active project and verify cover lookup still succeeds with zero active project.
        ctrl.close_project().unwrap();
        let hit_when_closed = ctrl
            .lookup_project_cover_thumbnail(proj_a.id.clone())
            .unwrap()
            .expect("cached cover should be readable with no active project");
        assert_eq!(hit_when_closed.disk_path.as_deref(), Some(cover_disk_path.as_str()));

        // Unknown project ID returns NotFound.
        assert!(matches!(
            ctrl.get_or_generate_project_cover_thumbnail("no-such-project".to_string()),
            Err(PhotoFfiError::NotFound { .. })
        ));

        // 2. Relink external photo source after moving the original file (SD card / bookmark path shift).
        let moved_jpg_a = relocated_dir.join("scene_a.jpg");
        std::fs::rename(&jpg_a, &moved_jpg_a).unwrap();

        // Even while external source is offline, cached cover thumbnail is still returned.
        assert!(ctrl
            .get_or_generate_project_cover_thumbnail(proj_a.id.clone())
            .unwrap()
            .is_some());

        ctrl.open_project(proj_a.id.clone()).unwrap();
        assert_eq!(ctrl.refresh_missing_status().unwrap(), 1);
        assert!(ctrl.get_photo(photo_a_id.clone()).unwrap().unwrap().is_missing);

        // Relinking to a nonexistent path fails with MissingSourceFile.
        assert!(matches!(
            ctrl.relink_photo_source(
                photo_a_id.clone(),
                relocated_dir.join("missing.jpg").to_string_lossy().into_owned(),
            ),
            Err(PhotoFfiError::MissingSourceFile { .. })
        ));

        let rev_before = ctrl.revisions().unwrap().catalog;
        let relinked = ctrl
            .relink_photo_source(
                photo_a_id.clone(),
                moved_jpg_a.to_string_lossy().into_owned(),
            )
            .unwrap();
        assert!(!relinked.is_missing);
        assert_eq!(relinked.source_path, moved_jpg_a.to_string_lossy());
        assert!(ctrl.revisions().unwrap().catalog > rev_before);

        // Managed copies cannot be relinked.
        ctrl.open_project(proj_b.id.clone()).unwrap();
        let photo_b_id = ctrl.list_photos(PhotoFilterDto::All).unwrap()[0].id.clone();
        assert!(matches!(
            ctrl.relink_photo_source(
                photo_b_id.clone(),
                moved_jpg_a.to_string_lossy().into_owned(),
            ),
            Err(PhotoFfiError::InvalidArgument { .. })
        ));

        // 3. Placed-image relative asset path resolution & traversal safety.
        let rel_asset = ctrl
            .import_project_asset(logo_png.to_string_lossy().into_owned())
            .unwrap();
        assert!(rel_asset.starts_with("assets/"));
        let abs_asset = ctrl.resolve_project_asset_path(rel_asset.clone()).unwrap();
        assert!(Path::new(&abs_asset).is_absolute());
        assert!(Path::new(&abs_asset).is_file());

        assert!(matches!(
            ctrl.resolve_project_asset_path("../escape.png".to_string()),
            Err(PhotoFfiError::InvalidArgument { .. })
        ));
        assert!(matches!(
            ctrl.resolve_project_asset_path("assets/does_not_exist.png".to_string()),
            Err(PhotoFfiError::MissingOverlayAsset { .. })
        ));

        // 4. Ad-hoc export with custom preset settings without mutating saved presets.
        let presets_before = ctrl.export_presets().unwrap();
        let adhoc_preset = ExportPresetDto {
            id: "adhoc-deadline".to_string(),
            name: "Ad-hoc Deadline".to_string(),
            max_long_edge_px: 300,
            jpeg_quality: 78,
            embed_iptc: true,
            allow_upscale: false,
            preserve_camera_exif: true,
            is_builtin: false,
        };
        let single_outcome = ctrl
            .export_photo_with_preset(
                photo_b_id.clone(),
                adhoc_preset.clone(),
                export_dir.to_string_lossy().into_owned(),
                ExportCollisionPolicyDto::Uniquify,
            )
            .unwrap();
        match single_outcome {
            ExportOutcomeDto::Written { file } => {
                assert_eq!(file.width.max(file.height), 300);
                assert!(Path::new(&file.output_path).is_file());
            }
            other => panic!("expected Written outcome, got {other:?}"),
        }

        let batch_job = ctrl
            .start_export_with_preset(
                vec![photo_b_id.clone()],
                adhoc_preset,
                export_dir.to_string_lossy().into_owned(),
                ExportCollisionPolicyDto::Uniquify,
                1,
            )
            .unwrap();
        let batch_summary = ctrl.wait_for_export_job(batch_job, 15_000).unwrap().unwrap();
        assert_eq!(batch_summary.completed, 1);
        assert_eq!(batch_summary.failed, 0);
        // Saved workspace presets must remain untouched.
        assert_eq!(ctrl.export_presets().unwrap(), presets_before);

        // Invalid ad-hoc preset returns InvalidPreset.
        let bad_preset = ExportPresetDto {
            id: "bad".to_string(),
            name: "Bad".to_string(),
            max_long_edge_px: 10, // below EXPORT_MIN_LONG_EDGE_PX
            jpeg_quality: 85,
            embed_iptc: true,
            allow_upscale: false,
            preserve_camera_exif: true,
            is_builtin: false,
        };
        assert!(matches!(
            ctrl.start_export_with_preset(
                vec![photo_b_id],
                bad_preset,
                export_dir.to_string_lossy().into_owned(),
                ExportCollisionPolicyDto::Uniquify,
                1,
            ),
            Err(PhotoFfiError::InvalidPreset { .. })
        ));

        let _ = std::fs::remove_dir_all(&root);
    }
}
