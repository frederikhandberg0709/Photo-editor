//! Non-blocking background job engines for photo import (`ImportEngine`) and portable project
//! package export/import (`PackageEngine`).
//!
//! All heavy filesystem I/O (EXIF/header inspection, SHA-256 hashing, managed-copy staging,
//! ZIP archive creation/extraction, and SHA-256 package verification) runs completely outside
//! `AppController` locks so interactive edit/tab/undo calls stay sub-millisecond.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::metadata::{classify_photo_format, inspect_photo_file};
use crate::model::{
    ImportFailure, ImportMode, ImportReport, IptcMetadata, PhotoItem, ProjectManifest,
};
use crate::package::{
    import_project_package_into_store_cancellable, write_project_package_cancellable,
    PackageExportInputs, PackageExportOptions, PackageExportReport, PackageImportOptions,
    PackageImportReport,
};
use crate::store::ProjectStore;

/// Maximum undrained events retained per job engine (oldest dropped first).
pub const MAX_PENDING_JOB_EVENTS: usize = 8_192;

// =============================================================================
// Lock-free photo import staging & ImportEngine
// =============================================================================

/// Self-contained snapshot needed to inspect, hash, and stage photo imports without holding
/// any `AppController` lock.
#[derive(Debug, Clone)]
pub struct ImportPreparation {
    pub project_id: String,
    pub store: ProjectStore,
    pub existing_source_paths: HashSet<String>,
    /// SHA-256 content hashes of photos already in the project. `CopyToProject` imports skip
    /// files whose content is already present, so re-importing a memory card never duplicates.
    pub existing_content_hashes: HashSet<String>,
    pub imported_unix_secs: i64,
}

/// Result of processing a single input path during a photo import job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ImportItemOutcome {
    Imported(Box<PhotoItem>),
    SkippedDuplicate { path: String },
    SkippedUnsupported { path: String },
    Failed { path: String, reason: String },
    Cancelled { path: String },
}

/// What happened in an [`ImportEvent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ImportEventKind {
    JobStarted,
    PhotoProcessed {
        index: u32,
        outcome: ImportItemOutcome,
    },
    JobFinished {
        was_cancelled: bool,
    },
}

/// Progress event emitted by [`ImportEngine`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportEvent {
    pub job_id: u64,
    pub kind: ImportEventKind,
    pub processed: u32,
    pub total: u32,
}

impl ImportEvent {
    /// Progress fraction `0.0..=1.0`.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            1.0
        } else {
            self.processed as f32 / self.total as f32
        }
    }
}

/// Aggregate state of a background photo import job.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ImportJobSummary {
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
    pub report: ImportReport,
}

impl ImportJobSummary {
    pub fn processed(&self) -> u32 {
        self.imported
            + self.skipped_duplicates
            + self.skipped_unsupported
            + self.failed
            + self.cancelled
    }
}

/// Optional callback invoked when a background import finishes staging photos, used by
/// `PhotoController` to commit the staged `PhotoItem`s into the active project under a brief
/// write lock before marking the job finished.
pub type ImportCommitFn =
    Box<dyn FnOnce(&str, &[PhotoItem]) -> Result<(), CoreError> + Send + 'static>;

/// Stages photo imports completely outside `AppController` locks: validates paths, inspects
/// EXIF/headers, computes SHA-256 content hashes, and copies managed sources when requested.
///
/// Original source files are opened strictly read-only and never modified.
pub fn stage_photo_imports<P, F>(
    prep: &ImportPreparation,
    paths: &[P],
    mode: ImportMode,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_item: F,
) -> ImportReport
where
    P: AsRef<Path>,
    F: FnMut(u32, &ImportItemOutcome),
{
    let mut existing_paths = prep.existing_source_paths.clone();
    let mut existing_hashes = prep.existing_content_hashes.clone();
    let mut report = ImportReport::default();

    for (idx, raw_path) in paths.iter().enumerate() {
        let input_path = raw_path.as_ref();
        let raw_display = input_path.to_string_lossy().into_owned();

        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            on_item(idx as u32, &ImportItemOutcome::Cancelled { path: raw_display });
            continue;
        }

        let outcome = stage_single_photo(
            prep,
            input_path,
            &raw_display,
            mode,
            &mut existing_paths,
            &mut existing_hashes,
            cancel,
        );

        match &outcome {
            ImportItemOutcome::Imported(item) => report.imported.push((**item).clone()),
            ImportItemOutcome::SkippedDuplicate { path } => {
                report.skipped_duplicates.push(path.clone());
            }
            ImportItemOutcome::SkippedUnsupported { path } => {
                report.skipped_unsupported.push(path.clone());
            }
            ImportItemOutcome::Failed { path, reason } => {
                report.failed.push(ImportFailure {
                    path: path.clone(),
                    reason: reason.clone(),
                });
            }
            ImportItemOutcome::Cancelled { .. } => {}
        }

        on_item(idx as u32, &outcome);
    }

    report
}

