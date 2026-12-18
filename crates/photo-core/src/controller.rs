use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cache::{CacheConfig, CacheStats, CachedImageInfo, ImageCache, ImageTier};
use crate::decoder::{
    DecodeOptions, DecodedImage, DecodedLinearImage, DefaultImageDecoder, ImageDecoder,
    PixelFormat,
};
use crate::detection::DetectionCache;
use crate::edit::{
    BeforeAfterSnapshot, GestureUpdate, HistoryState, PhotoEditGraph, PhotoHistory, ResizeAnchor,
};
use crate::error::CoreError;
use crate::export::ExportEngine;
use crate::jobs::{stage_photo_imports, ImportEngine, ImportPreparation, PackageEngine};
use crate::model::{
    AspectRatioLock, BlurRegionLayer, CatalogCounts, CropAndStraighten, ExportPreset, ImportMode,
    ImportReport, IptcMetadata, Layer, LightAndColor, PhotoAdjustments, PhotoFilter, PhotoFormat, PhotoItem,
    PlacedImageLayer, ProjectManifest, ProjectSummary, TabItem, TabViewState, WorkspaceSummary,
};
use crate::render::{
    compute_safe_crop_transform, render_decoded_image_cancellable, render_linear_image,
    sha256_hex, FileOverlayAssetProvider, OverlayImage, RenderOptions, RenderedImage,
    SafeCropTransform,
};
use crate::store::{sort_index_entries, ProjectIndexEntry, ProjectStore};
use crate::worker::{
    DecodeEvent, DecodePriority, DecodeQueueStats, DecodeRequest, DecodeWorker,
};
use crate::{core_version, PROJECT_SCHEMA_VERSION};

mod detection;
mod metadata_export;
mod package;
pub use detection::DetectionProxyResolution;
pub use metadata_export::merge_export_presets;

/// Lock-free lookup plan for resolving a project's cover photo `(source_path, content_hash)`
/// without requiring that project to be the currently open active project.
#[derive(Debug, Clone)]
pub enum ProjectCoverLookup {
    /// Already resolved in memory from the active project (or `None` if the project has no photos).
    Resolved(Option<(PathBuf, String)>),
    /// Inactive project whose manifest should be read from disk outside controller locks.
    LoadFromStore {
        project_id: String,
        store: ProjectStore,
    },
}

impl ProjectCoverLookup {
    /// Resolves `(source_path, content_hash)` for the project's cover photo, or `None` if empty.
    pub fn resolve(self) -> Result<Option<(PathBuf, String)>, CoreError> {
        match self {
            Self::Resolved(value) => Ok(value),
            Self::LoadFromStore { project_id, store } => {
                let manifest = store.load_manifest(&project_id)?;
                Ok(extract_cover_photo_source(&manifest))
            }
        }
    }
}

fn extract_cover_photo_source(manifest: &ProjectManifest) -> Option<(PathBuf, String)> {
    let cover = manifest
        .cover_photo_id
        .as_deref()
        .and_then(|cover_id| manifest.photos.iter().find(|p| p.id == cover_id))
        .or_else(|| manifest.photos.first())?;
    let hash = if cover.content_hash.is_empty() {
        cover.id.clone()
    } else {
        cover.content_hash.clone()
    };
    Some((PathBuf::from(&cover.source_path), hash))
}

/// Monotonic revision counters so frontends refresh only changed slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControllerRevisions {
    pub projects: u64,
    pub catalog: u64,
    pub tabs: u64,
    pub active_photo: u64,
    pub export_presets: u64,
}

/// Platform-agnostic root controller owning workspace state, projects, catalog, tabs, and presets.
#[derive(Debug)]
pub struct AppController {
    store: ProjectStore,
    cache: Arc<ImageCache>,
    detection_cache: Arc<DetectionCache>,
    worker: Arc<DecodeWorker>,
    revisions: ControllerRevisions,
    project_index: Vec<ProjectIndexEntry>,
    project_summaries: Vec<ProjectSummary>,
    active_project: Option<ProjectManifest>,
    /// O(1) lookup from `photo_id` -> index into `active_project.photos`.
    photo_index_by_id: HashMap<String, usize>,
    edit_histories: HashMap<String, PhotoHistory>,
    detection_selections: HashMap<String, HashSet<String>>,
    export_presets: Vec<ExportPreset>,
    export_engine: Arc<ExportEngine>,
    import_engine: Arc<ImportEngine>,
    package_engine: Arc<PackageEngine>,
    last_timestamp_millis: i64,
    index_dirty: bool,
}

impl AppController {
    /// Creates a new controller anchored at `data_dir` and loads existing recent projects.
    pub fn new(data_dir: impl AsRef<Path>) -> Result<Self, CoreError> {
        let store = ProjectStore::new(data_dir.as_ref().to_path_buf())?;
        let cache_dir = if store.data_dir().as_os_str().is_empty() {
            None
        } else {
            Some(store.data_dir().join("cache"))
        };
        let detection_cache_dir = cache_dir.as_ref().map(|d| d.join("detections"));
        let cache = Arc::new(ImageCache::new(cache_dir, CacheConfig::default())?);
        let detection_cache = Arc::new(DetectionCache::new(detection_cache_dir)?);
        let worker = Arc::new(DecodeWorker::new(Arc::clone(&cache)));

        let project_index = store.load_index()?;
        let project_summaries = project_index.iter().map(|e| e.summary.clone()).collect();
        let last_timestamp_millis = project_index
            .iter()
            .map(|e| e.last_edited_unix_millis)
            .max()
            .unwrap_or(0);

        // A corrupt presets file falls back to the built-ins rather than blocking startup.
        let export_presets =
            merge_export_presets(store.load_export_presets().ok().flatten().unwrap_or_default());

        Ok(Self {
            store,
            cache,
            detection_cache,
            worker,
            revisions: ControllerRevisions::default(),
            project_index,
            project_summaries,
            active_project: None,
            photo_index_by_id: HashMap::new(),
            edit_histories: HashMap::new(),
            detection_selections: HashMap::new(),
            export_presets,
            export_engine: Arc::new(ExportEngine::new()),
            import_engine: Arc::new(ImportEngine::new()),
            package_engine: Arc::new(PackageEngine::new()),
            last_timestamp_millis,
            index_dirty: false,
        })
    }

    pub fn data_dir(&self) -> &Path {
        self.store.data_dir()
    }

    /// Returns a clone of the underlying `ProjectStore` handle (usable outside controller locks).
    pub fn project_store(&self) -> ProjectStore {
        self.store.clone()
    }

    /// Returns a shared handle to the background photo import engine.
    pub fn import_engine(&self) -> Arc<ImportEngine> {
        Arc::clone(&self.import_engine)
    }

    /// Returns a shared handle to the background portable package engine.
    pub fn package_engine(&self) -> Arc<PackageEngine> {
        Arc::clone(&self.package_engine)
    }

    /// Flushes any deferred index writes and background durability `fsync`s to disk.
    pub fn flush_persistence(&mut self) -> Result<(), CoreError> {
        if self.index_dirty {
            self.store.save_index(&self.project_index)?;
            self.index_dirty = false;
        }
        self.store.flush_durability();
        Ok(())
    }

    pub fn revisions(&self) -> ControllerRevisions {
        self.revisions
    }

    pub fn workspace_summary(&self) -> WorkspaceSummary {
        WorkspaceSummary {
            core_version: core_version().to_string(),
            schema_version: PROJECT_SCHEMA_VERSION,
            data_dir: self.store.data_dir().to_string_lossy().into_owned(),
            project_count: self.project_summaries.len() as u32,
            active_project_id: self.active_project.as_ref().map(|p| p.id.clone()),
            open_tab_count: self
                .active_project
                .as_ref()
                .map(|p| p.open_tabs.len() as u32)
                .unwrap_or(0),
        }
    }

    pub fn export_presets(&self) -> &[ExportPreset] {
        &self.export_presets
    }

    // -------------------------------------------------------------------------
    // Project persistence
    // -------------------------------------------------------------------------

    /// Lists all projects sorted by most recently edited first.
    pub fn list_projects(&self) -> &[ProjectSummary] {
        &self.project_summaries
    }

    /// Returns the currently open project summary, if any.
    pub fn active_project(&self) -> Option<ProjectSummary> {
        self.active_project.as_ref().map(ProjectManifest::summary)
    }

    pub fn active_project_id(&self) -> Option<&str> {
        self.active_project.as_ref().map(|p| p.id.as_str())
    }

