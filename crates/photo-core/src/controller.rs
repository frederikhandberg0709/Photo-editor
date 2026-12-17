use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::{
    core_version,
    model::{ExportPreset, ProjectSummary, TabItem, WorkspaceSummary},
    PROJECT_SCHEMA_VERSION,
};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid argument: {0}")]
    InvalidArgument(String),
    #[error("Not found: {0}")]
    NotFound(String),
}

/// Monotonic revision counters so frontends refresh only changed slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControllerRevisions {
    pub projects: u64,
    pub catalog: u64,
    pub tabs: u64,
    pub presets: u64,
}

/// Platform-agnostic root controller owning workspace state, projects, tabs, and export presets.
#[derive(Debug)]
pub struct AppController {
    data_dir: PathBuf,
    revisions: ControllerRevisions,
    projects: Vec<ProjectSummary>,
    open_tabs: Vec<TabItem>,
    active_tab_id: Option<String>,
    export_presets: Vec<ExportPreset>,
}

impl AppController {
    /// Creates a new controller anchored at `data_dir`.
    pub fn new(data_dir: impl AsRef<Path>) -> Result<Self, CoreError> {
        let data_dir = data_dir.as_ref().to_path_buf();
        if !data_dir.as_os_str().is_empty() {
            std::fs::create_dir_all(&data_dir)?;
        }

        Ok(Self {
            data_dir,
            revisions: ControllerRevisions::default(),
            projects: Vec::new(),
            open_tabs: Vec::new(),
            active_tab_id: None,
            export_presets: default_newsroom_presets(),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn revisions(&self) -> ControllerRevisions {
        self.revisions
    }

    pub fn workspace_summary(&self) -> WorkspaceSummary {
        WorkspaceSummary {
            core_version: core_version().to_string(),
            schema_version: PROJECT_SCHEMA_VERSION,
            data_dir: self.data_dir.to_string_lossy().into_owned(),
            project_count: self.projects.len() as u32,
            open_tab_count: self.open_tabs.len() as u32,
        }
    }

    pub fn list_projects(&self) -> &[ProjectSummary] {
        &self.projects
    }

    pub fn list_tabs(&self) -> &[TabItem] {
        &self.open_tabs
    }

    pub fn active_tab_id(&self) -> Option<&str> {
        self.active_tab_id.as_deref()
    }

    pub fn export_presets(&self) -> &[ExportPreset] {
        &self.export_presets
    }
}

/// Built-in newsroom JPEG export presets available out of the box.
pub fn default_newsroom_presets() -> Vec<ExportPreset> {
    vec![
        ExportPreset {
            id: "wire-standard".to_string(),
            name: "Wire Standard (2048px)".to_string(),
            max_long_edge_px: 2048,
            jpeg_quality: 85,
            embed_iptc: true,
        },
        ExportPreset {
            id: "web-fast".to_string(),
            name: "Web Fast (1600px)".to_string(),
            max_long_edge_px: 1600,
            jpeg_quality: 80,
            embed_iptc: true,
        },
        ExportPreset {
            id: "full-res".to_string(),
            name: "Full Resolution (92%)".to_string(),
            max_long_edge_px: 0,
            jpeg_quality: 92,
            embed_iptc: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initializes_with_default_newsroom_presets() {
        let dir = std::env::temp_dir().join(format!("photo-core-test-{}", uuid::Uuid::new_v4()));
        let controller = AppController::new(&dir).expect("controller should initialize");

        let summary = controller.workspace_summary();
        assert_eq!(summary.core_version, core_version());
        assert_eq!(summary.schema_version, PROJECT_SCHEMA_VERSION);
        assert_eq!(summary.project_count, 0);
        assert_eq!(summary.open_tab_count, 0);
        assert_eq!(controller.export_presets().len(), 3);
        assert!(controller.export_presets().iter().all(|p| p.embed_iptc));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