fn stage_single_photo(
    prep: &ImportPreparation,
    input_path: &Path,
    raw_display: &str,
    mode: ImportMode,
    existing_paths: &mut HashSet<String>,
    existing_hashes: &mut HashSet<String>,
    cancel: Option<&Arc<AtomicBool>>,
) -> ImportItemOutcome {
    if !input_path.exists() {
        return ImportItemOutcome::Failed {
            path: raw_display.to_string(),
            reason: "file does not exist".to_string(),
        };
    }
    if !input_path.is_file() {
        return ImportItemOutcome::Failed {
            path: raw_display.to_string(),
            reason: "path is not a regular file".to_string(),
        };
    }

    if classify_photo_format(input_path).is_none() {
        return ImportItemOutcome::SkippedUnsupported {
            path: raw_display.to_string(),
        };
    }

    let canonical =
        std::fs::canonicalize(input_path).unwrap_or_else(|_| input_path.to_path_buf());
    let canonical_str = canonical.to_string_lossy().into_owned();

    if mode == ImportMode::ReferenceInPlace && existing_paths.contains(&canonical_str) {
        return ImportItemOutcome::SkippedDuplicate {
            path: raw_display.to_string(),
        };
    }

    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return ImportItemOutcome::Cancelled {
            path: raw_display.to_string(),
        };
    }

    let inspected = match inspect_photo_file(&canonical) {
        Ok(Some(info)) => info,
        Ok(None) => {
            return ImportItemOutcome::SkippedUnsupported {
                path: raw_display.to_string(),
            };
        }
        Err(err) => {
            return ImportItemOutcome::Failed {
                path: raw_display.to_string(),
                reason: err.to_string(),
            };
        }
    };

    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return ImportItemOutcome::Cancelled {
            path: raw_display.to_string(),
        };
    }

    // Managed copies are de-duplicated by content: the same frame re-imported from a card (or
    // picked twice in one batch) is skipped before any bytes are copied.
    if mode == ImportMode::CopyToProject && !existing_hashes.insert(inspected.content_hash.clone())
    {
        return ImportItemOutcome::SkippedDuplicate {
            path: raw_display.to_string(),
        };
    }

    let file_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("photo")
        .to_string();

    let photo_id = uuid::Uuid::new_v4().to_string();

    let (source_path, is_managed_copy) = match mode {
        ImportMode::ReferenceInPlace => {
            existing_paths.insert(canonical_str.clone());
            (canonical_str, false)
        }
        ImportMode::CopyToProject => {
            match prep.store.copy_into_managed_sources(
                &prep.project_id,
                &photo_id,
                &canonical,
                &file_name,
            ) {
                Ok(copied_path) => {
                    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                        let _ = std::fs::remove_file(&copied_path);
                        return ImportItemOutcome::Cancelled {
                            path: raw_display.to_string(),
                        };
                    }
                    let copied_canon =
                        std::fs::canonicalize(&copied_path).unwrap_or(copied_path);
                    (copied_canon.to_string_lossy().into_owned(), true)
                }
                Err(err) => {
                    return ImportItemOutcome::Failed {
                        path: raw_display.to_string(),
                        reason: err.to_string(),
                    };
                }
            }
        }
    };

    ImportItemOutcome::Imported(Box::new(PhotoItem {
        id: photo_id,
        file_name,
        source_path,
        is_managed_copy,
        format: inspected.format,
        width: inspected.width,
        height: inspected.height,
        exif_orientation: inspected.exif_orientation,
        file_size_bytes: inspected.file_size_bytes,
        content_hash: inspected.content_hash,
        captured_unix_secs: inspected.captured_unix_secs,
        imported_unix_secs: prep.imported_unix_secs,
        is_flagged: false,
        is_missing: false,
        has_edits: false,
        is_edit_completed: false,
        exported_unix_secs: None,
        exported_fingerprint: None,
        is_export_current: false,
        metadata: IptcMetadata::default(),
    }))
}

