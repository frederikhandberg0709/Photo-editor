use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::{self, JoinHandle};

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

#[derive(Default)]
struct PersistenceState {
    pending_manifests: HashMap<String, ProjectManifest>,
    pending_index: Option<Vec<ProjectIndexEntry>>,
    in_flight: usize,
    shutdown: bool,
    last_error: Option<String>,
}

/// Coalescing background persistence worker so interactive edit mutations never block on
/// filesystem metadata locks or `fsync` (even while 50-photo batch exports saturate the SSD).
struct PersistenceQueue {
    data_dir: PathBuf,
    state: Mutex<PersistenceState>,
    work_cv: Condvar,
    done_cv: Condvar,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for PersistenceQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        f.debug_struct("PersistenceQueue")
            .field("pending_manifests", &st.pending_manifests.len())
            .field("pending_index", &st.pending_index.is_some())
            .field("in_flight", &st.in_flight)
            .finish()
    }
}

static ACTIVE_PERSISTENCE_QUEUES: OnceLock<Mutex<HashMap<PathBuf, Vec<Weak<PersistenceQueue>>>>> =
    OnceLock::new();

fn registry() -> &'static Mutex<HashMap<PathBuf, Vec<Weak<PersistenceQueue>>>> {
    ACTIVE_PERSISTENCE_QUEUES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical_dir_key(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

fn register_queue(key: &Path, queue: &Arc<PersistenceQueue>) {
    let mut map = registry().lock().unwrap_or_else(|p| p.into_inner());
    let list = map.entry(key.to_path_buf()).or_default();
    list.retain(|w| w.strong_count() > 0);
    list.push(Arc::downgrade(queue));
}

fn flush_queues_for_dir(key: &Path) {
    if key.as_os_str().is_empty() {
        return;
    }
    let queues: Vec<Arc<PersistenceQueue>> = {
        let mut map = registry().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(list) = map.get_mut(key) {
            list.retain(|w| w.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        } else {
            Vec::new()
        }
    };
    for q in queues {
        q.flush();
    }
}

impl PersistenceQueue {
    fn new(data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            state: Mutex::new(PersistenceState::default()),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
            thread: Mutex::new(None),
        })
    }

    fn ensure_started(self: &Arc<Self>) {
        let mut handle_guard = self.thread.lock().unwrap_or_else(|p| p.into_inner());
        if handle_guard.is_some() {
            return;
        }
        let shared = Arc::clone(self);
        if let Ok(handle) = thread::Builder::new()
            .name("photo-persist".to_string())
            .spawn(move || persistence_worker_loop(shared))
        {
            *handle_guard = Some(handle);
        }
    }

    fn enqueue_manifest(self: &Arc<Self>, manifest: ProjectManifest) {
        self.ensure_started();
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.shutdown {
            return;
        }
        st.pending_manifests.insert(manifest.id.clone(), manifest);
        self.work_cv.notify_one();
    }

    fn enqueue_index(self: &Arc<Self>, entries: Vec<ProjectIndexEntry>) {
        self.ensure_started();
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.shutdown {
            return;
        }
        st.pending_index = Some(entries);
        self.work_cv.notify_one();
    }

    fn cancel_project_and_wait(&self, project_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.pending_manifests.remove(project_id);
        while st.in_flight > 0 {
            st = self
                .done_cv
                .wait(st)
                .unwrap_or_else(|p| p.into_inner());
        }
    }

    /// Synchronously writes all queued manifests/index entries to disk and waits for any
    /// in-flight background writes to complete.
    fn flush(&self) {
        let (manifests, index_opt) = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let manifests: Vec<ProjectManifest> =
                st.pending_manifests.drain().map(|(_, m)| m).collect();
            let index_opt = st.pending_index.take();
            (manifests, index_opt)
        };

        for manifest in &manifests {
            let _ = write_manifest_to_disk(&self.data_dir, manifest, true);
        }
        if let Some(ref entries) = index_opt {
            let _ = write_index_to_disk(&self.data_dir, entries, true);
        }

        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while st.in_flight > 0 {
            st = self
                .done_cv
                .wait(st)
                .unwrap_or_else(|p| p.into_inner());
        }
    }
}