    /// Creates, persists, and opens a new project.
    pub fn create_project(&mut self, name: &str) -> Result<ProjectSummary, CoreError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "project name must not be empty".to_string(),
            ));
        }

        let (now_secs, now_millis) = self.next_timestamps();
        let manifest = ProjectManifest {
            schema_version: PROJECT_SCHEMA_VERSION,
            id: uuid::Uuid::new_v4().to_string(),
            name: trimmed.to_string(),
            created_unix_secs: now_secs,
            last_edited_unix_secs: now_secs,
            last_edited_unix_millis: now_millis,
            cover_photo_id: None,
            last_viewed_photo_id: None,
            active_tab_id: None,
            photos: Vec::new(),
            open_tabs: Vec::new(),
            photo_edits: BTreeMap::new(),
            export_preset_overrides: Vec::new(),
        };

        let summary = manifest.summary();
        self.store.save_manifest_sync(&manifest)?;
        self.upsert_index_entry(summary.clone(), now_millis)?;
        self.worker.cancel_all();
        self.active_project = Some(manifest);
        self.photo_index_by_id.clear();
        self.edit_histories.clear();
        self.detection_selections.clear();

        self.revisions.projects += 1;
        self.revisions.catalog += 1;
        self.revisions.tabs += 1;
        self.revisions.active_photo += 1;

        Ok(summary)
    }

    /// Opens an existing project from disk, verifying source file availability and restoring tabs.
    pub fn open_project(&mut self, project_id: &str) -> Result<ProjectSummary, CoreError> {
        let mut manifest = self.store.load_manifest(project_id)?;
        let mut repaired = false;

        // Refresh missing-file status without modifying any source files.
        for photo in &mut manifest.photos {
            let missing = !Path::new(&photo.source_path).is_file();
            if photo.is_missing != missing {
                photo.is_missing = missing;
                repaired = true;
            }
        }

        // Reconcile open tabs against catalog entries and sanitize view state.
        let photo_lookup: HashMap<&str, (&str, bool)> = manifest
            .photos
            .iter()
            .map(|p| (p.id.as_str(), (p.file_name.as_str(), p.is_flagged)))
            .collect();

        let prev_tab_len = manifest.open_tabs.len();
        manifest
            .open_tabs
            .retain(|tab| photo_lookup.contains_key(tab.photo_id.as_str()));
        if manifest.open_tabs.len() != prev_tab_len {
            repaired = true;
        }

        for tab in &mut manifest.open_tabs {
            if let Some(&(file_name, is_flagged)) = photo_lookup.get(tab.photo_id.as_str()) {
                if tab.title != file_name {
                    tab.title = file_name.to_string();
                    repaired = true;
                }
                if tab.is_flagged != is_flagged {
                    tab.is_flagged = is_flagged;
                    repaired = true;
                }
            }
            let sanitized = tab.view_state.clone().sanitized();
            if tab.view_state != sanitized {
                tab.view_state = sanitized;
                repaired = true;
            }
        }

        // Ensure active_tab_id refers to an existing open tab.
        if let Some(ref active_id) = manifest.active_tab_id {
            if !manifest.open_tabs.iter().any(|t| &t.id == active_id) {
                manifest.active_tab_id = manifest.open_tabs.first().map(|t| t.id.clone());
                repaired = true;
            }
        } else if let Some(first) = manifest.open_tabs.first() {
            manifest.active_tab_id = Some(first.id.clone());
            repaired = true;
        }

        // Ensure last_viewed_photo_id refers to an existing photo.
        if let Some(ref viewed_id) = manifest.last_viewed_photo_id {
            if !photo_lookup.contains_key(viewed_id.as_str()) {
                manifest.last_viewed_photo_id = manifest
                    .active_tab_id
                    .as_deref()
                    .and_then(|tid| manifest.open_tabs.iter().find(|t| t.id == tid))
                    .map(|t| t.photo_id.clone());
                repaired = true;
            }
        }

        // Ensure cover_photo_id refers to an existing photo.
        if let Some(ref cover_id) = manifest.cover_photo_id {
            if !photo_lookup.contains_key(cover_id.as_str()) {
                manifest.cover_photo_id = manifest.photos.first().map(|p| p.id.clone());
                repaired = true;
            }
        } else if let Some(first) = manifest.photos.first() {
            manifest.cover_photo_id = Some(first.id.clone());
            repaired = true;
        }

        // Validate and sanitize per-photo edit graphs, pruning orphans and unedited entries.
        let mut sanitized_edits: BTreeMap<String, PhotoEditGraph> = BTreeMap::new();
        for (photo_id, raw_graph) in std::mem::take(&mut manifest.photo_edits) {
            if !photo_lookup.contains_key(photo_id.as_str()) {
                repaired = true;
                continue;
            }
            let valid = raw_graph.clone().validate_and_sanitize()?;
            if valid != raw_graph {
                repaired = true;
            }
            if !valid.is_unedited() {
                sanitized_edits.insert(photo_id, valid);
            } else {
                repaired = true;
            }
        }
        manifest.photo_edits = sanitized_edits;

        for photo in &mut manifest.photos {
            let has_edits = manifest
                .photo_edits
                .get(&photo.id)
                .is_some_and(|g| !g.is_unedited());
            if photo.has_edits != has_edits {
                photo.has_edits = has_edits;
                repaired = true;
            }
            if refresh_export_state(photo, manifest.photo_edits.get(&photo.id)) {
                repaired = true;
            }
        }

        // Validate and deduplicate any project-level export preset overrides.
        let mut seen_preset_ids: HashSet<String> = HashSet::new();
        let mut valid_overrides: Vec<ExportPreset> =
            Vec::with_capacity(manifest.export_preset_overrides.len());
        let prev_overrides_len = manifest.export_preset_overrides.len();
        for preset in std::mem::take(&mut manifest.export_preset_overrides) {
            if preset.id.trim().is_empty() || !seen_preset_ids.insert(preset.id.clone()) {
                repaired = true;
                continue;
            }
            match preset.clone().validated() {
                Ok(valid) => {
                    if valid != preset {
                        repaired = true;
                    }
                    valid_overrides.push(valid);
                }
                Err(_) => {
                    repaired = true;
                }
            }
        }
        if valid_overrides.len() != prev_overrides_len {
            repaired = true;
        }
        manifest.export_preset_overrides = valid_overrides;

        let summary = manifest.summary();
        let millis = manifest.last_edited_unix_millis;
        if repaired {
            self.store.save_manifest(&manifest)?;
        }
        self.upsert_index_entry(summary.clone(), millis)?;
        self.worker.cancel_all();
        self.active_project = Some(manifest);
        self.rebuild_photo_index();
        self.edit_histories.clear();
        self.detection_selections.clear();

        self.revisions.catalog += 1;
        self.revisions.tabs += 1;
        self.revisions.active_photo += 1;

        Ok(summary)
    }

    /// Closes the currently active project without deleting it from disk.
    pub fn close_project(&mut self) {
        if self.active_project.take().is_some() {
            self.worker.cancel_all();
            let _ = self.flush_persistence();
            self.photo_index_by_id.clear();
            self.edit_histories.clear();
            self.detection_selections.clear();
            self.revisions.catalog += 1;
            self.revisions.tabs += 1;
            self.revisions.active_photo += 1;
        }
    }

    /// Renames a project on disk and updates the recent-projects index.
    pub fn rename_project(
        &mut self,
        project_id: &str,
        new_name: &str,
    ) -> Result<ProjectSummary, CoreError> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "project name must not be empty".to_string(),
            ));
        }

        let (now_secs, now_millis) = self.next_timestamps();

        let is_active = self
            .active_project
            .as_ref()
            .is_some_and(|p| p.id == project_id);

        let summary = if is_active {
            let manifest = self.active_project.as_mut().expect("checked above");
            manifest.name = trimmed.to_string();
            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(manifest)?;
            manifest.summary()
        } else {
            let mut manifest = self.store.load_manifest(project_id)?;
            manifest.name = trimmed.to_string();
            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(&manifest)?;
            manifest.summary()
        };

        self.upsert_index_entry(summary.clone(), now_millis)?;
        self.revisions.projects += 1;

        Ok(summary)
    }

    /// Deletes a project's metadata and managed files from disk.
    /// External referenced source photos are never modified or deleted.
    pub fn delete_project(&mut self, project_id: &str) -> Result<(), CoreError> {
        let manifest_path = self.store.manifest_path(project_id)?;
        let exists_in_index = self
            .project_index
            .iter()
            .any(|e| e.summary.id == project_id);
        let exists_on_disk = manifest_path.is_file();

        if !exists_in_index && !exists_on_disk {
            return Err(CoreError::NotFound(format!(
                "project not found: {project_id}"
            )));
        }

        self.store.delete_project_dir(project_id)?;
        self.project_index.retain(|e| e.summary.id != project_id);
        self.rebuild_summaries();
        self.store.save_index(&self.project_index)?;

        self.revisions.projects += 1;

        if self
            .active_project
            .as_ref()
            .is_some_and(|p| p.id == project_id)
        {
            self.active_project = None;
            self.photo_index_by_id.clear();
            self.edit_histories.clear();
            self.detection_selections.clear();
            self.revisions.catalog += 1;
            self.revisions.tabs += 1;
            self.revisions.active_photo += 1;
        }

        Ok(())
    }

    // -------------------------------------------------------------------------
    // Photo catalog & import
    // -------------------------------------------------------------------------

    /// Snapshots active-project state so photo inspection, SHA-256 hashing, and managed copies
    /// can execute completely outside controller locks (sync or via [`ImportEngine`]).
    pub fn prepare_photo_import(&self) -> Result<ImportPreparation, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let existing_source_paths: HashSet<String> = manifest
            .photos
            .iter()
            .map(|p| p.source_path.clone())
            .collect();
        let existing_content_hashes: HashSet<String> = manifest
            .photos
            .iter()
            .map(|p| p.content_hash.clone())
            .collect();
        let imported_unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Ok(ImportPreparation {
            project_id: manifest.id.clone(),
            store: self.store.clone(),
            existing_source_paths,
            existing_content_hashes,
            imported_unix_secs,
        })
    }

    /// Commits previously staged [`PhotoItem`]s (from [`stage_photo_imports`] or [`ImportEngine`])
    /// into `project_id` under a brief write lock, deduplicating against concurrent imports.
    pub fn commit_staged_imports(
        &mut self,
        project_id: &str,
        items: &[PhotoItem],
    ) -> Result<u32, CoreError> {
        if items.is_empty() {
            return Ok(0);
        }

        let (now_secs, now_millis) = self.next_timestamps();

        let is_active = self
            .active_project
            .as_ref()
            .is_some_and(|p| p.id == project_id);

        if is_active {
            let (added, summary, millis) = {
                let manifest = self
                    .active_project
                    .as_mut()
                    .expect("active project checked");
                let existing_paths: HashSet<String> = manifest
                    .photos
                    .iter()
                    .filter(|p| !p.is_managed_copy)
                    .map(|p| p.source_path.clone())
                    .collect();
                let existing_ids: HashSet<String> =
                    manifest.photos.iter().map(|p| p.id.clone()).collect();
                let mut existing_hashes: HashSet<String> = manifest
                    .photos
                    .iter()
                    .map(|p| p.content_hash.clone())
                    .collect();

                let mut added = 0u32;
                for item in items {
                    if existing_ids.contains(&item.id) {
                        continue;
                    }
                    if !item.is_managed_copy && existing_paths.contains(&item.source_path) {
                        continue;
                    }
                    if is_duplicate_managed_copy(item, &mut existing_hashes) {
                        continue;
                    }
                    let idx = manifest.photos.len();
                    if manifest.cover_photo_id.is_none() {
                        manifest.cover_photo_id = Some(item.id.clone());
                    }
                    self.photo_index_by_id.insert(item.id.clone(), idx);
                    manifest.photos.push(item.clone());
                    added += 1;
                }
                if added == 0 {
                    return Ok(0);
                }
                manifest.last_edited_unix_secs = now_secs;
                manifest.last_edited_unix_millis = now_millis;
                self.store.save_manifest(manifest)?;
                (added, manifest.summary(), manifest.last_edited_unix_millis)
            };

            self.upsert_index_entry(summary, millis)?;
            self.revisions.catalog += 1;
            self.revisions.projects += 1;
            return Ok(added);
        }

        // If the user switched away from `project_id` while background import was running,
        // still commit safely to its on-disk manifest if the project still exists.
        let mut manifest = self.store.load_manifest(project_id)?;
        let existing_paths: HashSet<String> = manifest
            .photos
            .iter()
            .filter(|p| !p.is_managed_copy)
            .map(|p| p.source_path.clone())
            .collect();
        let existing_ids: HashSet<String> = manifest.photos.iter().map(|p| p.id.clone()).collect();
        let mut existing_hashes: HashSet<String> = manifest
            .photos
            .iter()
            .map(|p| p.content_hash.clone())
            .collect();
        let mut added = 0u32;
        for item in items {
            if existing_ids.contains(&item.id)
                || (!item.is_managed_copy && existing_paths.contains(&item.source_path))
                || is_duplicate_managed_copy(item, &mut existing_hashes)
            {
                continue;
            }
            if manifest.cover_photo_id.is_none() {
                manifest.cover_photo_id = Some(item.id.clone());
            }
            manifest.photos.push(item.clone());
            added += 1;
        }
        if added > 0 {
            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(&manifest)?;
            let summary = manifest.summary();
            self.upsert_index_entry(summary, now_millis)?;
            self.revisions.projects += 1;
        }
        Ok(added)
    }

    /// Starts a non-blocking background photo import job on [`ImportEngine`].
    /// Call [`Self::commit_import_job`] after completion when using `AppController` directly
    /// (the FFI `PhotoController` commits automatically upon completion).
    pub fn start_import_photos<P: AsRef<Path>>(
        &self,
        paths: &[P],
        mode: ImportMode,
    ) -> Result<u64, CoreError> {
        let prep = self.prepare_photo_import()?;
        let path_bufs: Vec<PathBuf> = paths.iter().map(|p| p.as_ref().to_path_buf()).collect();
        self.import_engine.start_import(prep, path_bufs, mode, None)
    }

    /// Commits staged items from a finished [`ImportEngine`] job into its project catalog.
    pub fn commit_import_job(&mut self, job_id: u64) -> Result<u32, CoreError> {
        let Some((project_id, items)) = self.import_engine.take_staged_items(job_id) else {
            return Ok(0);
        };
        self.commit_staged_imports(&project_id, &items)
    }

    /// Registers imported RAW/JPEG photos into the active project.
    ///
    /// In [`ImportMode::ReferenceInPlace`], originals are inspected read-only and never copied or altered.
    /// In [`ImportMode::CopyToProject`], originals are copied into the project's managed `sources/` folder
    /// without altering the original files.
    pub fn import_photos<P: AsRef<Path>>(
        &mut self,
        paths: &[P],
        mode: ImportMode,
    ) -> Result<ImportReport, CoreError> {
        let mut prep = self.prepare_photo_import()?;
        let (now_secs, _) = self.next_timestamps();
        prep.imported_unix_secs = now_secs;
        let report = stage_photo_imports(&prep, paths, mode, None, |_, _| {});
        if !report.imported.is_empty() {
            self.commit_staged_imports(&prep.project_id, &report.imported)?;
        }
        Ok(report)
    }

    /// Returns all photos in the active project, or an empty slice if no project is open.
    pub fn photos(&self) -> &[PhotoItem] {
        self.active_project
            .as_ref()
            .map(|p| p.photos.as_slice())
            .unwrap_or(&[])
    }

    /// Queries photos in the active project filtered by `All`, `Selects` or `Completed`.
    pub fn list_photos(&self, filter: PhotoFilter) -> Vec<PhotoItem> {
        let Some(manifest) = self.active_project.as_ref() else {
            return Vec::new();
        };
        match filter {
            PhotoFilter::All => manifest.photos.clone(),
            PhotoFilter::Selects => manifest
                .photos
                .iter()
                .filter(|p| p.is_flagged)
                .cloned()
                .collect(),
            PhotoFilter::Completed => manifest
                .photos
                .iter()
                .filter(|p| p.is_edit_completed)
                .cloned()
                .collect(),
        }
    }

    pub fn get_photo(&self, photo_id: &str) -> Option<&PhotoItem> {
        let manifest = self.active_project.as_ref()?;
        if let Some(&idx) = self.photo_index_by_id.get(photo_id) {
            if let Some(photo) = manifest.photos.get(idx) {
                if photo.id == photo_id {
                    return Some(photo);
                }
            }
        }
        manifest.photos.iter().find(|p| p.id == photo_id)
    }

    pub fn catalog_counts(&self) -> CatalogCounts {
        let Some(manifest) = self.active_project.as_ref() else {
            return CatalogCounts::default();
        };
        let mut selects = 0u32;
        let mut completed = 0u32;
        let mut missing = 0u32;
        for photo in &manifest.photos {
            if photo.is_flagged {
                selects += 1;
            }
            if photo.is_edit_completed {
                completed += 1;
            }
            if photo.is_missing {
                missing += 1;
            }
        }
        CatalogCounts {
            total: manifest.photos.len() as u32,
            selects,
            completed,
            missing,
        }
    }

    /// Snapshots `(project_id, [(photo_id, source_path, current_is_missing)])` so filesystem
    /// availability checks can run outside controller locks.
    #[allow(clippy::type_complexity)]
    pub fn snapshot_missing_status_paths(
        &self,
    ) -> Result<(String, Vec<(String, String, bool)>), CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let entries = manifest
            .photos
            .iter()
            .map(|p| (p.id.clone(), p.source_path.clone(), p.is_missing))
            .collect();
        Ok((manifest.id.clone(), entries))
    }

    /// Applies filesystem missing-status results computed outside controller locks.
    pub fn apply_missing_status_updates(
        &mut self,
        project_id: &str,
        updates: &[(String, bool)],
    ) -> Result<u32, CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;
        if manifest.id != project_id {
            return Ok(0);
        }
        let mut changed = false;
        for (photo_id, is_missing) in updates {
            if let Some(&idx) = self.photo_index_by_id.get(photo_id.as_str()) {
                if let Some(photo) = manifest.photos.get_mut(idx) {
                    if photo.id == *photo_id && photo.is_missing != *is_missing {
                        photo.is_missing = *is_missing;
                        changed = true;
                    }
                }
            }
        }
        let missing_count = manifest.photos.iter().filter(|p| p.is_missing).count() as u32;
        if changed {
            self.store.save_manifest(manifest)?;
            self.revisions.catalog += 1;
        }
        Ok(missing_count)
    }

    /// Re-checks filesystem availability of all photos in the active project without modifying originals.
    /// Returns the number of currently missing photos.
    pub fn refresh_missing_status(&mut self) -> Result<u32, CoreError> {
        let (project_id, snapshot) = self.snapshot_missing_status_paths()?;
        let mut updates = Vec::new();
        for (photo_id, source_path, prev_missing) in snapshot {
            let is_missing = !Path::new(&source_path).is_file();
            if is_missing != prev_missing {
                updates.push((photo_id, is_missing));
            }
        }
        self.apply_missing_status_updates(&project_id, &updates)
    }

    /// Updates the external `source_path` of a non-managed catalog photo (e.g. after resolving
    /// a security-scoped bookmark or remounting an external volume), clearing `is_missing` and
    /// preserving photo ID, content hash, edits, tabs, and cached renditions.
    pub fn apply_relinked_photo_source(
        &mut self,
        photo_id: &str,
        new_source_path: &str,
    ) -> Result<PhotoItem, CoreError> {
        let trimmed = new_source_path.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "relink source path must not be empty".to_string(),
            ));
        }

        let (updated_photo, changed, active_touched) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;
            let idx = *self
                .photo_index_by_id
                .get(photo_id)
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
            let active_id = active_photo_id_in_manifest(manifest);
            let photo = manifest
                .photos
                .get_mut(idx)
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
            if photo.is_managed_copy {
                return Err(CoreError::InvalidArgument(format!(
                    "cannot relink managed project copy: {photo_id}"
                )));
            }
            let changed = photo.source_path != trimmed || photo.is_missing;
            photo.source_path = trimmed.to_string();
            photo.is_missing = false;
            (
                photo.clone(),
                changed,
                active_id.as_deref() == Some(photo_id),
            )
        };

        if changed {
            self.persist_active_project_edit()?;
            self.revisions.catalog += 1;
            if active_touched {
                self.revisions.active_photo += 1;
            }
        }
        Ok(updated_photo)
    }

    /// Validates that `new_source_path` exists on disk and relinks a non-managed catalog photo to it.
    pub fn relink_photo_source(
        &mut self,
        photo_id: &str,
        new_source_path: &str,
    ) -> Result<PhotoItem, CoreError> {
        let trimmed = new_source_path.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "relink source path must not be empty".to_string(),
            ));
        }
        if !Path::new(trimmed).is_file() {
            return Err(CoreError::MissingSourceFile {
                path: trimmed.to_string(),
            });
        }
        self.apply_relinked_photo_source(photo_id, trimmed)
    }

    /// Removes photos from the active project catalog.
    /// Never modifies or deletes external original files; only deletes project-managed copies if present.
    pub fn remove_photos(&mut self, photo_ids: &[String]) -> Result<u32, CoreError> {
        if photo_ids.is_empty() {
            return Ok(0);
        }

        let remove_set: HashSet<&str> = photo_ids.iter().map(String::as_str).collect();
        let (now_secs, now_millis) = self.next_timestamps();

        let (removed_count, tabs_changed, active_photo_changed, summary_and_millis) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;

            let mut managed_to_delete: Vec<PathBuf> = Vec::new();
            let prev_len = manifest.photos.len();
            manifest.photos.retain(|p| {
                if remove_set.contains(p.id.as_str()) {
                    if p.is_managed_copy {
                        managed_to_delete.push(PathBuf::from(&p.source_path));
                    }
                    false
                } else {
                    true
                }
            });

            let removed_count = (prev_len - manifest.photos.len()) as u32;
            if removed_count == 0 {
                return Ok(0);
            }

            for managed_path in managed_to_delete {
                let _ = std::fs::remove_file(managed_path);
            }

            let prev_tabs_len = manifest.open_tabs.len();
            let prev_active_tab = manifest.active_tab_id.clone();
            let prev_viewed = manifest.last_viewed_photo_id.clone();

            manifest
                .open_tabs
                .retain(|t| !remove_set.contains(t.photo_id.as_str()));
            manifest
                .photo_edits
                .retain(|pid, _| !remove_set.contains(pid.as_str()));
            let tabs_changed = manifest.open_tabs.len() != prev_tabs_len;

            if let Some(ref active_tid) = manifest.active_tab_id {
                if !manifest.open_tabs.iter().any(|t| &t.id == active_tid) {
                    manifest.active_tab_id = manifest.open_tabs.first().map(|t| t.id.clone());
                }
            }

            if let Some(ref viewed_id) = manifest.last_viewed_photo_id {
                if remove_set.contains(viewed_id.as_str()) {
                    manifest.last_viewed_photo_id = manifest
                        .active_tab_id
                        .as_deref()
                        .and_then(|tid| manifest.open_tabs.iter().find(|t| t.id == tid))
                        .map(|t| t.photo_id.clone());
                }
            }

            if let Some(ref cover_id) = manifest.cover_photo_id {
                if remove_set.contains(cover_id.as_str()) {
                    manifest.cover_photo_id = manifest.photos.first().map(|p| p.id.clone());
                }
            }

            let active_photo_changed =
                manifest.active_tab_id != prev_active_tab || manifest.last_viewed_photo_id != prev_viewed;

            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(manifest)?;

            (
                removed_count,
                tabs_changed,
                active_photo_changed,
                (manifest.summary(), manifest.last_edited_unix_millis),
            )
        };

        self.rebuild_photo_index();
        self.upsert_index_entry(summary_and_millis.0, summary_and_millis.1)?;
        for id in photo_ids {
            self.edit_histories.remove(id);
            self.detection_selections.remove(id);
        }
        self.revisions.catalog += 1;
        self.revisions.projects += 1;
        if tabs_changed {
            self.revisions.tabs += 1;
        }
        if active_photo_changed {
            self.revisions.active_photo += 1;
        }

        Ok(removed_count)
    }

    // -------------------------------------------------------------------------
    // Review & Selects
    // -------------------------------------------------------------------------

    /// Toggles `is_flagged` on a single photo and returns the new flagged state.
    pub fn toggle_flag(&mut self, photo_id: &str) -> Result<bool, CoreError> {
        let updated = self.toggle_flags(&[photo_id.to_string()])?;
        Ok(updated[0].is_flagged)
    }

    /// Toggles `is_flagged` on one or more photos atomically.
    pub fn toggle_flags(&mut self, photo_ids: &[String]) -> Result<Vec<PhotoItem>, CoreError> {
        if photo_ids.is_empty() {
            return Ok(Vec::new());
        }

        // Deduplicate while preserving caller order so toggling the same ID twice in one call
        // doesn't accidentally cancel itself out.
        let mut unique_ids: Vec<&str> = Vec::with_capacity(photo_ids.len());
        let mut seen = HashSet::with_capacity(photo_ids.len());
        for id in photo_ids {
            if seen.insert(id.as_str()) {
                unique_ids.push(id.as_str());
            }
        }

        let (now_secs, now_millis) = self.next_timestamps();

        let (updated_items, tabs_touched, active_touched, summary, millis) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;

            // Validate every photo ID before mutating anything.
            for &id in &unique_ids {
                if !manifest.photos.iter().any(|p| p.id == id) {
                    return Err(CoreError::NotFound(format!("photo not found: {id}")));
                }
            }

            let mut updated_flags: HashMap<String, bool> = HashMap::with_capacity(unique_ids.len());
            let mut updated_items: Vec<PhotoItem> = Vec::with_capacity(unique_ids.len());

            for photo in &mut manifest.photos {
                if seen.contains(photo.id.as_str()) {
                    photo.is_flagged = !photo.is_flagged;
                    updated_flags.insert(photo.id.clone(), photo.is_flagged);
                    updated_items.push(photo.clone());
                }
            }

            let mut tabs_touched = false;
            for tab in &mut manifest.open_tabs {
                if let Some(&flagged) = updated_flags.get(&tab.photo_id) {
                    tab.is_flagged = flagged;
                    tabs_touched = true;
                }
            }

            let active_photo_id = active_photo_id_in_manifest(manifest);
            let active_touched = active_photo_id
                .as_deref()
                .is_some_and(|id| updated_flags.contains_key(id));

            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(manifest)?;

            (
                updated_items,
                tabs_touched,
                active_touched,
                manifest.summary(),
                manifest.last_edited_unix_millis,
            )
        };

        self.upsert_index_entry(summary, millis)?;
        self.revisions.catalog += 1;
        self.revisions.projects += 1;
        if tabs_touched {
            self.revisions.tabs += 1;
        }
        if active_touched {
            self.revisions.active_photo += 1;
        }

        Ok(updated_items)
    }

    /// Sets `is_flagged` explicitly on one or more photos atomically.
    /// Returns the number of photos whose flag state actually changed.
    pub fn set_flagged(&mut self, photo_ids: &[String], is_flagged: bool) -> Result<u32, CoreError> {
        if photo_ids.is_empty() {
            return Ok(0);
        }

        let target_set: HashSet<&str> = photo_ids.iter().map(String::as_str).collect();
        let (now_secs, now_millis) = self.next_timestamps();

        let (changed_count, tabs_touched, active_touched, summary_and_millis) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;

            for &id in &target_set {
                if !manifest.photos.iter().any(|p| p.id == id) {
                    return Err(CoreError::NotFound(format!("photo not found: {id}")));
                }
            }

            let mut changed_ids: HashSet<String> = HashSet::new();
            for photo in &mut manifest.photos {
                if target_set.contains(photo.id.as_str()) && photo.is_flagged != is_flagged {
                    photo.is_flagged = is_flagged;
                    changed_ids.insert(photo.id.clone());
                }
            }

            if changed_ids.is_empty() {
                return Ok(0);
            }

            let mut tabs_touched = false;
            for tab in &mut manifest.open_tabs {
                if changed_ids.contains(&tab.photo_id) {
                    tab.is_flagged = is_flagged;
                    tabs_touched = true;
                }
            }

            let active_photo_id = active_photo_id_in_manifest(manifest);
            let active_touched = active_photo_id
                .as_deref()
                .is_some_and(|id| changed_ids.contains(id));

            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(manifest)?;

            (
                changed_ids.len() as u32,
                tabs_touched,
                active_touched,
                (manifest.summary(), manifest.last_edited_unix_millis),
            )
        };

        self.upsert_index_entry(summary_and_millis.0, summary_and_millis.1)?;
        self.revisions.catalog += 1;
        self.revisions.projects += 1;
        if tabs_touched {
            self.revisions.tabs += 1;
        }
        if active_touched {
            self.revisions.active_photo += 1;
        }

        Ok(changed_count)
    }

    /// Returns the last-viewed photo ID shared seamlessly between Review and Edit.
    pub fn last_viewed_photo_id(&self) -> Option<&str> {
        self.active_project
            .as_ref()?
            .last_viewed_photo_id
            .as_deref()
    }

    /// Sets the last-viewed photo ID in the active project.
    pub fn set_last_viewed_photo(&mut self, photo_id: Option<&str>) -> Result<(), CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        if let Some(id) = photo_id {
            if !manifest.photos.iter().any(|p| p.id == id) {
                return Err(CoreError::NotFound(format!("photo not found: {id}")));
            }
        }

        let next = photo_id.map(ToString::to_string);
        if manifest.last_viewed_photo_id == next {
            return Ok(());
        }

        manifest.last_viewed_photo_id = next;
        self.store.save_manifest(manifest)?;
        self.revisions.active_photo += 1;

        Ok(())
    }

    // -------------------------------------------------------------------------
    // Multi-photo tab management
    // -------------------------------------------------------------------------

    pub fn list_tabs(&self) -> &[TabItem] {
        self.active_project
            .as_ref()
            .map(|p| p.open_tabs.as_slice())
            .unwrap_or(&[])
    }

    pub fn active_tab_id(&self) -> Option<&str> {
        self.active_project.as_ref()?.active_tab_id.as_deref()
    }

    pub fn active_tab(&self) -> Option<&TabItem> {
        let manifest = self.active_project.as_ref()?;
        let active_id = manifest.active_tab_id.as_deref()?;
        manifest.open_tabs.iter().find(|t| t.id == active_id)
    }

    /// Opens a tab for `photo_id` (or activates the existing tab if already open),
    /// updating `active_tab_id` and `last_viewed_photo_id`.
    pub fn open_tab(&mut self, photo_id: &str) -> Result<TabItem, CoreError> {
        let (now_secs, now_millis) = self.next_timestamps();

        let (tab, summary, millis) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;

            let photo = manifest
                .photos
                .iter()
                .find(|p| p.id == photo_id)
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?
                .clone();

            let tab = if let Some(existing) = manifest
                .open_tabs
                .iter_mut()
                .find(|t| t.photo_id == photo_id)
            {
                existing.title = photo.file_name.clone();
                existing.is_flagged = photo.is_flagged;
                let cloned = existing.clone();
                manifest.active_tab_id = Some(cloned.id.clone());
                manifest.last_viewed_photo_id = Some(photo.id.clone());
                cloned
            } else {
                let new_tab = TabItem {
                    id: uuid::Uuid::new_v4().to_string(),
                    photo_id: photo.id.clone(),
                    title: photo.file_name.clone(),
                    is_flagged: photo.is_flagged,
                    is_dirty: photo.has_edits,
                    view_state: TabViewState::default(),
                };
                manifest.active_tab_id = Some(new_tab.id.clone());
                manifest.last_viewed_photo_id = Some(photo.id.clone());
                manifest.open_tabs.push(new_tab.clone());
                new_tab
            };

            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(manifest)?;
            (tab, manifest.summary(), manifest.last_edited_unix_millis)
        };

        self.upsert_index_entry(summary, millis)?;
        self.revisions.tabs += 1;
        self.revisions.active_photo += 1;
        self.revisions.projects += 1;

        Ok(tab)
    }

    /// Activates an already-open tab by `tab_id` and syncs `last_viewed_photo_id`.
    pub fn activate_tab(&mut self, tab_id: &str) -> Result<TabItem, CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        let tab = manifest
            .open_tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| CoreError::NotFound(format!("tab not found: {tab_id}")))?
            .clone();

        manifest.active_tab_id = Some(tab.id.clone());
        manifest.last_viewed_photo_id = Some(tab.photo_id.clone());
        self.store.save_manifest(manifest)?;

        self.revisions.tabs += 1;
        self.revisions.active_photo += 1;

        Ok(tab)
    }

    /// Moves `tab_id` to `to_index` in the open tab strip.
    pub fn reorder_tab(&mut self, tab_id: &str, to_index: usize) -> Result<(), CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        let from_index = manifest
            .open_tabs
            .iter()
            .position(|t| t.id == tab_id)
            .ok_or_else(|| CoreError::NotFound(format!("tab not found: {tab_id}")))?;

        if to_index >= manifest.open_tabs.len() {
            return Err(CoreError::InvalidArgument(format!(
                "tab index {to_index} out of bounds for {} open tabs",
                manifest.open_tabs.len()
            )));
        }

        if from_index == to_index {
            return Ok(());
        }

        let tab = manifest.open_tabs.remove(from_index);
        manifest.open_tabs.insert(to_index, tab);
        self.store.save_manifest(manifest)?;
        self.revisions.tabs += 1;

        Ok(())
    }

    /// Closes `tab_id` and returns the newly active tab ID (if any remains open).
    pub fn close_tab(&mut self, tab_id: &str) -> Result<Option<String>, CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        let idx = manifest
            .open_tabs
            .iter()
            .position(|t| t.id == tab_id)
            .ok_or_else(|| CoreError::NotFound(format!("tab not found: {tab_id}")))?;

        manifest.open_tabs.remove(idx);

        let mut active_changed = false;
        if manifest.active_tab_id.as_deref() == Some(tab_id) {
            active_changed = true;
            if manifest.open_tabs.is_empty() {
                manifest.active_tab_id = None;
            } else {
                let next_idx = idx.min(manifest.open_tabs.len() - 1);
                let next_tab = &manifest.open_tabs[next_idx];
                manifest.active_tab_id = Some(next_tab.id.clone());
                manifest.last_viewed_photo_id = Some(next_tab.photo_id.clone());
            }
        }

        let next_active = manifest.active_tab_id.clone();
        self.store.save_manifest(manifest)?;

        self.revisions.tabs += 1;
        if active_changed {
            self.revisions.active_photo += 1;
        }

        Ok(next_active)
    }

    /// Closes all open tabs in the active project while preserving `last_viewed_photo_id`.
    pub fn close_all_tabs(&mut self) -> Result<(), CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        if manifest.open_tabs.is_empty() && manifest.active_tab_id.is_none() {
            return Ok(());
        }

        let had_active = manifest.active_tab_id.is_some();
        manifest.open_tabs.clear();
        manifest.active_tab_id = None;
        self.store.save_manifest(manifest)?;

        self.revisions.tabs += 1;
        if had_active {
            self.revisions.active_photo += 1;
        }

        Ok(())
    }

    /// Updates per-tab lightweight view metadata (active tool, zoom/pan, selected layer).
    pub fn update_tab_view_state(
        &mut self,
        tab_id: &str,
        view_state: TabViewState,
    ) -> Result<TabItem, CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        let sanitized = view_state.sanitized();
        let is_active = manifest.active_tab_id.as_deref() == Some(tab_id);

        let tab = manifest
            .open_tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| CoreError::NotFound(format!("tab not found: {tab_id}")))?;

        tab.view_state = sanitized;
        let updated = tab.clone();
        self.store.save_manifest(manifest)?;

        self.revisions.tabs += 1;
        if is_active {
            self.revisions.active_photo += 1;
        }

        Ok(updated)
    }

    /// Updates a tab's dirty indicator (used when edits are modified/saved).
    pub fn set_tab_dirty(&mut self, tab_id: &str, is_dirty: bool) -> Result<TabItem, CoreError> {
        let manifest = self
            .active_project
            .as_mut()
            .ok_or(CoreError::NoActiveProject)?;

        let tab = manifest
            .open_tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| CoreError::NotFound(format!("tab not found: {tab_id}")))?;

        let changed = tab.is_dirty != is_dirty;
        tab.is_dirty = is_dirty;
        let updated = tab.clone();

        if changed {
            self.store.save_manifest(manifest)?;
            self.revisions.tabs += 1;
        }

        Ok(updated)
    }

    // -------------------------------------------------------------------------
    // Non-destructive edit graph, layer stack & undo/redo
    // -------------------------------------------------------------------------

    /// Returns the current non-destructive edit graph (layer stack) for `photo_id`.
    pub fn get_edit_graph(&self, photo_id: &str) -> Result<PhotoEditGraph, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        ensure_photo_exists(manifest, photo_id)?;
        Ok(manifest
            .photo_edits
            .get(photo_id)
            .cloned()
            .unwrap_or_else(PhotoEditGraph::new))
    }

    /// Returns an instant read-only Before/After snapshot comparing the unedited source photo
    /// against the current layer stack without mutating history or revision counters.
    pub fn get_before_after_snapshot(
        &self,
        photo_id: &str,
    ) -> Result<BeforeAfterSnapshot, CoreError> {
        let after = self.get_edit_graph(photo_id)?;
        let has_edits = !after.is_unedited();
        Ok(BeforeAfterSnapshot {
            photo_id: photo_id.to_string(),
            before: PhotoEditGraph::new(),
            after,
            has_edits,
        })
    }

    /// Returns undo/redo availability, stack depths, labels, and active gesture status for `photo_id`.
    pub fn history_state(&self, photo_id: &str) -> Result<HistoryState, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        ensure_photo_exists(manifest, photo_id)?;
        Ok(self
            .edit_histories
            .get(photo_id)
            .map(PhotoHistory::state)
            .unwrap_or_default())
    }

    /// Updates Light & Color adjustments on the bottom `SourcePhoto` layer.
    pub fn update_light_and_color(
        &mut self,
        photo_id: &str,
        light_and_color: LightAndColor,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Light & Color", |graph, _| {
            graph.set_light_and_color(light_and_color);
            Ok(graph.clone())
        })
    }

    /// Updates Crop & Straighten geometry on the bottom `SourcePhoto` layer.
    pub fn update_crop_and_straighten(
        &mut self,
        photo_id: &str,
        geometry: CropAndStraighten,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Crop & Straighten", |graph, _| {
            graph.set_crop_and_straighten(geometry);
            Ok(graph.clone())
        })
    }

    /// Updates both geometry and light/color adjustments on the base `SourcePhoto` layer atomically.
    pub fn update_source_adjustments(
        &mut self,
        photo_id: &str,
        adjustments: PhotoAdjustments,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Adjust Photo", |graph, _| {
            graph.set_source_adjustments(adjustments);
            Ok(graph.clone())
        })
    }

    /// Rotates the source photo by one 90-degree step clockwise (`true`) or counter-clockwise (`false`).
    pub fn rotate_photo_quarter_turn(
        &mut self,
        photo_id: &str,
        clockwise: bool,
    ) -> Result<PhotoEditGraph, CoreError> {
        let label = if clockwise {
            "Rotate 90° Right"
        } else {
            "Rotate 90° Left"
        };
        self.apply_edit_mutation(photo_id, label, |graph, _| {
            graph.rotate_quarter_turn(clockwise);
            Ok(graph.clone())
        })
    }

    /// Sets or clears the crop aspect ratio lock and fits the current crop centered to that ratio.
    pub fn set_crop_aspect_ratio_lock(
        &mut self,
        photo_id: &str,
        lock: Option<AspectRatioLock>,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Crop Aspect Ratio", |graph, (w, h)| {
            graph.set_crop_aspect_ratio_lock(lock, w, h);
            Ok(graph.clone())
        })
    }

    /// Resizes the crop rectangle anchored at `anchor`, respecting `aspect_ratio_lock` if enabled.
    pub fn resize_crop(
        &mut self,
        photo_id: &str,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchor,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Resize Crop", |graph, (w, h)| {
            graph.resize_crop(target_width, target_height, anchor, w, h);
            Ok(graph.clone())
        })
    }

    /// Adds a new `BlurRegion` overlay layer on top of the layer stack.
    pub fn add_blur_region(
        &mut self,
        photo_id: &str,
        name: Option<&str>,
        blur: BlurRegionLayer,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Add Blur Region", |graph, _| {
            Ok(graph.add_blur_region(name, blur))
        })
    }

    /// Adds a new `PlacedImage` overlay layer (e.g. transparent PNG logo) on top of the layer stack.
    pub fn add_placed_image(
        &mut self,
        photo_id: &str,
        name: Option<&str>,
        placed: PlacedImageLayer,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Add Placed Image", |graph, _| {
            graph.add_placed_image(name, placed)
        })
    }

    /// Updates geometry and blur parameters on an existing `BlurRegion` overlay layer.
    pub fn update_blur_region(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        blur: BlurRegionLayer,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Update Blur Region", |graph, _| {
            graph.update_blur_region(layer_id, blur)
        })
    }

    /// Updates geometry, rotation, opacity, or aspect lock on an existing `PlacedImage` overlay layer.
    pub fn update_placed_image(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        placed: PlacedImageLayer,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Update Placed Image", |graph, _| {
            graph.update_placed_image(layer_id, placed)
        })
    }

    /// Moves an overlay layer (`BlurRegion` or `PlacedImage`) by normalized `(delta_x, delta_y)`.
    pub fn move_overlay_layer(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        delta_x: f32,
        delta_y: f32,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Move Layer", |graph, _| {
            graph.move_overlay_layer(layer_id, delta_x, delta_y)
        })
    }

    /// Resizes an overlay layer anchored at `anchor`, preserving aspect ratio when locked.
    pub fn resize_overlay_layer(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchor,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Resize Layer", |graph, _| {
            graph.resize_overlay_layer(layer_id, target_width, target_height, anchor)
        })
    }

    /// Renames an overlay layer.
    pub fn rename_layer(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        new_name: &str,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Rename Layer", |graph, _| {
            graph.rename_layer(layer_id, new_name)
        })
    }

    /// Explicitly sets an overlay layer's visibility.
    pub fn set_layer_visible(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        visible: bool,
    ) -> Result<Layer, CoreError> {
        let label = if visible { "Show Layer" } else { "Hide Layer" };
        self.apply_edit_mutation(photo_id, label, |graph, _| {
            graph.set_layer_visible(layer_id, visible)
        })
    }

    /// Toggles an overlay layer's visibility.
    pub fn toggle_layer_visibility(
        &mut self,
        photo_id: &str,
        layer_id: &str,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Toggle Layer Visibility", |graph, _| {
            graph.toggle_layer_visibility(layer_id)
        })
    }

    /// Reorders an overlay layer to `to_overlay_index` (`0` = directly above `SourcePhoto`,
    /// `overlay_count - 1` = topmost).
    pub fn reorder_layer(
        &mut self,
        photo_id: &str,
        layer_id: &str,
        to_overlay_index: usize,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Reorder Layer", |graph, _| {
            graph.reorder_layer(layer_id, to_overlay_index)?;
            Ok(graph.clone())
        })
    }

    /// Duplicates an overlay layer immediately above the original layer.
    pub fn duplicate_layer(
        &mut self,
        photo_id: &str,
        layer_id: &str,
    ) -> Result<Layer, CoreError> {
        self.apply_edit_mutation(photo_id, "Duplicate Layer", |graph, _| {
            graph.duplicate_layer(layer_id)
        })
    }

    /// Deletes an overlay layer from the photo's layer stack.
    pub fn delete_layer(
        &mut self,
        photo_id: &str,
        layer_id: &str,
    ) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Delete Layer", |graph, _| {
            graph.delete_layer(layer_id)?;
            Ok(graph.clone())
        })
    }

    /// Resets a photo to its unedited original state as a single undoable transaction.
    pub fn reset_photo_edits(&mut self, photo_id: &str) -> Result<PhotoEditGraph, CoreError> {
        self.apply_edit_mutation(photo_id, "Reset to Original", |graph, _| {
            *graph = PhotoEditGraph::new();
            Ok(graph.clone())
        })
    }

    /// Begins an interactive edit gesture on `photo_id` so subsequent updates coalesce into one undo step.
    pub fn begin_gesture(&mut self, photo_id: &str, label: &str) -> Result<String, CoreError> {
        let initial_state = self.get_edit_graph(photo_id)?;
        let history = self.edit_histories.entry(photo_id.to_string()).or_default();
        history.begin_gesture(label, initial_state)
    }

    /// Applies a live update during an active gesture on `photo_id` without creating an undo entry yet.
    pub fn update_gesture(
        &mut self,
        photo_id: &str,
        update: GestureUpdate,
    ) -> Result<PhotoEditGraph, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        ensure_photo_exists(manifest, photo_id)?;

        let is_active = self
            .edit_histories
            .get(photo_id)
            .is_some_and(PhotoHistory::has_active_gesture);
        if !is_active {
            return Err(CoreError::InvalidArgument(
                "no active gesture for this photo; call begin_gesture first".to_string(),
            ));
        }

        self.apply_edit_mutation(photo_id, "Gesture Update", |graph, _| {
            match update {
                GestureUpdate::LightAndColor(light) => graph.set_light_and_color(light),
                GestureUpdate::CropAndStraighten(geom) => graph.set_crop_and_straighten(geom),
                GestureUpdate::SourceAdjustments(adj) => graph.set_source_adjustments(adj),
                GestureUpdate::BlurRegion { layer_id, blur } => {
                    graph.update_blur_region(&layer_id, blur)?;
                }
                GestureUpdate::PlacedImage { layer_id, placed } => {
                    graph.update_placed_image(&layer_id, placed)?;
                }
                GestureUpdate::MoveLayer {
                    layer_id,
                    delta_x,
                    delta_y,
                } => {
                    graph.move_overlay_layer(&layer_id, delta_x, delta_y)?;
                }
                GestureUpdate::ResizeLayer {
                    layer_id,
                    target_width,
                    target_height,
                    anchor,
                } => {
                    graph.resize_overlay_layer(&layer_id, target_width, target_height, anchor)?;
                }
            }
            Ok(graph.clone())
        })
    }

    /// Commits the active gesture on `photo_id` as a single undo entry and persists to disk.
    /// Returns `Ok(true)` if the gesture changed state and recorded an undo entry, `Ok(false)` if no-op.
    pub fn commit_gesture(&mut self, photo_id: &str) -> Result<bool, CoreError> {
        let final_state = self.get_edit_graph(photo_id)?;
        let recorded = {
            let history = self
                .edit_histories
                .get_mut(photo_id)
                .ok_or_else(|| {
                    CoreError::InvalidArgument(
                        "no active gesture to commit for this photo".to_string(),
                    )
                })?;
            history.commit_gesture(final_state)?
        };

        if recorded {
            self.persist_active_project_edit()?;
        }

        Ok(recorded)
    }

    /// Cancels the active gesture on `photo_id` and restores its pre-gesture state without mutating history.
    pub fn cancel_gesture(&mut self, photo_id: &str) -> Result<PhotoEditGraph, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        ensure_photo_exists(manifest, photo_id)?;

        let restored = {
            let history = self
                .edit_histories
                .get_mut(photo_id)
                .ok_or_else(|| {
                    CoreError::InvalidArgument(
                        "no active gesture to cancel for this photo".to_string(),
                    )
                })?;
            history.cancel_gesture()?
        };

        self.apply_restored_graph(photo_id, restored.clone(), false)?;
        Ok(restored)
    }

    /// Undoes the most recent edit transaction on `photo_id`.
    /// Returns `Ok(None)` if the undo stack is empty.
    pub fn undo(&mut self, photo_id: &str) -> Result<Option<PhotoEditGraph>, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        ensure_photo_exists(manifest, photo_id)?;

        if self
            .edit_histories
            .get(photo_id)
            .is_some_and(PhotoHistory::has_active_gesture)
        {
            let _ = self.commit_gesture(photo_id)?;
        }

        let Some(restored) = self
            .edit_histories
            .get_mut(photo_id)
            .and_then(PhotoHistory::undo)
        else {
            return Ok(None);
        };

        self.apply_restored_graph(photo_id, restored.clone(), true)?;
        Ok(Some(restored))
    }

    /// Redoes the most recently undone edit transaction on `photo_id`.
    /// Returns `Ok(None)` if the redo stack is empty.
    pub fn redo(&mut self, photo_id: &str) -> Result<Option<PhotoEditGraph>, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        ensure_photo_exists(manifest, photo_id)?;

        if self
            .edit_histories
            .get(photo_id)
            .is_some_and(PhotoHistory::has_active_gesture)
        {
            let _ = self.commit_gesture(photo_id)?;
        }

        let Some(restored) = self
            .edit_histories
            .get_mut(photo_id)
            .and_then(PhotoHistory::redo)
        else {
            return Ok(None);
        };

        self.apply_restored_graph(photo_id, restored.clone(), true)?;
        Ok(Some(restored))
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    fn apply_edit_mutation<T, F>(
        &mut self,
        photo_id: &str,
        label: &str,
        mutate: F,
    ) -> Result<T, CoreError>
    where
        F: FnOnce(&mut PhotoEditGraph, (u32, u32)) -> Result<T, CoreError>,
    {
        let (before, dims) = {
            let manifest = self
                .active_project
                .as_ref()
                .ok_or(CoreError::NoActiveProject)?;
            let photo = self
                .photo_index_by_id
                .get(photo_id)
                .and_then(|&idx| manifest.photos.get(idx))
                .filter(|p| p.id == photo_id)
                .or_else(|| manifest.photos.iter().find(|p| p.id == photo_id))
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
            let graph = manifest
                .photo_edits
                .get(photo_id)
                .cloned()
                .unwrap_or_else(PhotoEditGraph::new);
            (graph, (photo.width, photo.height))
        };

        let mut next = before.clone();
        let output = mutate(&mut next, dims)?;

        if next == before {
            return Ok(output);
        }

        let in_gesture = self
            .edit_histories
            .get(photo_id)
            .is_some_and(PhotoHistory::has_active_gesture);

        if !in_gesture {
            let history = self.edit_histories.entry(photo_id.to_string()).or_default();
            history.record_transaction(label, before, next.clone());
        }

        self.apply_restored_graph(photo_id, next, !in_gesture)?;
        Ok(output)
    }

    fn apply_restored_graph(
        &mut self,
        photo_id: &str,
        graph: PhotoEditGraph,
        persist: bool,
    ) -> Result<(), CoreError> {
        let (has_edits_changed, tabs_changed, active_touched) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;

            let is_unedited = graph.is_unedited();
            if is_unedited {
                manifest.photo_edits.remove(photo_id);
            } else {
                manifest.photo_edits.insert(photo_id.to_string(), graph.clone());
            }

            let has_edits = !is_unedited;
            let mut has_edits_changed = false;
            let photo_idx = self
                .photo_index_by_id
                .get(photo_id)
                .copied()
                .filter(|&idx| manifest.photos.get(idx).is_some_and(|p| p.id == photo_id))
                .or_else(|| manifest.photos.iter().position(|p| p.id == photo_id));
            if let Some(idx) = photo_idx {
                let photo = &mut manifest.photos[idx];
                if photo.has_edits != has_edits {
                    photo.has_edits = has_edits;
                    has_edits_changed = true;
                }
                // An edit after export makes the exported file outdated (undoing back to the
                // exported state makes it current again).
                if refresh_export_state(photo, Some(&graph)) {
                    has_edits_changed = true;
                }
            }

            let mut tabs_changed = false;
            for tab in &mut manifest.open_tabs {
                if tab.photo_id == photo_id {
                    if tab.is_dirty != has_edits {
                        tab.is_dirty = has_edits;
                        tabs_changed = true;
                    }
                    if let Some(ref sel_id) = tab.view_state.selected_layer_id {
                        if graph.layer(sel_id).is_none() {
                            tab.view_state.selected_layer_id = None;
                            tabs_changed = true;
                        }
                    }
                }
            }

            let active_touched = active_photo_id_in_manifest(manifest)
                .as_deref()
                .is_some_and(|id| id == photo_id);

            (has_edits_changed, tabs_changed, active_touched)
        };

        if persist {
            self.persist_active_project_edit()?;
        }

        if has_edits_changed {
            self.revisions.catalog += 1;
        }
        if tabs_changed {
            self.revisions.tabs += 1;
        }
        if active_touched {
            self.revisions.active_photo += 1;
        }

        Ok(())
    }

    fn persist_active_project_edit(&mut self) -> Result<(), CoreError> {
        let (now_secs, now_millis) = self.next_timestamps();
        let (summary, millis) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;
            manifest.last_edited_unix_secs = now_secs;
            manifest.last_edited_unix_millis = now_millis;
            self.store.save_manifest(manifest)?;
            (manifest.summary(), manifest.last_edited_unix_millis)
        };
        self.upsert_index_entry(summary, millis)?;
        self.revisions.projects += 1;
        Ok(())
    }

    fn next_timestamps(&mut self) -> (i64, i64) {
        let wall_millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let millis = wall_millis.max(self.last_timestamp_millis + 1);
        self.last_timestamp_millis = millis;
        (millis / 1000, millis)
    }

    // -------------------------------------------------------------------------
    // Decoding, multi-tier cache & background decode worker (Milestone 3)
    // -------------------------------------------------------------------------

    /// Returns a shared handle to the multi-tier image cache (usable without holding controller locks).
    pub fn image_cache(&self) -> Arc<ImageCache> {
        Arc::clone(&self.cache)
    }

    /// Returns a shared handle to the prioritized background decode worker.
    pub fn decode_worker(&self) -> Arc<DecodeWorker> {
        Arc::clone(&self.worker)
    }

    pub fn cache_config(&self) -> CacheConfig {
        self.cache.config()
    }

    pub fn set_cache_config(&self, config: CacheConfig) -> Result<(), CoreError> {
        self.cache.set_config(config)
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }

    pub fn clear_memory_cache(&self) {
        self.cache.clear_memory();
    }

    pub fn clear_disk_cache(&self) -> Result<(), CoreError> {
        self.cache.clear_all()
    }

    /// Resolves `(source_path, content_hash)` for a photo in the active project.
    pub fn resolve_photo_source(&self, photo_id: &str) -> Result<(PathBuf, String), CoreError> {
        if self.active_project.is_none() {
            return Err(CoreError::NoActiveProject);
        }
        let photo = self
            .get_photo(photo_id)
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
        let hash = if photo.content_hash.is_empty() {
            photo.id.clone()
        } else {
            photo.content_hash.clone()
        };
        Ok((PathBuf::from(&photo.source_path), hash))
    }

    /// Prepares a lock-free lookup for a project's cover photo (works for both active and inactive projects).
    pub fn prepare_project_cover_lookup(
        &self,
        project_id: &str,
    ) -> Result<ProjectCoverLookup, CoreError> {
        if let Some(ref manifest) = self.active_project {
            if manifest.id == project_id {
                return Ok(ProjectCoverLookup::Resolved(extract_cover_photo_source(
                    manifest,
                )));
            }
        }
        if !self.project_summaries.iter().any(|p| p.id == project_id) {
            return Err(CoreError::NotFound(format!(
                "project not found: {project_id}"
            )));
        }
        Ok(ProjectCoverLookup::LoadFromStore {
            project_id: project_id.to_string(),
            store: self.store.clone(),
        })
    }

    /// Resolves `(source_path, content_hash)` for any project's cover photo without opening it.
    pub fn resolve_project_cover_source(
        &self,
        project_id: &str,
    ) -> Result<Option<(PathBuf, String)>, CoreError> {
        self.prepare_project_cover_lookup(project_id)?.resolve()
    }

    /// Looks up cached thumbnail metadata for any project's cover photo without decoding pixels.
    pub fn lookup_project_cover_thumbnail(
        &self,
        project_id: &str,
    ) -> Result<Option<CachedImageInfo>, CoreError> {
        let Some((_, hash)) = self.resolve_project_cover_source(project_id)? else {
            return Ok(None);
        };
        let key = self.cache.key_for(&hash, ImageTier::Thumbnail);
        Ok(self.cache.lookup_info(&key))
    }

    /// Returns cached thumbnail metadata for any project's cover photo, generating and caching it
    /// if missing. Returns `Ok(None)` if the project currently has no photos.
    pub fn get_or_generate_project_cover_thumbnail(
        &self,
        project_id: &str,
    ) -> Result<Option<CachedImageInfo>, CoreError> {
        let Some((source_path, hash)) = self.resolve_project_cover_source(project_id)? else {
            return Ok(None);
        };
        let key = self.cache.key_for(&hash, ImageTier::Thumbnail);
        if let Some(info) = self.cache.lookup_info(&key) {
            return Ok(Some(info));
        }
        let options = self
            .cache
            .config()
            .decode_options_for(ImageTier::Thumbnail, PixelFormat::Rgba8);
        let decoded = Arc::new(DefaultImageDecoder::new().decode_file(&source_path, &options)?);
        let info = self.cache.put(key, decoded)?;
        Ok(Some(info))
    }

    /// Synchronously decodes a catalog photo with custom `DecodeOptions`.
    pub fn decode_photo(
        &self,
        photo_id: &str,
        options: &DecodeOptions,
    ) -> Result<DecodedImage, CoreError> {
        let (source_path, _) = self.resolve_photo_source(photo_id)?;
        DefaultImageDecoder::new().decode_file(&source_path, options)
    }

    /// Synchronously decodes a catalog camera RAW photo into linear floating-point RGB.
    pub fn decode_photo_linear_raw(&self, photo_id: &str) -> Result<DecodedLinearImage, CoreError> {
        let (source_path, _) = self.resolve_photo_source(photo_id)?;
        DefaultImageDecoder::new().decode_linear_raw_file(&source_path)
    }

    /// Looks up cached rendition metadata (L1 memory or L2 disk) without decoding pixels.
    pub fn lookup_cached_rendition(
        &self,
        photo_id: &str,
        tier: ImageTier,
    ) -> Result<Option<CachedImageInfo>, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        let key = self.cache.key_for(&hash, tier);
        Ok(self.cache.lookup_info(&key))
    }

    /// Loads a cached rendition from L1 memory or L2 disk (promoting disk hits into L1).
    pub fn load_cached_rendition(
        &self,
        photo_id: &str,
        tier: ImageTier,
        pixel_format: PixelFormat,
    ) -> Result<Option<(Arc<DecodedImage>, CachedImageInfo)>, CoreError> {
        let (_, hash) = self.resolve_photo_source(photo_id)?;
        let key = self.cache.key_for(&hash, tier);
        self.cache.get_or_load(&key, pixel_format)
    }

    /// Returns a cached thumbnail or proxy if present, otherwise decodes, caches, and returns it.
    pub fn get_or_generate_rendition(
        &self,
        photo_id: &str,
        tier: ImageTier,
        pixel_format: PixelFormat,
    ) -> Result<(Arc<DecodedImage>, CachedImageInfo), CoreError> {
        let (source_path, hash) = self.resolve_photo_source(photo_id)?;
        let key = self.cache.key_for(&hash, tier);
        if let Some(hit) = self.cache.get_or_load(&key, pixel_format)? {
            return Ok(hit);
        }
        let options = self.cache.config().decode_options_for(tier, pixel_format);
        let decoded = Arc::new(DefaultImageDecoder::new().decode_file(&source_path, &options)?);
        let info = self.cache.put(key, Arc::clone(&decoded))?;
        Ok((decoded, info))
    }

    /// Enqueues a single background thumbnail or proxy decode job on the worker thread pool.
    pub fn enqueue_rendition(
        &self,
        photo_id: &str,
        tier: ImageTier,
        priority: DecodePriority,
        batch_tag: Option<String>,
    ) -> Result<u64, CoreError> {
        let (source_path, hash) = self.resolve_photo_source(photo_id)?;
        Ok(self.worker.enqueue(DecodeRequest {
            photo_id: photo_id.to_string(),
            source_path,
            content_hash: hash,
            tier,
            priority,
            batch_tag,
        }))
    }

    /// Enqueues a prioritized batch of background thumbnail or proxy decode jobs.
    pub fn enqueue_rendition_batch(
        &self,
        photo_ids: &[String],
        tier: ImageTier,
        priority: DecodePriority,
        batch_tag: Option<String>,
    ) -> Result<Vec<u64>, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let lookup: HashMap<&str, (&str, &str)> = manifest
            .photos
            .iter()
            .map(|p| {
                let hash = if p.content_hash.is_empty() {
                    p.id.as_str()
                } else {
                    p.content_hash.as_str()
                };
                (p.id.as_str(), (p.source_path.as_str(), hash))
            })
            .collect();

        let mut requests = Vec::with_capacity(photo_ids.len());
        for photo_id in photo_ids {
            let &(source_path, hash) = lookup
                .get(photo_id.as_str())
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
            requests.push(DecodeRequest {
                photo_id: photo_id.clone(),
                source_path: PathBuf::from(source_path),
                content_hash: hash.to_string(),
                tier,
                priority,
                batch_tag: batch_tag.clone(),
            });
        }
        Ok(self.worker.enqueue_batch(requests))
    }

    pub fn reprioritize_decode_job(&self, job_id: u64, priority: DecodePriority) -> bool {
        self.worker.reprioritize_job(job_id, priority)
    }

    pub fn cancel_decode_job(&self, job_id: u64) -> bool {
        self.worker.cancel_job(job_id)
    }

    pub fn cancel_decode_batch(&self, batch_tag: &str) -> usize {
        self.worker.cancel_batch(batch_tag)
    }

    pub fn cancel_all_decodes(&self) -> usize {
        self.worker.cancel_all()
    }

    pub fn drain_decode_events(&self) -> Vec<DecodeEvent> {
        self.worker.drain_events()
    }

    pub fn wait_for_decode_job(&self, job_id: u64, timeout: Duration) -> Option<DecodeEvent> {
        self.worker.wait_for_job(job_id, timeout)
    }

    pub fn wait_for_decode_idle(&self, timeout: Duration) -> bool {
        self.worker.wait_for_idle(timeout)
    }

    pub fn decode_queue_stats(&self) -> DecodeQueueStats {
        self.worker.stats()
    }

    // -------------------------------------------------------------------------
    // Authoritative Rendering & Layer Compositing (Milestone 4)
    // -------------------------------------------------------------------------

    /// Returns the on-disk directory of the currently open project, if persisted to disk.
    pub fn active_project_dir(&self) -> Result<Option<PathBuf>, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        if self.store.data_dir().as_os_str().is_empty() {
            return Ok(None);
        }
        Ok(Some(self.store.project_dir(&manifest.id)?))
    }

    /// Resolves a placed-image `asset_path` (relative to the active project directory or absolute)
    /// without touching the filesystem, rejecting path-traversal segments (`..`).
    pub fn resolve_project_asset_path_unchecked(
        &self,
        asset_path: &str,
    ) -> Result<PathBuf, CoreError> {
        let project_dir = self.active_project_dir()?;
        FileOverlayAssetProvider::new(project_dir).resolve_path(asset_path)
    }

    /// Resolves a placed-image `asset_path` to an existing file on disk for frontend GPU loading.
    pub fn resolve_project_asset_path(&self, asset_path: &str) -> Result<PathBuf, CoreError> {
        let resolved = self.resolve_project_asset_path_unchecked(asset_path)?;
        if !resolved.is_file() {
            return Err(CoreError::MissingOverlayAsset {
                path: resolved.display().to_string(),
            });
        }
        Ok(resolved)
    }

    /// Returns `(active_project_id, store)` so overlay asset validation and copying can run
    /// completely outside controller locks.
    pub fn prepare_asset_import(&self) -> Result<(String, ProjectStore), CoreError> {
        let project_id = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?
            .id
            .clone();
        Ok((project_id, self.store.clone()))
    }

    /// Validates and copies a placed-image asset (e.g. transparent PNG logo) into the active
    /// project's `assets/` directory (deduplicated by content hash) without altering the original.
    /// Returns the portable relative asset path (`assets/<hash>_<name>`).
    pub fn import_project_asset(
        &mut self,
        source_path: impl AsRef<Path>,
    ) -> Result<String, CoreError> {
        let (project_id, store) = self.prepare_asset_import()?;
        import_project_asset_file(&store, &project_id, source_path.as_ref())
    }

    /// Resolves `(source_path, width, height)` for `photo_id` so fallback dimension decoding can
    /// run outside controller locks when header dimensions were not available during import.
    pub fn resolve_crop_bounds_inputs(
        &self,
        photo_id: &str,
    ) -> Result<(PathBuf, u32, u32), CoreError> {
        if self.active_project.is_none() {
            return Err(CoreError::NoActiveProject);
        }
        let photo = self
            .get_photo(photo_id)
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
        Ok((PathBuf::from(&photo.source_path), photo.width, photo.height))
    }

    /// Computes exact safe-bounds crop & straighten geometry for a catalog photo so frontends
    /// match `photo-core`'s authoritative crop framing with zero black triangles.
    pub fn compute_safe_crop_bounds(
        &self,
        photo_id: &str,
        geometry: CropAndStraighten,
    ) -> Result<SafeCropTransform, CoreError> {
        let (source_path, width, height) = self.resolve_crop_bounds_inputs(photo_id)?;
        let (w, h) = if width > 0 && height > 0 {
            (width, height)
        } else {
            let decoded = DefaultImageDecoder::new().decode_file(
                &source_path,
                &DecodeOptions::full_quality(PixelFormat::Rgb8),
            )?;
            (decoded.original_width, decoded.original_height)
        };
        Ok(compute_safe_crop_transform(w, h, geometry))
    }

    /// Resolves `(source_path, format, edit_graph, project_dir)` for a catalog photo so callers
    /// (such as `photo-ffi`) can run heavy rendering without holding controller locks.
    pub fn resolve_render_inputs(
        &self,
        photo_id: &str,
    ) -> Result<(PathBuf, PhotoFormat, PhotoEditGraph, Option<PathBuf>), CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let photo = self
            .get_photo(photo_id)
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
        let graph = manifest
            .photo_edits
            .get(photo_id)
            .cloned()
            .unwrap_or_else(PhotoEditGraph::new);
        let project_dir = if self.store.data_dir().as_os_str().is_empty() {
            None
        } else {
            Some(self.store.project_dir(&manifest.id)?)
        };
        Ok((PathBuf::from(&photo.source_path), photo.format, graph, project_dir))
    }

    /// Authoritatively renders a catalog photo using its persisted non-destructive edit graph.
    pub fn render_photo(
        &self,
        photo_id: &str,
        options: &RenderOptions,
    ) -> Result<RenderedImage, CoreError> {
        let (source_path, format, graph, project_dir) = self.resolve_render_inputs(photo_id)?;
        render_source_photo_file(&source_path, format, &graph, project_dir, options)
    }

    /// Authoritatively renders a catalog photo using an explicit `PhotoEditGraph` (e.g. Before/After
    /// comparison or live preview).
    pub fn render_photo_with_graph(
        &self,
        photo_id: &str,
        edit_graph: &PhotoEditGraph,
        options: &RenderOptions,
    ) -> Result<RenderedImage, CoreError> {
        let (source_path, format, _, project_dir) = self.resolve_render_inputs(photo_id)?;
        render_source_photo_file(&source_path, format, edit_graph, project_dir, options)
    }

    fn upsert_index_entry(
        &mut self,
        summary: ProjectSummary,
        last_edited_unix_millis: i64,
    ) -> Result<(), CoreError> {
        let already_top_unchanged = self
            .project_index
            .first()
            .is_some_and(|top| top.summary == summary);

        if already_top_unchanged {
            self.project_index[0].last_edited_unix_millis = last_edited_unix_millis;
            self.index_dirty = true;
            return Ok(());
        }

        if let Some(existing) = self
            .project_index
            .iter_mut()
            .find(|e| e.summary.id == summary.id)
        {
            existing.summary = summary;
            existing.last_edited_unix_millis = last_edited_unix_millis;
        } else {
            self.project_index.push(ProjectIndexEntry {
                summary,
                last_edited_unix_millis,
            });
        }
        sort_index_entries(&mut self.project_index);
        self.rebuild_summaries();
        self.store.save_index(&self.project_index)?;
        self.index_dirty = false;
        Ok(())
    }

    fn rebuild_summaries(&mut self) {
        self.project_summaries = self
            .project_index
            .iter()
            .map(|e| e.summary.clone())
            .collect();
    }

    fn rebuild_photo_index(&mut self) {
        self.photo_index_by_id.clear();
        if let Some(ref manifest) = self.active_project {
            self.photo_index_by_id.reserve(manifest.photos.len());
            for (idx, photo) in manifest.photos.iter().enumerate() {
                self.photo_index_by_id.insert(photo.id.clone(), idx);
            }
        }
    }
}