struct ImportJobState {
    cancel: Arc<AtomicBool>,
    summary: ImportJobSummary,
    pending_commit_items: Vec<PhotoItem>,
}

#[derive(Default)]
struct ImportEngineState {
    next_job_id: u64,
    jobs: HashMap<u64, ImportJobState>,
    events: VecDeque<ImportEvent>,
}

#[derive(Default)]
struct SharedImportEngine {
    state: Mutex<ImportEngineState>,
    done_cv: Condvar,
}

impl SharedImportEngine {
    fn lock(&self) -> MutexGuard<'_, ImportEngineState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn push_import_event(state: &mut ImportEngineState, event: ImportEvent) {
    if state.events.len() >= MAX_PENDING_JOB_EVENTS {
        state.events.pop_front();
    }
    state.events.push_back(event);
}

/// Runs batch photo imports on background threads without blocking interactive controller calls.
pub struct ImportEngine {
    shared: Arc<SharedImportEngine>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for ImportEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportEngine")
            .field("active_jobs", &self.active_job_count())
            .finish()
    }
}

impl Default for ImportEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ImportEngine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SharedImportEngine::default()),
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Starts a non-blocking background photo import job and returns its `job_id`.
    pub fn start_import(
        &self,
        prep: ImportPreparation,
        paths: Vec<PathBuf>,
        mode: ImportMode,
        on_commit: Option<ImportCommitFn>,
    ) -> Result<u64, CoreError> {
        let total = paths.len() as u32;
        let cancel = Arc::new(AtomicBool::new(false));
        let job_id = {
            let mut st = self.shared.lock();
            st.next_job_id += 1;
            let job_id = st.next_job_id;
            st.jobs.insert(
                job_id,
                ImportJobState {
                    cancel: Arc::clone(&cancel),
                    summary: ImportJobSummary {
                        job_id,
                        project_id: prep.project_id.clone(),
                        total,
                        ..Default::default()
                    },
                    pending_commit_items: Vec::new(),
                },
            );
            push_import_event(
                &mut st,
                ImportEvent {
                    job_id,
                    kind: ImportEventKind::JobStarted,
                    processed: 0,
                    total,
                },
            );
            job_id
        };

        let shared = Arc::clone(&self.shared);
        let spawn = thread::Builder::new()
            .name(format!("photo-import-{job_id}"))
            .spawn(move || {
                run_import_job(&shared, job_id, &prep, &paths, mode, &cancel, on_commit);
            });

        match spawn {
            Ok(handle) => {
                let mut handles = self.handles.lock().unwrap_or_else(|p| p.into_inner());
                handles.retain(|h| !h.is_finished());
                handles.push(handle);
                Ok(job_id)
            }
            Err(err) => {
                self.shared.lock().jobs.remove(&job_id);
                Err(CoreError::from(err))
            }
        }
    }

    pub fn cancel_job(&self, job_id: u64) -> bool {
        let st = self.shared.lock();
        match st.jobs.get(&job_id) {
            Some(job) if !job.summary.is_finished => {
                job.cancel.store(true, Ordering::Release);
                true
            }
            _ => false,
        }
    }

    pub fn cancel_all(&self) -> usize {
        let st = self.shared.lock();
        st.jobs
            .values()
            .filter(|j| !j.summary.is_finished)
            .inspect(|j| j.cancel.store(true, Ordering::Release))
            .count()
    }

    pub fn drain_events(&self) -> Vec<ImportEvent> {
        self.shared.lock().events.drain(..).collect()
    }

    pub fn job_summary(&self, job_id: u64) -> Option<ImportJobSummary> {
        self.shared
            .lock()
            .jobs
            .get(&job_id)
            .map(|j| j.summary.clone())
    }

    /// Takes the staged `PhotoItem`s for a finished job that did not run an `on_commit` hook.
    pub fn take_staged_items(&self, job_id: u64) -> Option<(String, Vec<PhotoItem>)> {
        let mut st = self.shared.lock();
        let job = st.jobs.get_mut(&job_id)?;
        if !job.summary.is_finished {
            return None;
        }
        let items = std::mem::take(&mut job.pending_commit_items);
        Some((job.summary.project_id.clone(), items))
    }

    pub fn active_job_count(&self) -> usize {
        self.shared
            .lock()
            .jobs
            .values()
            .filter(|j| !j.summary.is_finished)
            .count()
    }

    pub fn wait_for_job(&self, job_id: u64, timeout: Duration) -> Option<ImportJobSummary> {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.lock();
        loop {
            match st.jobs.get(&job_id) {
                None => return None,
                Some(job) if job.summary.is_finished => return Some(job.summary.clone()),
                Some(_) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            st = self
                .shared
                .done_cv
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.lock();
        loop {
            if st.jobs.values().all(|j| j.summary.is_finished) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            st = self
                .shared
                .done_cv
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

impl Drop for ImportEngine {
    fn drop(&mut self) {
        self.cancel_all();
        let handles =
            std::mem::take(&mut *self.handles.lock().unwrap_or_else(|p| p.into_inner()));
        for handle in handles {
            let _ = handle.join();
        }
    }
}

fn run_import_job(
    shared: &SharedImportEngine,
    job_id: u64,
    prep: &ImportPreparation,
    paths: &[PathBuf],
    mode: ImportMode,
    cancel: &Arc<AtomicBool>,
    on_commit: Option<ImportCommitFn>,
) {
    let report = catch_unwind(AssertUnwindSafe(|| {
        stage_photo_imports(prep, paths, mode, Some(cancel), |index, outcome| {
            let mut st = shared.lock();
            if let Some(job) = st.jobs.get_mut(&job_id) {
                match outcome {
                    ImportItemOutcome::Imported(item) => {
                        job.summary.imported += 1;
                        job.summary.report.imported.push((**item).clone());
                    }
                    ImportItemOutcome::SkippedDuplicate { path } => {
                        job.summary.skipped_duplicates += 1;
                        job.summary.report.skipped_duplicates.push(path.clone());
                    }
                    ImportItemOutcome::SkippedUnsupported { path } => {
                        job.summary.skipped_unsupported += 1;
                        job.summary.report.skipped_unsupported.push(path.clone());
                    }
                    ImportItemOutcome::Failed { path, reason } => {
                        job.summary.failed += 1;
                        job.summary.report.failed.push(ImportFailure {
                            path: path.clone(),
                            reason: reason.clone(),
                        });
                    }
                    ImportItemOutcome::Cancelled { .. } => {
                        job.summary.cancelled += 1;
                    }
                }
                let processed = job.summary.processed();
                let total = job.summary.total;
                push_import_event(
                    &mut st,
                    ImportEvent {
                        job_id,
                        kind: ImportEventKind::PhotoProcessed {
                            index,
                            outcome: outcome.clone(),
                        },
                        processed,
                        total,
                    },
                );
            }
        })
    }))
    .unwrap_or_default();

    let mut committed_via_hook = false;
    if let Some(commit_fn) = on_commit {
        if !report.imported.is_empty() {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                commit_fn(&prep.project_id, &report.imported)
            }));
        }
        committed_via_hook = true;
    }

    let was_cancelled = cancel.load(Ordering::Acquire);
    let mut st = shared.lock();
    if let Some(job) = st.jobs.get_mut(&job_id) {
        if !committed_via_hook {
            job.pending_commit_items = report.imported;
        }
        job.summary.is_finished = true;
        job.summary.was_cancelled = was_cancelled;
        let processed = job.summary.processed();
        let total = job.summary.total;
        push_import_event(
            &mut st,
            ImportEvent {
                job_id,
                kind: ImportEventKind::JobFinished { was_cancelled },
                processed,
                total,
            },
        );
    }
    shared.done_cv.notify_all();
}

// =============================================================================
// Background portable package export/import engine (PackageEngine)
// =============================================================================

/// Direction of a background portable project package job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackageJobKind {
    Export,
    Import,
}

