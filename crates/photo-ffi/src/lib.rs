use std::sync::Mutex;

use photo_core::{
    AppController, AspectRatioLock, BeforeAfterSnapshot, BlurRegionLayer, CatalogCounts,
    ControllerRevisions, CoreError, CropAndStraighten, EditTool, ExportPreset, GestureUpdate,
    HistoryState, ImportFailure, ImportMode, ImportReport, IptcMetadata, Layer, LayerKind,
    LightAndColor, NormalizedRect, PhotoAdjustments, PhotoEditGraph, PhotoFilter, PhotoFormat,
    PhotoItem, PlacedImageLayer, ProjectSummary, ResizeAnchor, TabItem, TabViewState,
    WorkspaceSummary,
};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PhotoFfiError {
    #[error("I/O error: {detail}")]
    Io { detail: String },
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
    #[error("Internal error: {detail}")]
    Internal { detail: String },
}

impl From<CoreError> for PhotoFfiError {
    fn from(value: CoreError) -> Self {
        match value {
            CoreError::Io(err) => Self::Io {
                detail: err.to_string(),
            },
            CoreError::Serialization(detail) => Self::Serialization { detail },
            CoreError::InvalidArgument(detail) => Self::InvalidArgument { detail },
            CoreError::NotFound(detail) => Self::NotFound { detail },
            CoreError::NoActiveProject => Self::NoActiveProject,
            CoreError::UnsupportedSchemaVersion { found, supported } => {
                Self::UnsupportedSchemaVersion { found, supported }
            }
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
    pub max_long_edge_px: u32,
    pub jpeg_quality: u8,
    pub embed_iptc: bool,
}

impl From<&ExportPreset> for ExportPresetDto {
    fn from(value: &ExportPreset) -> Self {
        Self {
            id: value.id.clone(),
            name: value.name.clone(),
            max_long_edge_px: value.max_long_edge_px,
            jpeg_quality: value.jpeg_quality,
            embed_iptc: value.embed_iptc,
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
}

impl From<PhotoFilterDto> for PhotoFilter {
    fn from(value: PhotoFilterDto) -> Self {
        match value {
            PhotoFilterDto::All => Self::All,
            PhotoFilterDto::Selects => Self::Selects,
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
}

impl From<IptcMetadata> for IptcMetadataDto {
    fn from(value: IptcMetadata) -> Self {
        Self {
            caption: value.caption,
            byline: value.byline,
            credit: value.credit,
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
    pub missing: u32,
}

impl From<CatalogCounts> for CatalogCountsDto {
    fn from(value: CatalogCounts) -> Self {
        Self {
            total: value.total,
            selects: value.selects,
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
pub struct BlurRegionLayerDto {
    pub bounds: NormalizedRectDto,
    pub border_radius: f32,
    pub intensity: f32,
    pub rotation_deg: f32,
    pub source_detection_id: Option<String>,
}

impl From<BlurRegionLayer> for BlurRegionLayerDto {
    fn from(value: BlurRegionLayer) -> Self {
        Self {
            bounds: value.bounds.into(),
            border_radius: value.border_radius,
            intensity: value.intensity,
            rotation_deg: value.rotation_deg,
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

/// Thread-safe UniFFI facade over `photo_core::AppController`.
#[derive(uniffi::Object)]
pub struct PhotoController {
    inner: Mutex<AppController>,
}

#[uniffi::export]
impl PhotoController {
    #[uniffi::constructor]
    pub fn new(data_dir: String) -> Result<Self, PhotoFfiError> {
        let controller = AppController::new(&data_dir)?;
        Ok(Self {
            inner: Mutex::new(controller),
        })
    }

    pub fn revisions(&self) -> Result<ControllerRevisionsDto, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.revisions().into())
    }

    pub fn workspace_summary(&self) -> Result<WorkspaceSummaryDto, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.workspace_summary().into())
    }

    pub fn export_presets(&self) -> Result<Vec<ExportPresetDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.export_presets().iter().map(Into::into).collect())
    }

    // -------------------------------------------------------------------------
    // Projects
    // -------------------------------------------------------------------------

    pub fn list_projects(&self) -> Result<Vec<ProjectSummaryDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.list_projects().iter().map(Into::into).collect())
    }

    pub fn active_project(&self) -> Result<Option<ProjectSummaryDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.active_project().map(Into::into))
    }

    pub fn active_project_id(&self) -> Result<Option<String>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.active_project_id().map(ToString::to_string))
    }

    pub fn create_project(&self, name: String) -> Result<ProjectSummaryDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.create_project(&name)?.into())
    }

