use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::{ExportPreset, ProjectManifest, ProjectSummary};
use crate::PROJECT_SCHEMA_VERSION;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectIndexEntry {
    pub summary: ProjectSummary,
    #[serde(default)]
    pub last_edited_unix_millis: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportPresetsFile {
    schema_version: u32,
    presets: Vec<ExportPreset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectsIndexFile {
    schema_version: u32,
    projects: Vec<ProjectIndexEntry>,
}

/// Manages atomic on-disk storage for projects under `data_dir`.
#[derive(Debug, Clone)]
pub struct ProjectStore {
    data_dir: PathBuf,
}

impl ProjectStore {
    pub fn new(data_dir: PathBuf) -> Result<Self, CoreError> {
        if !data_dir.as_os_str().is_empty() {
            std::fs::create_dir_all(data_dir.join("projects"))?;
        }
        Ok(Self { data_dir })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.data_dir.join("projects")
    }

    pub fn project_dir(&self, project_id: &str) -> Result<PathBuf, CoreError> {
        validate_project_id(project_id)?;
        Ok(self.projects_dir().join(project_id))
    }

    pub fn manifest_path(&self, project_id: &str) -> Result<PathBuf, CoreError> {
        Ok(self.project_dir(project_id)?.join("manifest.json"))
    }

    pub fn sources_dir(&self, project_id: &str) -> Result<PathBuf, CoreError> {
        Ok(self.project_dir(project_id)?.join("sources"))
    }

    pub fn assets_dir(&self, project_id: &str) -> Result<PathBuf, CoreError> {
        Ok(self.project_dir(project_id)?.join("assets"))
    }

    fn index_path(&self) -> PathBuf {
        self.data_dir.join("projects_index.json")
    }

    /// Workspace-wide export presets file (`<data_dir>/export_presets.json`).
    pub fn export_presets_path(&self) -> PathBuf {
        self.data_dir.join("export_presets.json")
    }

    /// Loads persisted export presets. Returns `None` when none were saved yet (or the data dir
    /// is in-memory); a corrupt file is reported as a serialization error.
    pub fn load_export_presets(&self) -> Result<Option<Vec<ExportPreset>>, CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(None);
        }
        match std::fs::read_to_string(self.export_presets_path()) {
            Ok(raw) => serde_json::from_str::<ExportPresetsFile>(&raw)
                .map(|f| Some(f.presets))
                .map_err(|err| CoreError::Serialization(format!("invalid export presets: {err}"))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(CoreError::Io(err)),
        }
    }

    /// Atomically persists export presets (built-in overrides + custom presets).
    pub fn save_export_presets(&self, presets: &[ExportPreset]) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        let file = ExportPresetsFile {
            schema_version: PROJECT_SCHEMA_VERSION,
            presets: presets.to_vec(),
        };
        atomic_write_json(&self.export_presets_path(), &file)
    }

    /// Loads the recent-projects index and reconciles it with project directories on disk.
    pub fn load_index(&self) -> Result<Vec<ProjectIndexEntry>, CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(Vec::new());
        }

        let mut entries: Vec<ProjectIndexEntry> = match std::fs::read_to_string(self.index_path()) {
            Ok(raw) => serde_json::from_str::<ProjectsIndexFile>(&raw)
                .map(|idx| idx.projects)
                .unwrap_or_default(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(CoreError::Io(err)),
        };

        // Prune any entries whose manifest no longer exists on disk.
        entries.retain(|entry| {
            self.manifest_path(&entry.summary.id)
                .map(|p| p.is_file())
                .unwrap_or(false)
        });

        let mut seen: HashSet<String> = entries.iter().map(|e| e.summary.id.clone()).collect();
        let mut discovered_any = false;

        // Discover any project folders on disk that are missing from the index.
        if let Ok(read_dir) = std::fs::read_dir(self.projects_dir()) {
            for dir_entry in read_dir.flatten() {
                let path = dir_entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(folder_id) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if seen.contains(folder_id) {
                    continue;
                }
                if let Ok(manifest) = self.load_manifest(folder_id) {
                    if seen.insert(manifest.id.clone()) {
                        entries.push(ProjectIndexEntry {
                            summary: manifest.summary(),
                            last_edited_unix_millis: manifest.last_edited_unix_millis,
                        });
                        discovered_any = true;
                    }
                }
            }
        }

        sort_index_entries(&mut entries);

        if discovered_any {
            let _ = self.save_index(&entries);
        }

        Ok(entries)
    }

    /// Atomically persists the recent-projects index.
    pub fn save_index(&self, entries: &[ProjectIndexEntry]) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        let file = ProjectsIndexFile {
            schema_version: PROJECT_SCHEMA_VERSION,
            projects: entries.to_vec(),
        };
        atomic_write_json(&self.index_path(), &file)
    }

    /// Saves a project's `manifest.json` atomically, creating the project directory if needed.
    pub fn save_manifest(&self, manifest: &ProjectManifest) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        let project_dir = self.project_dir(&manifest.id)?;
        std::fs::create_dir_all(&project_dir)?;
        atomic_write_json(&project_dir.join("manifest.json"), manifest)
    }

    /// Loads and validates a project's `manifest.json` from disk.
    pub fn load_manifest(&self, project_id: &str) -> Result<ProjectManifest, CoreError> {
        let path = self.manifest_path(project_id)?;
        let raw = std::fs::read_to_string(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CoreError::NotFound(format!("project not found: {project_id}"))
            } else {
                CoreError::Io(err)
            }
        })?;
        let manifest: ProjectManifest = serde_json::from_str(&raw)
            .map_err(|err| CoreError::Serialization(format!("invalid project manifest: {err}")))?;
        if manifest.schema_version > PROJECT_SCHEMA_VERSION {
            return Err(CoreError::UnsupportedSchemaVersion {
                found: manifest.schema_version,
                supported: PROJECT_SCHEMA_VERSION,
            });
        }
        Ok(manifest)
    }

    /// Deletes a project's directory and all managed files under it.
    /// Never touches external referenced original source files.
    pub fn delete_project_dir(&self, project_id: &str) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        let dir = self.project_dir(project_id)?;
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(CoreError::Io(err)),
        }
    }

    /// Copies a source file into `<project_dir>/sources/<photo_id>_<file_name>` without modifying
    /// the original source file.
    pub fn copy_into_managed_sources(
        &self,
        project_id: &str,
        photo_id: &str,
        source_path: &Path,
        file_name: &str,
    ) -> Result<PathBuf, CoreError> {
        let sources_dir = self.sources_dir(project_id)?;
        std::fs::create_dir_all(&sources_dir)?;
        let safe_name = sanitize_file_name(file_name);
        let dest = sources_dir.join(format!("{photo_id}_{safe_name}"));
        std::fs::copy(source_path, &dest)?;
        Ok(dest)
    }

    /// Copies a placed overlay asset (e.g. transparent PNG logo) into `<project_dir>/assets/`
    /// deduplicated by content hash, returning the relative asset path (`assets/<file>`).
    /// Never modifies the original file.
    pub fn copy_into_project_assets(
        &self,
        project_id: &str,
        source_path: &Path,
        content_hash_prefix: &str,
    ) -> Result<String, CoreError> {
        let assets_dir = self.assets_dir(project_id)?;
        std::fs::create_dir_all(&assets_dir)?;
        let orig_name = source_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("overlay.png");
        let safe_name = sanitize_file_name(orig_name);
        let file_name = format!("{content_hash_prefix}_{safe_name}");
        let dest = assets_dir.join(&file_name);
        if !dest.is_file() {
            std::fs::copy(source_path, &dest)?;
        }
        Ok(format!("assets/{file_name}"))
    }
}

pub fn sort_index_entries(entries: &mut [ProjectIndexEntry]) {
    entries.sort_by(|a, b| {
        b.last_edited_unix_millis
            .cmp(&a.last_edited_unix_millis)
            .then_with(|| b.summary.last_edited_unix_secs.cmp(&a.summary.last_edited_unix_secs))
            .then_with(|| b.summary.created_unix_secs.cmp(&a.summary.created_unix_secs))
            .then_with(|| a.summary.id.cmp(&b.summary.id))
    });
}

fn validate_project_id(project_id: &str) -> Result<(), CoreError> {
    if project_id.is_empty()
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
    {
        return Err(CoreError::InvalidArgument(format!(
            "invalid project id: {project_id}"
        )));
    }
    Ok(())
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            _ => c,
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "photo".to_string()
    } else {
        cleaned
    }
}

/// Atomically writes JSON to `path` via a sibling temporary file + `sync_all` + `rename`.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| CoreError::InvalidArgument(format!("invalid path: {}", path.display())))?;
    std::fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data.json");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));

    let serialized = serde_json::to_vec_pretty(value)
        .map_err(|err| CoreError::Serialization(err.to_string()))?;

    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&serialized)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::Io(err));
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::Io(err));
    }

    Ok(())
}