/// Terminal or in-progress status of a background package job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackageJobOutcome {
    Running,
    ExportCompleted(PackageExportReport),
    ImportCompleted(PackageImportReport),
    Cancelled,
    Failed { reason: String },
}

/// Event emitted when a background package job starts or finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageEvent {
    pub job_id: u64,
    pub kind: PackageJobKind,
    pub outcome: PackageJobOutcome,
}

/// Snapshot of a background package job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageJobSummary {
    pub job_id: u64,
    pub kind: PackageJobKind,
    pub is_finished: bool,
    pub was_cancelled: bool,
    pub outcome: PackageJobOutcome,
}

/// Optional callback invoked after a background package import stages & verifies a bundle,
/// allowing `PhotoController` to register the imported project under a brief write lock.
pub type PackageImportCommitFn = Box<
    dyn FnOnce(ProjectManifest, PackageImportReport, &PackageImportOptions) -> Result<PackageImportReport, CoreError>
        + Send
        + 'static,
>;

struct PackageJobState {
    cancel: Arc<AtomicBool>,
    summary: PackageJobSummary,
}

#[derive(Default)]
struct PackageEngineState {
    next_job_id: u64,
    jobs: HashMap<u64, PackageJobState>,
    events: VecDeque<PackageEvent>,
}