    pub fn open_project(&self, project_id: String) -> Result<ProjectSummaryDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.open_project(&project_id)?.into())
    }

    pub fn close_project(&self) -> Result<(), PhotoFfiError> {
        let mut guard = self.lock()?;
        guard.close_project();
        Ok(())
    }

    pub fn rename_project(
        &self,
        project_id: String,
        new_name: String,
    ) -> Result<ProjectSummaryDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.rename_project(&project_id, &new_name)?.into())
    }

    pub fn delete_project(&self, project_id: String) -> Result<(), PhotoFfiError> {
        let mut guard = self.lock()?;
        guard.delete_project(&project_id)?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Catalog & Import
    // -------------------------------------------------------------------------

    pub fn import_photos(
        &self,
        paths: Vec<String>,
        mode: ImportModeDto,
    ) -> Result<ImportReportDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.import_photos(&paths, mode.into())?.into())
    }

    pub fn list_photos(&self, filter: PhotoFilterDto) -> Result<Vec<PhotoItemDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard
            .list_photos(filter.into())
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn get_photo(&self, photo_id: String) -> Result<Option<PhotoItemDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.get_photo(&photo_id).map(Into::into))
    }

    pub fn catalog_counts(&self) -> Result<CatalogCountsDto, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.catalog_counts().into())
    }

    pub fn refresh_missing_status(&self) -> Result<u32, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.refresh_missing_status()?)
    }

    pub fn remove_photos(&self, photo_ids: Vec<String>) -> Result<u32, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.remove_photos(&photo_ids)?)
    }

    // -------------------------------------------------------------------------
    // Review & Selects
    // -------------------------------------------------------------------------

    pub fn toggle_flag(&self, photo_id: String) -> Result<bool, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.toggle_flag(&photo_id)?)
    }

    pub fn toggle_flags(&self, photo_ids: Vec<String>) -> Result<Vec<PhotoItemDto>, PhotoFfiError> {
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
        Ok(guard.set_flagged(&photo_ids, is_flagged)?)
    }

    pub fn last_viewed_photo_id(&self) -> Result<Option<String>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.last_viewed_photo_id().map(ToString::to_string))
    }

    pub fn set_last_viewed_photo(&self, photo_id: Option<String>) -> Result<(), PhotoFfiError> {
        let mut guard = self.lock()?;
        guard.set_last_viewed_photo(photo_id.as_deref())?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Multi-Photo Tabs
    // -------------------------------------------------------------------------

    pub fn list_tabs(&self) -> Result<Vec<TabItemDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.list_tabs().iter().map(Into::into).collect())
    }

    pub fn active_tab_id(&self) -> Result<Option<String>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.active_tab_id().map(ToString::to_string))
    }

    pub fn active_tab(&self) -> Result<Option<TabItemDto>, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.active_tab().map(Into::into))
    }

    pub fn open_tab(&self, photo_id: String) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.open_tab(&photo_id)?.into())
    }

    pub fn activate_tab(&self, tab_id: String) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.activate_tab(&tab_id)?.into())
    }

    pub fn reorder_tab(&self, tab_id: String, to_index: u32) -> Result<(), PhotoFfiError> {
        let mut guard = self.lock()?;
        guard.reorder_tab(&tab_id, to_index as usize)?;
        Ok(())
    }

    pub fn close_tab(&self, tab_id: String) -> Result<Option<String>, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.close_tab(&tab_id)?)
    }

    pub fn close_all_tabs(&self) -> Result<(), PhotoFfiError> {
        let mut guard = self.lock()?;
        guard.close_all_tabs()?;
        Ok(())
    }

    pub fn update_tab_view_state(
        &self,
        tab_id: String,
        view_state: TabViewStateDto,
    ) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.update_tab_view_state(&tab_id, view_state.into())?.into())
    }

    pub fn set_tab_dirty(
        &self,
        tab_id: String,
        is_dirty: bool,
    ) -> Result<TabItemDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.set_tab_dirty(&tab_id, is_dirty)?.into())
    }

    // -------------------------------------------------------------------------
    // Non-Destructive Edit Graph, Layer Stack & Undo/Redo
    // -------------------------------------------------------------------------

    pub fn get_edit_graph(&self, photo_id: String) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.get_edit_graph(&photo_id)?.into())
    }

    pub fn get_before_after_snapshot(
        &self,
        photo_id: String,
    ) -> Result<BeforeAfterSnapshotDto, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.get_before_after_snapshot(&photo_id)?.into())
    }

    pub fn history_state(&self, photo_id: String) -> Result<HistoryStateDto, PhotoFfiError> {
        let guard = self.lock()?;
        Ok(guard.history_state(&photo_id)?.into())
    }

    pub fn update_light_and_color(
        &self,
        photo_id: String,
        light_and_color: LightAndColorDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard
            .update_light_and_color(&photo_id, light_and_color.into())?
            .into())
    }

    pub fn update_crop_and_straighten(
        &self,
        photo_id: String,
        geometry: CropAndStraightenDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard
            .update_crop_and_straighten(&photo_id, geometry.into())?
            .into())
    }

    pub fn update_source_adjustments(
        &self,
        photo_id: String,
        adjustments: PhotoAdjustmentsDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard
            .update_source_adjustments(&photo_id, adjustments.into())?
            .into())
    }

    pub fn rotate_photo_quarter_turn(
        &self,
        photo_id: String,
        clockwise: bool,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard
            .rotate_photo_quarter_turn(&photo_id, clockwise)?
            .into())
    }

    pub fn set_crop_aspect_ratio_lock(
        &self,
        photo_id: String,
        lock: Option<AspectRatioLockDto>,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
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
        let mut guard = self.lock()?;
        Ok(guard.rename_layer(&photo_id, &layer_id, &new_name)?.into())
    }

    pub fn set_layer_visible(
        &self,
        photo_id: String,
        layer_id: String,
        visible: bool,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard
            .set_layer_visible(&photo_id, &layer_id, visible)?
            .into())
    }

    pub fn toggle_layer_visibility(
        &self,
        photo_id: String,
        layer_id: String,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.toggle_layer_visibility(&photo_id, &layer_id)?.into())
    }

    pub fn reorder_layer(
        &self,
        photo_id: String,
        layer_id: String,
        to_overlay_index: u32,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard
            .reorder_layer(&photo_id, &layer_id, to_overlay_index as usize)?
            .into())
    }

    pub fn duplicate_layer(
        &self,
        photo_id: String,
        layer_id: String,
    ) -> Result<LayerDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.duplicate_layer(&photo_id, &layer_id)?.into())
    }

    pub fn delete_layer(
        &self,
        photo_id: String,
        layer_id: String,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.delete_layer(&photo_id, &layer_id)?.into())
    }

    pub fn reset_photo_edits(
        &self,
        photo_id: String,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.reset_photo_edits(&photo_id)?.into())
    }

    pub fn begin_gesture(
        &self,
        photo_id: String,
        label: String,
    ) -> Result<String, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.begin_gesture(&photo_id, &label)?)
    }

    pub fn update_gesture(
        &self,
        photo_id: String,
        update: GestureUpdateDto,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.update_gesture(&photo_id, update.into())?.into())
    }

    pub fn commit_gesture(&self, photo_id: String) -> Result<bool, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.commit_gesture(&photo_id)?)
    }

    pub fn cancel_gesture(
        &self,
        photo_id: String,
    ) -> Result<PhotoEditGraphDto, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.cancel_gesture(&photo_id)?.into())
    }

    pub fn undo(&self, photo_id: String) -> Result<Option<PhotoEditGraphDto>, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.undo(&photo_id)?.map(Into::into))
    }

    pub fn redo(&self, photo_id: String) -> Result<Option<PhotoEditGraphDto>, PhotoFfiError> {
        let mut guard = self.lock()?;
        Ok(guard.redo(&photo_id)?.map(Into::into))
    }
}

impl PhotoController {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, AppController>, PhotoFfiError> {
        self.inner.lock().map_err(|err| PhotoFfiError::Internal {
            detail: format!("controller mutex poisoned: {err}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
