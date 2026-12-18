//! Background batch export engine with per-photo progress events and clean cancellation.

use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{
    export_photo_with_protected, ExportOutcome, ExportSettings, ExportSource, ExportedFile,
    ProtectedPaths,
};
use crate::error::CoreError;

/// Maximum undrained events retained (oldest are dropped first).
pub const MAX_PENDING_EXPORT_EVENTS: usize = 8_192;

/// Terminal status of one photo within an export job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportItemStatus {
    Completed(ExportedFile),
    Skipped { existing_path: String },
    Failed { reason: String },
    Cancelled,
}

/// What happened in an [`ExportEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportEventKind {
    JobStarted,
    PhotoStarted {
        index: u32,
        photo_id: String,
    },
    PhotoFinished {
        index: u32,
        photo_id: String,
        status: ExportItemStatus,
    },
    JobFinished {
        was_cancelled: bool,
    },
}

/// Progress event emitted by the export engine (drained by frontends).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportEvent {
    pub job_id: u64,
    pub kind: ExportEventKind,
    /// Photos that reached a terminal status so far (completed + skipped + failed + cancelled).
    pub processed: u32,
    pub total: u32,
}

impl ExportEvent {
    /// Progress fraction `0.0..=1.0`.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            1.0
        } else {
            self.processed as f32 / self.total as f32
        }
    }
}

/// Final (or in-progress) result of one photo, in submission order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportItemResult {
    pub index: u32,
    pub photo_id: String,
    pub status: ExportItemStatus,
}

/// Aggregate state of an export job.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExportJobSummary {
    pub job_id: u64,
    pub total: u32,
    pub completed: u32,
    pub skipped: u32,
    pub failed: u32,
    pub cancelled: u32,
    pub is_finished: bool,
    pub was_cancelled: bool,
    /// Results of photos that reached a terminal status, sorted by `index`.
    pub results: Vec<ExportItemResult>,
}

impl ExportJobSummary {
    pub fn processed(&self) -> u32 {
        self.completed + self.skipped + self.failed + self.cancelled
    }
}

struct JobState {
    cancel: Arc<AtomicBool>,
    summary: ExportJobSummary,
}

#[derive(Default)]
struct EngineState {
    next_job_id: u64,
    jobs: HashMap<u64, JobState>,
    events: VecDeque<ExportEvent>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<EngineState>,
    done_cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, EngineState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn push_event(state: &mut EngineState, event: ExportEvent) {
    if state.events.len() >= MAX_PENDING_EXPORT_EVENTS {
        state.events.pop_front();
    }
    state.events.push_back(event);
}

/// Runs batch exports on background threads. Interactive controller calls never wait on it.
pub struct ExportEngine {
    shared: Arc<Shared>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for ExportEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportEngine")
            .field("active_jobs", &self.active_job_count())
            .finish()
    }
}