/// Validates and copies a placed-image overlay asset into `project_id`'s `assets/` folder
/// completely outside any `AppController` lock. Never modifies the original file.
pub fn import_project_asset_file(
    store: &ProjectStore,
    project_id: &str,
    source_path: &Path,
) -> Result<String, CoreError> {
    if !source_path.is_file() {
        return Err(CoreError::MissingOverlayAsset {
            path: source_path.display().to_string(),
        });
    }
    let bytes = std::fs::read(source_path)?;
    // Verify the overlay asset decodes cleanly (PNG/JPEG/TIFF).
    let _ = OverlayImage::from_encoded_bytes(&bytes)?;
    let hash_prefix = &sha256_hex(&bytes)[..16];
    store.copy_into_project_assets(project_id, source_path, hash_prefix)
}

/// Authoritatively decodes `source_path` and renders it through `edit_graph`.
///
/// Designed to run completely outside `AppController` locks (e.g. from `photo-ffi` or export
/// worker threads). For camera RAW files, prefers linear floating-point demosaicing when
/// `apply_edits` is enabled so HDR highlight recovery preserves full linear headroom.
pub fn render_source_photo_file(
    source_path: &Path,
    format: PhotoFormat,
    edit_graph: &PhotoEditGraph,
    project_dir: Option<PathBuf>,
    options: &RenderOptions,
) -> Result<RenderedImage, CoreError> {
    render_source_photo_file_cancellable(source_path, format, edit_graph, project_dir, options, None)
}