impl Drop for PersistenceQueue {
    fn drop(&mut self) {
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.shutdown = true;
            self.work_cv.notify_all();
        }
        if let Some(handle) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = handle.join();
        }
        // Safety fallback if the worker thread was never spawned.
        let (manifests, index_opt) = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let manifests: Vec<ProjectManifest> =
                st.pending_manifests.drain().map(|(_, m)| m).collect();
            let index_opt = st.pending_index.take();
            (manifests, index_opt)
        };
        for manifest in &manifests {
            let _ = write_manifest_to_disk(&self.data_dir, manifest, true);
        }
        if let Some(ref entries) = index_opt {
            let _ = write_index_to_disk(&self.data_dir, entries, true);
        }
    }
}

fn persistence_worker_loop(queue: Arc<PersistenceQueue>) {
    loop {
        let (manifests, index_opt) = {
            let mut st = queue.state.lock().unwrap_or_else(|p| p.into_inner());
            while st.pending_manifests.is_empty() && st.pending_index.is_none() && !st.shutdown {
                st = queue
                    .work_cv
                    .wait(st)
                    .unwrap_or_else(|p| p.into_inner());
            }
            if st.pending_manifests.is_empty() && st.pending_index.is_none() && st.shutdown {
                return;
            }
            let manifests: Vec<ProjectManifest> =
                st.pending_manifests.drain().map(|(_, m)| m).collect();
            let index_opt = st.pending_index.take();
            st.in_flight += 1;
            (manifests, index_opt)
        };

        let mut last_err: Option<String> = None;
        for manifest in &manifests {
            if let Err(err) = write_manifest_to_disk(&queue.data_dir, manifest, false) {
                last_err = Some(err.to_string());
            }
        }
        if let Some(ref entries) = index_opt {
            if let Err(err) = write_index_to_disk(&queue.data_dir, entries, false) {
                last_err = Some(err.to_string());
            }
        }

        let mut st = queue.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(err) = last_err {
            st.last_error = Some(err);
        }
        st.in_flight = st.in_flight.saturating_sub(1);
        if st.in_flight == 0 {
            queue.done_cv.notify_all();
        }
    }
}

fn write_manifest_to_disk(
    data_dir: &Path,
    manifest: &ProjectManifest,
    sync: bool,
) -> Result<(), CoreError> {
    if data_dir.as_os_str().is_empty() {
        return Ok(());
    }
    validate_project_id(&manifest.id)?;
    let project_dir = data_dir.join("projects").join(&manifest.id);
    std::fs::create_dir_all(&project_dir)?;
    let path = project_dir.join("manifest.json");
    atomic_write_json_impl(&path, manifest, false, sync)
}

fn write_index_to_disk(
    data_dir: &Path,
    entries: &[ProjectIndexEntry],
    sync: bool,
) -> Result<(), CoreError> {
    if data_dir.as_os_str().is_empty() {
        return Ok(());
    }
    let file = ProjectsIndexFile {
        schema_version: PROJECT_SCHEMA_VERSION,
        projects: entries.to_vec(),
    };
    let path = data_dir.join("projects_index.json");
    atomic_write_json_impl(&path, &file, false, sync)
}

/// Manages atomic on-disk storage for projects under `data_dir`.
#[derive(Debug, Clone)]
pub struct ProjectStore {
    data_dir: PathBuf,
    data_dir_key: PathBuf,
    persistence: Arc<PersistenceQueue>,
}

impl ProjectStore {
    pub fn new(data_dir: PathBuf) -> Result<Self, CoreError> {
        let data_dir_key = if !data_dir.as_os_str().is_empty() {
            std::fs::create_dir_all(data_dir.join("projects"))?;
            let key = canonical_dir_key(&data_dir);
            // Flush any other live ProjectStore writing to the same workspace directory so
            // newly opened controllers always observe the latest persisted state.
            flush_queues_for_dir(&key);
            key
        } else {
            PathBuf::new()
        };
        let persistence = PersistenceQueue::new(data_dir.clone());
        if !data_dir_key.as_os_str().is_empty() {
            register_queue(&data_dir_key, &persistence);
        }
        Ok(Self {
            data_dir,
            data_dir_key,
            persistence,
        })
    }