impl Default for ExportEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportEngine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared::default()),
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Validates the request and starts exporting `sources` in the background.
    /// Returns the job ID used by progress events, cancellation and waiting.
    pub fn start_batch(
        &self,
        sources: Vec<ExportSource>,
        mut settings: ExportSettings,
    ) -> Result<u64, CoreError> {
        if sources.is_empty() {
            return Err(CoreError::InvalidArgument(
                "no photos selected for export".to_string(),
            ));
        }
        settings.preset = settings.preset.validated()?;
        if settings.destination_dir.as_os_str().is_empty() {
            return Err(CoreError::InvalidArgument(
                "export destination folder is empty".to_string(),
            ));
        }
        std::fs::create_dir_all(&settings.destination_dir)?;

        let total = sources.len() as u32;
        let cancel = Arc::new(AtomicBool::new(false));
        let job_id = {
            let mut state = self.shared.lock();
            state.next_job_id += 1;
            let job_id = state.next_job_id;
            state.jobs.insert(
                job_id,
                JobState {
                    cancel: Arc::clone(&cancel),
                    summary: ExportJobSummary {
                        job_id,
                        total,
                        ..Default::default()
                    },
                },
            );
            push_event(
                &mut state,
                ExportEvent {
                    job_id,
                    kind: ExportEventKind::JobStarted,
                    processed: 0,
                    total,
                },
            );
            job_id
        };

        let shared = Arc::clone(&self.shared);
        let spawn = thread::Builder::new()
            .name(format!("photo-export-{job_id}"))
            .spawn(move || run_batch(&shared, job_id, &sources, &settings, &cancel));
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

    /// Requests cancellation of a running job. Returns `false` for unknown/finished jobs.
    pub fn cancel_job(&self, job_id: u64) -> bool {
        let state = self.shared.lock();
        match state.jobs.get(&job_id) {
            Some(job) if !job.summary.is_finished => {
                job.cancel.store(true, Ordering::Release);
                true
            }
            _ => false,
        }
    }

    /// Requests cancellation of every running job. Returns how many were signalled.
    pub fn cancel_all(&self) -> usize {
        let state = self.shared.lock();
        state
            .jobs
            .values()
            .filter(|j| !j.summary.is_finished)
            .inspect(|j| j.cancel.store(true, Ordering::Release))
            .count()
    }

    /// Takes all pending progress events (oldest first).
    pub fn drain_events(&self) -> Vec<ExportEvent> {
        self.shared.lock().events.drain(..).collect()
    }

    pub fn job_summary(&self, job_id: u64) -> Option<ExportJobSummary> {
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

    /// Blocks until `job_id` finishes (or `timeout` elapses). Returns the final summary.
    pub fn wait_for_job(&self, job_id: u64, timeout: Duration) -> Option<ExportJobSummary> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        loop {
            match state.jobs.get(&job_id) {
                None => return None,
                Some(job) if job.summary.is_finished => return Some(job.summary.clone()),
                Some(_) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            state = self
                .shared
                .done_cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Blocks until no job is running (or `timeout` elapses).
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        loop {
            if state.jobs.values().all(|j| j.summary.is_finished) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .shared
                .done_cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

impl Drop for ExportEngine {
    fn drop(&mut self) {
        self.cancel_all();
        let handles = std::mem::take(&mut *self.handles.lock().unwrap_or_else(|p| p.into_inner()));
        for handle in handles {
            let _ = handle.join();
        }
    }
}

fn resolve_parallelism(requested: u32, total: usize) -> usize {
    let auto = thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(2);
    let n = if requested == 0 {
        auto
    } else {
        requested as usize
    };
    n.clamp(1, 8).min(total.max(1))
}

fn record_result(
    shared: &Shared,
    job_id: u64,
    index: usize,
    photo_id: &str,
    status: ExportItemStatus,
) {
    let mut state = shared.lock();
    let Some(job) = state.jobs.get_mut(&job_id) else {
        return;
    };
    let s = &mut job.summary;
    match &status {
        ExportItemStatus::Completed(_) => s.completed += 1,
        ExportItemStatus::Skipped { .. } => s.skipped += 1,
        ExportItemStatus::Failed { .. } => s.failed += 1,
        ExportItemStatus::Cancelled => s.cancelled += 1,
    }
    s.results.push(ExportItemResult {
        index: index as u32,
        photo_id: photo_id.to_string(),
        status: status.clone(),
    });
    let (processed, total) = (s.processed(), s.total);
    push_event(
        &mut state,
        ExportEvent {
            job_id,
            kind: ExportEventKind::PhotoFinished {
                index: index as u32,
                photo_id: photo_id.to_string(),
                status,
            },
            processed,
            total,
        },
    );
}

fn run_batch(
    shared: &Shared,
    job_id: u64,
    sources: &[ExportSource],
    settings: &ExportSettings,
    cancel: &Arc<AtomicBool>,
) {
    let protected = ProtectedPaths::new(&settings.protected_paths);
    let next = AtomicUsize::new(0);
    let workers = resolve_parallelism(settings.max_parallel, sources.len());

    let worker = || loop {
        let index = next.fetch_add(1, Ordering::SeqCst);
        let Some(source) = sources.get(index) else {
            break;
        };
        if cancel.load(Ordering::Acquire) {
            record_result(
                shared,
                job_id,
                index,
                &source.photo_id,
                ExportItemStatus::Cancelled,
            );
            continue;
        }
        {
            let mut state = shared.lock();
            let (processed, total) = state
                .jobs
                .get(&job_id)
                .map_or((0, 0), |j| (j.summary.processed(), j.summary.total));
            push_event(
                &mut state,
                ExportEvent {
                    job_id,
                    kind: ExportEventKind::PhotoStarted {
                        index: index as u32,
                        photo_id: source.photo_id.clone(),
                    },
                    processed,
                    total,
                },
            );
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            export_photo_with_protected(source, settings, &protected, Some(cancel))
        }));
        let status = match result {
            Ok(Ok(ExportOutcome::Written(file))) => ExportItemStatus::Completed(file),
            Ok(Ok(ExportOutcome::Skipped { existing_path })) => {
                ExportItemStatus::Skipped { existing_path }
            }
            Ok(Err(CoreError::Cancelled)) => ExportItemStatus::Cancelled,
            Ok(Err(err)) => ExportItemStatus::Failed {
                reason: err.to_string(),
            },
            Err(_) => ExportItemStatus::Failed {
                reason: "internal error while exporting photo".to_string(),
            },
        };
        record_result(shared, job_id, index, &source.photo_id, status);
    };

    if workers <= 1 {
        worker();
    } else {
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(worker);
            }
        });
    }

    let mut state = shared.lock();
    let mut finished_event = None;
    if let Some(job) = state.jobs.get_mut(&job_id) {
        let s = &mut job.summary;
        s.results.sort_by_key(|r| r.index);
        s.is_finished = true;
        s.was_cancelled = cancel.load(Ordering::Acquire) || s.cancelled > 0;
        finished_event = Some(ExportEvent {
            job_id,
            kind: ExportEventKind::JobFinished {
                was_cancelled: s.was_cancelled,
            },
            processed: s.processed(),
            total: s.total,
        });
    }
    if let Some(event) = finished_event {
        push_event(&mut state, event);
    }
    drop(state);
    shared.done_cv.notify_all();
}