/// Cancellable variant of [`render_source_photo_file`] (checked between decode and each
/// render stage) used by the export engine.
pub fn render_source_photo_file_cancellable(
    source_path: &Path,
    format: PhotoFormat,
    edit_graph: &PhotoEditGraph,
    project_dir: Option<PathBuf>,
    options: &RenderOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<RenderedImage, CoreError> {
    let is_cancelled = || cancel.is_some_and(|c| c.load(AtomicOrdering::Acquire));
    let provider = FileOverlayAssetProvider::new(project_dir);
    let decoder = DefaultImageDecoder::new();

    if format == PhotoFormat::Raw && options.apply_edits {
        if let Ok(linear) = decoder.decode_linear_raw_file(source_path) {
            if is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            return render_linear_image(&linear, edit_graph, options, Some(&provider));
        }
    }
    if is_cancelled() {
        return Err(CoreError::Cancelled);
    }

    let decoded = decoder.decode_file(
        source_path,
        &DecodeOptions::full_quality(options.pixel_format),
    )?;
    render_decoded_image_cancellable(&decoded, edit_graph, options, Some(&provider), cancel)
}

fn ensure_photo_exists(manifest: &ProjectManifest, photo_id: &str) -> Result<(), CoreError> {
    if manifest.photos.iter().any(|p| p.id == photo_id) {
        Ok(())
    } else {
        Err(CoreError::NotFound(format!("photo not found: {photo_id}")))
    }
}

/// Fingerprint of everything an export renders from besides the immutable source file: the
/// edit graph (unedited and missing graphs are equivalent) and the IPTC metadata.
pub(crate) fn export_fingerprint(graph: Option<&PhotoEditGraph>, metadata: &IptcMetadata) -> String {
    let unedited = PhotoEditGraph::new();
    let graph = graph.filter(|g| !g.is_unedited()).unwrap_or(&unedited);
    let mut bytes = serde_json::to_vec(&graph.layers).unwrap_or_default();
    bytes.push(0);
    bytes.extend(serde_json::to_vec(metadata).unwrap_or_default());
    sha256_hex(&bytes)
}

/// Recomputes `photo.is_export_current` against `graph` and the photo's metadata.
/// Returns `true` if it changed.
pub(crate) fn refresh_export_state(photo: &mut PhotoItem, graph: Option<&PhotoEditGraph>) -> bool {
    let is_current = photo
        .exported_fingerprint
        .as_deref()
        .is_some_and(|fp| fp == export_fingerprint(graph, &photo.metadata));
    if photo.is_export_current == is_current {
        return false;
    }
    photo.is_export_current = is_current;
    true
}

fn active_photo_id_in_manifest(manifest: &ProjectManifest) -> Option<String> {
    if let Some(active_tid) = manifest.active_tab_id.as_deref() {
        if let Some(tab) = manifest.open_tabs.iter().find(|t| t.id == active_tid) {
            return Some(tab.photo_id.clone());
        }
    }
    manifest.last_viewed_photo_id.clone()
}

/// Built-in newsroom JPEG export presets available out of the box.
///
/// Built-ins can be edited (overrides persist across restarts) and reset, but not deleted.
pub fn default_newsroom_presets() -> Vec<ExportPreset> {
    let builtin = |id: &str, name: &str, max_long_edge_px: u32, jpeg_quality: u8| ExportPreset {
        id: id.to_string(),
        name: name.to_string(),
        max_long_edge_px,
        jpeg_quality,
        embed_iptc: true,
        allow_upscale: false,
        preserve_camera_exif: true,
        is_builtin: true,
    };
    vec![
        builtin("wire-standard", "Wire Standard (2048px / Q85)", 2048, 85),
        builtin("fast-field", "Fast Field (1600px / Q80)", 1600, 80),
        builtin("full-res", "Full Resolution (Q92)", 0, 92),
    ]
}

/// Guards against two concurrent copy-imports of the same card committing the same frame twice.
/// A rejected managed copy is an orphan inside the project's `sources/` folder, so it is removed.
fn is_duplicate_managed_copy(item: &PhotoItem, existing_hashes: &mut HashSet<String>) -> bool {
    if !item.is_managed_copy || existing_hashes.insert(item.content_hash.clone()) {
        return false;
    }
    let _ = std::fs::remove_file(&item.source_path);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::tests::build_test_jpeg;
    use crate::model::{EditTool, PhotoFormat};

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    /// Minimal valid little-endian TIFF/DNG header with ImageWidth, ImageLength, Orientation, DateTime.
    fn build_test_dng(width: u32, height: u32, orientation: u16, datetime: &str) -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());

        let entries: u16 = 4;
        tiff.extend_from_slice(&entries.to_le_bytes());

        // ImageWidth (0x0100), LONG (4)
        tiff.extend_from_slice(&0x0100u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&width.to_le_bytes());

        // ImageLength (0x0101), LONG (4)
        tiff.extend_from_slice(&0x0101u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&height.to_le_bytes());

        // Orientation (0x0112), SHORT (3)
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());

        // DateTime (0x0132), ASCII (2)
        let mut dt_bytes = datetime.as_bytes().to_vec();
        dt_bytes.push(0);
        let dt_offset = 8u32 + 2 + (entries as u32) * 12 + 4;
        tiff.extend_from_slice(&0x0132u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(dt_bytes.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&dt_offset.to_le_bytes());

        // Next IFD = 0
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(&dt_bytes);
        tiff
    }

    #[test]
    fn initializes_with_default_newsroom_presets() {
        let dir = temp_test_dir("photo-core-init");
        let controller = AppController::new(&dir).expect("controller should initialize");

        let summary = controller.workspace_summary();
        assert_eq!(summary.core_version, core_version());
        assert_eq!(summary.schema_version, PROJECT_SCHEMA_VERSION);
        assert_eq!(summary.project_count, 0);
        assert_eq!(summary.active_project_id, None);
        assert_eq!(summary.open_tab_count, 0);
        assert_eq!(controller.export_presets().len(), 3);
        assert!(controller.export_presets().iter().all(|p| p.embed_iptc));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_crud_recent_ordering_and_persistence() {
        let dir = temp_test_dir("photo-core-crud");
        let mut ctrl = AppController::new(&dir).unwrap();

        let p1 = ctrl.create_project("City Hall Briefing").unwrap();
        let p2 = ctrl.create_project("Harbor Fire").unwrap();
        assert_eq!(ctrl.list_projects().len(), 2);
        // Most recently edited comes first.
        assert_eq!(ctrl.list_projects()[0].id, p2.id);
        assert_eq!(ctrl.list_projects()[1].id, p1.id);

        // Renaming p1 updates its last_edited timestamp and promotes it to the top.
        let p1_renamed = ctrl.rename_project(&p1.id, "City Hall Press Conference").unwrap();
        assert_eq!(p1_renamed.name, "City Hall Press Conference");
        assert_eq!(ctrl.list_projects()[0].id, p1.id);
        assert_eq!(ctrl.list_projects()[0].name, "City Hall Press Conference");

        // Reload in a fresh AppController instance and verify full persistence.
        let mut reloaded = AppController::new(&dir).unwrap();
        assert_eq!(reloaded.list_projects().len(), 2);
        assert_eq!(reloaded.list_projects()[0].id, p1.id);
        assert_eq!(reloaded.list_projects()[0].name, "City Hall Press Conference");

        // Delete active project clears active state and removes directory.
        reloaded.open_project(&p2.id).unwrap();
        assert_eq!(reloaded.active_project_id(), Some(p2.id.as_str()));
        reloaded.delete_project(&p2.id).unwrap();
        assert_eq!(reloaded.active_project_id(), None);
        assert_eq!(reloaded.list_projects().len(), 1);
        assert!(!dir.join("projects").join(&p2.id).exists());

        // Blank project names are rejected.
        assert!(matches!(
            reloaded.create_project("   "),
            Err(CoreError::InvalidArgument(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_tracks_formats_exif_missing_files_and_never_modifies_originals() {
        let dir = temp_test_dir("photo-core-import");
        let data_dir = dir.join("app-data");
        let card_dir = dir.join("sd-card");
        std::fs::create_dir_all(&card_dir).unwrap();

        let jpg_path = card_dir.join("ENG_0001.JPG");
        let dng_path = card_dir.join("ENG_0002.DNG");
        let txt_path = card_dir.join("README.txt");

        let jpg_bytes = build_test_jpeg(6000, 4000, 6, Some("2026:08:15 09:45:12"));
        let dng_bytes = build_test_dng(8192, 5464, 1, "2026:08:15 09:46:00");
        std::fs::write(&jpg_path, &jpg_bytes).unwrap();
        std::fs::write(&dng_path, &dng_bytes).unwrap();
        std::fs::write(&txt_path, b"not a photo").unwrap();

        let jpg_mtime_before = std::fs::metadata(&jpg_path).unwrap().modified().unwrap();
        let dng_mtime_before = std::fs::metadata(&dng_path).unwrap().modified().unwrap();

        let mut ctrl = AppController::new(&data_dir).unwrap();
        let project = ctrl.create_project("Field Import").unwrap();

        let report = ctrl
            .import_photos(
                &[
                    jpg_path.clone(),
                    dng_path.clone(),
                    txt_path.clone(),
                    card_dir.join("NON_EXISTENT.JPG"),
                ],
                ImportMode::ReferenceInPlace,
            )
            .unwrap();

        assert_eq!(report.imported.len(), 2);
        assert_eq!(report.skipped_unsupported.len(), 1);
        assert_eq!(report.failed.len(), 1);
        assert!(report.skipped_duplicates.is_empty());

        let jpg_item = &report.imported[0];
        assert_eq!(jpg_item.format, PhotoFormat::Jpeg);
        assert!(!jpg_item.is_managed_copy);
        assert_eq!(jpg_item.width, 4000); // swapped due to orientation 6
        assert_eq!(jpg_item.height, 6000);
        assert_eq!(jpg_item.exif_orientation, 6);
        assert_eq!(jpg_item.file_size_bytes, jpg_bytes.len() as u64);
        assert_eq!(jpg_item.content_hash.len(), 64);
        assert!(!jpg_item.is_missing);

        let dng_item = &report.imported[1];
        assert_eq!(dng_item.format, PhotoFormat::Raw);
        assert_eq!(dng_item.width, 8192);
        assert_eq!(dng_item.height, 5464);
        assert_eq!(dng_item.file_size_bytes, dng_bytes.len() as u64);

        // Re-importing the same files in ReferenceInPlace skips duplicates.
        let dup_report = ctrl
            .import_photos(std::slice::from_ref(&jpg_path), ImportMode::ReferenceInPlace)
            .unwrap();
        assert!(dup_report.imported.is_empty());
        assert_eq!(dup_report.skipped_duplicates.len(), 1);

        // Cover photo defaults to the first imported photo.
        assert_eq!(
            ctrl.active_project().unwrap().cover_photo_id.as_deref(),
            Some(jpg_item.id.as_str())
        );

        // Verify original files are completely untouched (exact bytes + mtime).
        assert_eq!(std::fs::read(&jpg_path).unwrap(), jpg_bytes);
        assert_eq!(std::fs::read(&dng_path).unwrap(), dng_bytes);
        assert_eq!(
            std::fs::metadata(&jpg_path).unwrap().modified().unwrap(),
            jpg_mtime_before
        );
        assert_eq!(
            std::fs::metadata(&dng_path).unwrap().modified().unwrap(),
            dng_mtime_before
        );

        // Remove original JPEG from external card and verify missing-file tracking.
        std::fs::remove_file(&jpg_path).unwrap();
        let missing_count = ctrl.refresh_missing_status().unwrap();
        assert_eq!(missing_count, 1);
        assert!(ctrl.get_photo(&jpg_item.id).unwrap().is_missing);
        assert!(!ctrl.get_photo(&dng_item.id).unwrap().is_missing);

        // Reopen in fresh controller — missing status stays accurate.
        let mut reopened = AppController::new(&data_dir).unwrap();
        reopened.open_project(&project.id).unwrap();
        assert_eq!(reopened.catalog_counts().missing, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn managed_copy_import_isolates_source_without_altering_original() {
        let dir = temp_test_dir("photo-core-managed");
        let data_dir = dir.join("app-data");
        let src_dir = dir.join("external");
        std::fs::create_dir_all(&src_dir).unwrap();

        let original_path = src_dir.join("LOGO_SHOT.jpg");
        let bytes = build_test_jpeg(1920, 1080, 1, None);
        std::fs::write(&original_path, &bytes).unwrap();

        let mut ctrl = AppController::new(&data_dir).unwrap();
        ctrl.create_project("Portable Shoot").unwrap();
        let report = ctrl
            .import_photos(std::slice::from_ref(&original_path), ImportMode::CopyToProject)
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        let imported = &report.imported[0];
        assert!(imported.is_managed_copy);
        assert_ne!(Path::new(&imported.source_path), original_path.as_path());
        assert!(Path::new(&imported.source_path).is_file());

        // Original remains untouched even if we delete the project later.
        let proj_id = ctrl.active_project_id().unwrap().to_string();
        ctrl.delete_project(&proj_id).unwrap();
        assert_eq!(std::fs::read(&original_path).unwrap(), bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_criteria_500_photos_selects_10_tabs_roundtrip_and_zero_source_mutations() {
        let dir = temp_test_dir("photo-core-500-roundtrip");
        let data_dir = dir.join("workspace");
        let fixtures_dir = dir.join("fixtures");
        std::fs::create_dir_all(&fixtures_dir).unwrap();

        // Generate 500 fixture photos (mix of JPEG and RAW DNG) and record their hashes/bytes.
        let base_jpeg = build_test_jpeg(3000, 2000, 1, Some("2026:11:01 10:00:00"));
        let base_dng = build_test_dng(4000, 3000, 1, "2026:11:01 10:05:00");

        let mut fixture_paths = Vec::with_capacity(500);
        let mut expected_bytes = Vec::with_capacity(500);
        for i in 0..500usize {
            let (file_name, mut payload) = if i % 5 == 0 {
                (format!("SHOT_{i:04}.DNG"), base_dng.clone())
            } else {
                (format!("SHOT_{i:04}.JPG"), base_jpeg.clone())
            };
            // Append unique trailing tag so every fixture has distinct bytes and SHA-256.
            payload.extend_from_slice(&(i as u32).to_le_bytes());
            let path = fixtures_dir.join(file_name);
            std::fs::write(&path, &payload).unwrap();
            fixture_paths.push(path);
            expected_bytes.push(payload);
        }

        let mut ctrl = AppController::new(&data_dir).unwrap();
        let rev0 = ctrl.revisions();
        let project = ctrl.create_project("Election Night Coverage").unwrap();
        let rev1 = ctrl.revisions();
        assert!(rev1.projects > rev0.projects);

        let import_report = ctrl
            .import_photos(&fixture_paths, ImportMode::ReferenceInPlace)
            .unwrap();
        assert_eq!(import_report.imported.len(), 500);
        assert!(import_report.failed.is_empty());
        assert!(import_report.skipped_duplicates.is_empty());
        assert!(import_report.skipped_unsupported.is_empty());

        let rev2 = ctrl.revisions();
        assert!(rev2.catalog > rev1.catalog);
        assert!(rev2.projects > rev1.projects);

        // Flag 75 selects (every 7th photo + single toggles).
        let batch_select_ids: Vec<String> = import_report
            .imported
            .iter()
            .enumerate()
            .filter(|(idx, _)| idx % 7 == 0)
            .map(|(_, p)| p.id.clone())
            .collect();
        let changed = ctrl.set_flagged(&batch_select_ids, true).unwrap();
        assert_eq!(changed as usize, batch_select_ids.len());

        // Toggle one more photo on and one back off.
        let extra_photo_id = import_report.imported[1].id.clone();
        assert!(ctrl.toggle_flag(&extra_photo_id).unwrap());
        assert!(!ctrl.toggle_flag(&extra_photo_id).unwrap());

        assert_eq!(ctrl.list_photos(PhotoFilter::All).len(), 500);
        assert_eq!(
            ctrl.list_photos(PhotoFilter::Selects).len(),
            batch_select_ids.len()
        );
        assert_eq!(
            ctrl.active_project().unwrap().select_count as usize,
            batch_select_ids.len()
        );

        // Open 10 tabs, customize view state & dirty flags, reorder, and close 2 tabs.
        let mut opened_tabs = Vec::new();
        for idx in 0..10usize {
            let pid = &import_report.imported[idx * 10].id;
            let tab = ctrl.open_tab(pid).unwrap();
            opened_tabs.push(tab);
        }
        assert_eq!(ctrl.list_tabs().len(), 10);

        // Opening an already-open photo activates existing tab instead of duplicating.
        let dup_tab = ctrl.open_tab(&import_report.imported[0].id).unwrap();
        assert_eq!(dup_tab.id, opened_tabs[0].id);
        assert_eq!(ctrl.list_tabs().len(), 10);
        assert_eq!(ctrl.active_tab_id(), Some(opened_tabs[0].id.as_str()));

        // Update view metadata and dirty flag on tabs.
        let custom_view = TabViewState {
            active_tool: EditTool::Blur,
            zoom_scale: 2.5,
            pan_x: -0.25,
            pan_y: 0.4,
            selected_layer_id: Some("blur-layer-1".to_string()),
        };
        ctrl.update_tab_view_state(&opened_tabs[3].id, custom_view.clone())
            .unwrap();
        ctrl.set_tab_dirty(&opened_tabs[3].id, true).unwrap();

        // Reorder tab[9] to index 1 and tab[0] to index 5.
        ctrl.reorder_tab(&opened_tabs[9].id, 1).unwrap();
        ctrl.reorder_tab(&opened_tabs[0].id, 5).unwrap();

        // Activate tab[3], then close tab[2] (inactive) and tab[3] (active).
        ctrl.activate_tab(&opened_tabs[3].id).unwrap();
        assert_eq!(
            ctrl.last_viewed_photo_id(),
            Some(opened_tabs[3].photo_id.as_str())
        );

        ctrl.close_tab(&opened_tabs[2].id).unwrap();
        assert_eq!(ctrl.list_tabs().len(), 9);
        assert_eq!(ctrl.active_tab_id(), Some(opened_tabs[3].id.as_str()));

        // Keep tab[3] open with its custom state; instead close tab[7] and tab[8].
        ctrl.close_tab(&opened_tabs[7].id).unwrap();
        assert_eq!(ctrl.list_tabs().len(), 8);

        let expected_tabs = ctrl.list_tabs().to_vec();
        let expected_active_tab_id = ctrl.active_tab_id().map(ToString::to_string);
        let expected_last_viewed = ctrl.last_viewed_photo_id().map(ToString::to_string);
        let expected_all_photos = ctrl.list_photos(PhotoFilter::All);
        let expected_selects = ctrl.list_photos(PhotoFilter::Selects);
        let expected_summary = ctrl.active_project().unwrap();

        // Reopen in a brand-new controller from disk and verify 100% round-trip fidelity.
        let mut reopened = AppController::new(&data_dir).unwrap();
        let reopened_summary = reopened.open_project(&project.id).unwrap();
        assert_eq!(reopened_summary, expected_summary);
        assert_eq!(reopened.list_photos(PhotoFilter::All), expected_all_photos);
        assert_eq!(reopened.list_photos(PhotoFilter::Selects), expected_selects);
        assert_eq!(reopened.list_tabs(), expected_tabs.as_slice());
        assert_eq!(
            reopened.active_tab_id().map(ToString::to_string),
            expected_active_tab_id
        );
        assert_eq!(
            reopened.last_viewed_photo_id().map(ToString::to_string),
            expected_last_viewed
        );

        let restored_tab3 = reopened
            .list_tabs()
            .iter()
            .find(|t| t.id == opened_tabs[3].id)
            .expect("tab 3 should survive round-trip");
        assert!(restored_tab3.is_dirty);
        assert_eq!(restored_tab3.view_state, custom_view);

        // Verify zero original source files were modified across all 500 fixtures.
        for (path, expected) in fixture_paths.iter().zip(expected_bytes.iter()) {
            assert_eq!(
                &std::fs::read(path).unwrap(),
                expected,
                "original source file was altered: {}",
                path.display()
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_active_tab_selects_neighbor_and_preserves_last_viewed_when_empty() {
        let dir = temp_test_dir("photo-core-tab-close");
        let data_dir = dir.join("data");
        let src_dir = dir.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();

        let p1 = src_dir.join("A.jpg");
        let p2 = src_dir.join("B.jpg");
        std::fs::write(&p1, build_test_jpeg(800, 600, 1, None)).unwrap();
        std::fs::write(&p2, build_test_jpeg(800, 600, 1, None)).unwrap();

        let mut ctrl = AppController::new(&data_dir).unwrap();
        ctrl.create_project("Tab Close Test").unwrap();
        let report = ctrl
            .import_photos(&[p1, p2], ImportMode::ReferenceInPlace)
            .unwrap();

        let t1 = ctrl.open_tab(&report.imported[0].id).unwrap();
        let t2 = ctrl.open_tab(&report.imported[1].id).unwrap();
        assert_eq!(ctrl.active_tab_id(), Some(t2.id.as_str()));

        // Close active last tab -> falls back to t1.
        let next = ctrl.close_tab(&t2.id).unwrap();
        assert_eq!(next.as_deref(), Some(t1.id.as_str()));
        assert_eq!(
            ctrl.last_viewed_photo_id(),
            Some(t1.photo_id.as_str())
        );

        // Close last remaining tab -> active_tab_id is None, last_viewed_photo_id stays on t1.photo_id.
        let next = ctrl.close_tab(&t1.id).unwrap();
        assert_eq!(next, None);
        assert_eq!(ctrl.active_tab_id(), None);
        assert_eq!(
            ctrl.last_viewed_photo_id(),
            Some(t1.photo_id.as_str())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