    /// Flushes all queued background manifest/index writes to disk with `fsync`.
    pub fn flush_durability(&self) {
        self.persistence.flush();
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
            Err(err) => Err(CoreError::from(err)),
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
        flush_queues_for_dir(&self.data_dir_key);

        let mut entries: Vec<ProjectIndexEntry> = match std::fs::read_to_string(self.index_path()) {
            Ok(raw) => serde_json::from_str::<ProjectsIndexFile>(&raw)
                .map(|idx| idx.projects)
                .unwrap_or_default(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(CoreError::from(err)),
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

    /// Persists the recent-projects index asynchronously via the coalescing persistence queue.
    pub fn save_index(&self, entries: &[ProjectIndexEntry]) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        self.persistence.enqueue_index(entries.to_vec());
        Ok(())
    }

    /// Persists a project's `manifest.json` asynchronously via the coalescing background queue
    /// so interactive edit/tab/undo mutations execute zero blocking disk syscalls.
    pub fn save_manifest(&self, manifest: &ProjectManifest) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        validate_project_id(&manifest.id)?;
        self.persistence.enqueue_manifest(manifest.clone());
        Ok(())
    }

    /// Synchronously writes a project's `manifest.json` to disk immediately (used on initial
    /// project creation so the project directory exists immediately on disk).
    pub fn save_manifest_sync(&self, manifest: &ProjectManifest) -> Result<(), CoreError> {
        write_manifest_to_disk(&self.data_dir, manifest, false)
    }

    /// Loads and validates a project's `manifest.json` from disk.
    pub fn load_manifest(&self, project_id: &str) -> Result<ProjectManifest, CoreError> {
        flush_queues_for_dir(&self.data_dir_key);
        let path = self.manifest_path(project_id)?;
        let raw = std::fs::read_to_string(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CoreError::NotFound(format!("project not found: {project_id}"))
            } else {
                CoreError::from(err)
            }
        })?;
        let mut manifest: ProjectManifest = serde_json::from_str(&raw)
            .map_err(|err| CoreError::Serialization(format!("invalid project manifest: {err}")))?;
        if manifest.schema_version > PROJECT_SCHEMA_VERSION {
            return Err(CoreError::UnsupportedSchemaVersion {
                found: manifest.schema_version,
                supported: PROJECT_SCHEMA_VERSION,
            });
        }
        self.rebase_managed_sources(&mut manifest)?;
        Ok(manifest)
    }

    /// Managed copies always live in `<project_dir>/sources/`, so their absolute paths are
    /// re-derived from this store's data directory on load. Projects therefore survive the data
    /// directory moving: iOS assigns a new app container path on reinstall/update, and desktop
    /// users may move or restore the workspace folder. Copies that were flagged missing only
    /// because of a stale path are un-flagged when the file is present.
    fn rebase_managed_sources(&self, manifest: &mut ProjectManifest) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        let sources_dir = self.sources_dir(&manifest.id)?;
        for photo in manifest.photos.iter_mut().filter(|p| p.is_managed_copy) {
            let Some(file_name) = Path::new(&photo.source_path).file_name() else {
                continue;
            };
            let rebased = sources_dir.join(file_name);
            if rebased.as_os_str() != std::ffi::OsStr::new(&photo.source_path) {
                photo.source_path = rebased.to_string_lossy().into_owned();
            }
            if photo.is_missing && rebased.is_file() {
                photo.is_missing = false;
            }
        }
        Ok(())
    }

    /// Deletes a project's directory and all managed files under it.
    /// Never touches external referenced original source files.
    pub fn delete_project_dir(&self, project_id: &str) -> Result<(), CoreError> {
        if self.data_dir.as_os_str().is_empty() {
            return Ok(());
        }
        self.persistence.cancel_project_and_wait(project_id);
        let dir = self.project_dir(project_id)?;
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(CoreError::from(err)),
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

/// Atomically writes pretty-printed JSON to `path` via a sibling temporary file + `sync_all` + `rename`.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CoreError> {
    atomic_write_json_impl(path, value, true, true)
}

/// Atomically writes compact JSON to `path` via a sibling temporary file + `rename` without
/// blocking the caller on `fsync` (pair with [`ProjectStore::flush_durability`]).
pub fn atomic_write_json_fast<T: Serialize>(path: &Path, value: &T) -> Result<(), CoreError> {
    atomic_write_json_impl(path, value, false, false)
}

fn atomic_write_json_impl<T: Serialize>(
    path: &Path,
    value: &T,
    pretty: bool,
    sync_immediately: bool,
) -> Result<(), CoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| CoreError::InvalidArgument(format!("invalid path: {}", path.display())))?;
    std::fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data.json");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));

    let serialized = if pretty {
        serde_json::to_vec_pretty(value)
    } else {
        serde_json::to_vec(value)
    }
    .map_err(|err| CoreError::Serialization(err.to_string()))?;

    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&serialized)?;
        if sync_immediately {
            file.sync_all()?;
        }
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }

    Ok(())
}