#[derive(Default)]
struct SharedPackageEngine {
    state: Mutex<PackageEngineState>,
    done_cv: Condvar,
}

impl SharedPackageEngine {
    fn lock(&self) -> MutexGuard<'_, PackageEngineState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn push_package_event(state: &mut PackageEngineState, event: PackageEvent) {
    if state.events.len() >= MAX_PENDING_JOB_EVENTS {
        state.events.pop_front();
    }
    state.events.push_back(event);
}

/// Runs portable `.photoproject` / `.photoproject.zip` export and import jobs on background
/// threads with cooperative cancellation so bundle zipping/unzipping never blocks interactive UI.
pub struct PackageEngine {
    shared: Arc<SharedPackageEngine>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for PackageEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackageEngine")
            .field("active_jobs", &self.active_job_count())
            .finish()
    }
}

impl Default for PackageEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PackageEngine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SharedPackageEngine::default()),
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Starts a non-blocking background portable package export job.
    pub fn start_export(
        &self,
        inputs: PackageExportInputs,
        destination: PathBuf,
        options: PackageExportOptions,
    ) -> Result<u64, CoreError> {
        if destination.as_os_str().is_empty() {
            return Err(CoreError::InvalidArgument(
                "package destination path cannot be empty".to_string(),
            ));
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let job_id = self.register_job(PackageJobKind::Export, Arc::clone(&cancel));

        let shared = Arc::clone(&self.shared);
        let spawn = thread::Builder::new()
            .name(format!("photo-pkg-export-{job_id}"))
            .spawn(move || {
                let res = catch_unwind(AssertUnwindSafe(|| {
                    write_project_package_cancellable(
                        &inputs,
                        &destination,
                        &options,
                        Some(&cancel),
                    )
                }));
                let (outcome, was_cancelled) = match res {
                    Ok(Ok(report)) => (PackageJobOutcome::ExportCompleted(report), false),
                    Ok(Err(CoreError::Cancelled)) => (PackageJobOutcome::Cancelled, true),
                    Ok(Err(err)) => (
                        PackageJobOutcome::Failed {
                            reason: err.to_string(),
                        },
                        false,
                    ),
                    Err(_) => (
                        PackageJobOutcome::Failed {
                            reason: "package export worker panicked".to_string(),
                        },
                        false,
                    ),
                };
                finish_package_job(&shared, job_id, PackageJobKind::Export, outcome, was_cancelled);
            });

        self.record_handle(job_id, spawn)
    }

    /// Starts a non-blocking background portable package import job.
    pub fn start_import(
        &self,
        store: ProjectStore,
        package_path: PathBuf,
        options: PackageImportOptions,
        existing_project_ids: HashSet<String>,
        on_commit: Option<PackageImportCommitFn>,
    ) -> Result<u64, CoreError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let job_id = self.register_job(PackageJobKind::Import, Arc::clone(&cancel));

        let shared = Arc::clone(&self.shared);
        let spawn = thread::Builder::new()
            .name(format!("photo-pkg-import-{job_id}"))
            .spawn(move || {
                let res = catch_unwind(AssertUnwindSafe(|| {
                    let (manifest, report) = import_project_package_into_store_cancellable(
                        &store,
                        &package_path,
                        &options,
                        &existing_project_ids,
                        Some(&cancel),
                    )?;
                    if let Some(commit_fn) = on_commit {
                        commit_fn(manifest, report, &options)
                    } else {
                        Ok(report)
                    }
                }));
                let (outcome, was_cancelled) = match res {
                    Ok(Ok(report)) => (PackageJobOutcome::ImportCompleted(report), false),
                    Ok(Err(CoreError::Cancelled)) => (PackageJobOutcome::Cancelled, true),
                    Ok(Err(err)) => (
                        PackageJobOutcome::Failed {
                            reason: err.to_string(),
                        },
                        false,
                    ),
                    Err(_) => (
                        PackageJobOutcome::Failed {
                            reason: "package import worker panicked".to_string(),
                        },
                        false,
                    ),
                };
                finish_package_job(&shared, job_id, PackageJobKind::Import, outcome, was_cancelled);
            });

        self.record_handle(job_id, spawn)
    }

    fn register_job(&self, kind: PackageJobKind, cancel: Arc<AtomicBool>) -> u64 {
        let mut st = self.shared.lock();
        st.next_job_id += 1;
        let job_id = st.next_job_id;
        st.jobs.insert(
            job_id,
            PackageJobState {
                cancel,
                summary: PackageJobSummary {
                    job_id,
                    kind,
                    is_finished: false,
                    was_cancelled: false,
                    outcome: PackageJobOutcome::Running,
                },
            },
        );
        push_package_event(
            &mut st,
            PackageEvent {
                job_id,
                kind,
                outcome: PackageJobOutcome::Running,
            },
        );
        job_id
    }

    fn record_handle(
        &self,
        job_id: u64,
        spawn: std::io::Result<JoinHandle<()>>,
    ) -> Result<u64, CoreError> {
        match spawn {
            Ok(handle) => {
                let mut handles = self.handles.lock().unwrap_or_else(|p| p.into_inner());
                handles.retain(|h| !h.is_finished());
                handles.push(handle);
                Ok(job_id)
            }
            Err(err) => {
                self.shared.lock().jobs.remove(&job_id);
                Err(CoreError::from(err))
            }
        }
    }

    pub fn cancel_job(&self, job_id: u64) -> bool {
        let st = self.shared.lock();
        match st.jobs.get(&job_id) {
            Some(job) if !job.summary.is_finished => {
                job.cancel.store(true, Ordering::Release);
                true
            }
            _ => false,
        }
    }

    pub fn cancel_all(&self) -> usize {
        let st = self.shared.lock();
        st.jobs
            .values()
            .filter(|j| !j.summary.is_finished)
            .inspect(|j| j.cancel.store(true, Ordering::Release))
            .count()
    }

    pub fn drain_events(&self) -> Vec<PackageEvent> {
        self.shared.lock().events.drain(..).collect()
    }

    pub fn job_summary(&self, job_id: u64) -> Option<PackageJobSummary> {
        self.shared
            .lock()
            .jobs
            .get(&job_id)
            .map(|j| j.summary.clone())
    }

    pub fn active_job_count(&self) -> usize {
        self.shared
            .lock()
            .jobs
            .values()
            .filter(|j| !j.summary.is_finished)
            .count()
    }

    pub fn wait_for_job(&self, job_id: u64, timeout: Duration) -> Option<PackageJobSummary> {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.lock();
        loop {
            match st.jobs.get(&job_id) {
                None => return None,
                Some(job) if job.summary.is_finished => return Some(job.summary.clone()),
                Some(_) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            st = self
                .shared
                .done_cv
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.lock();
        loop {
            if st.jobs.values().all(|j| j.summary.is_finished) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            st = self
                .shared
                .done_cv
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

impl Drop for PackageEngine {
    fn drop(&mut self) {
        self.cancel_all();
        let handles =
            std::mem::take(&mut *self.handles.lock().unwrap_or_else(|p| p.into_inner()));
        for handle in handles {
            let _ = handle.join();
        }
    }
}

fn finish_package_job(
    shared: &SharedPackageEngine,
    job_id: u64,
    kind: PackageJobKind,
    outcome: PackageJobOutcome,
    was_cancelled: bool,
) {
    let mut st = shared.lock();
    if let Some(job) = st.jobs.get_mut(&job_id) {
        job.summary.is_finished = true;
        job.summary.was_cancelled = was_cancelled;
        job.summary.outcome = outcome.clone();
    }
    push_package_event(
        &mut st,
        PackageEvent {
            job_id,
            kind,
            outcome,
        },
    );
    shared.done_cv.notify_all();
}
