use std::sync::Mutex;

use photo_core::{AppController, ControllerRevisions, CoreError, ExportPreset, WorkspaceSummary};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PhotoFfiError {
    #[error("I/O error: {detail}")]
    Io { detail: String },
    #[error("Invalid argument: {detail}")]
    InvalidArgument { detail: String },
    #[error("Not found: {detail}")]
    NotFound { detail: String },
    #[error("Internal error: {detail}")]
    Internal { detail: String },
}

impl From<CoreError> for PhotoFfiError {
    fn from(value: CoreError) -> Self {
        match value {
            CoreError::Io(err) => Self::Io {
                detail: err.to_string(),
            },
            CoreError::InvalidArgument(detail) => Self::InvalidArgument { detail },
            CoreError::NotFound(detail) => Self::NotFound { detail },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ControllerRevisionsDto {
    pub projects: u64,
    pub catalog: u64,
    pub tabs: u64,
    pub presets: u64,
}

impl From<ControllerRevisions> for ControllerRevisionsDto {
    fn from(value: ControllerRevisions) -> Self {
        Self {
            projects: value.projects,
            catalog: value.catalog,
            tabs: value.tabs,
            presets: value.presets,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceSummaryDto {
    pub core_version: String,
    pub schema_version: u32,
    pub data_dir: String,
    pub project_count: u32,
    pub open_tab_count: u32,
}

impl From<WorkspaceSummary> for WorkspaceSummaryDto {
    fn from(value: WorkspaceSummary) -> Self {
        Self {
            core_version: value.core_version,
            schema_version: value.schema_version,
            data_dir: value.data_dir,
            project_count: value.project_count,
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
}
