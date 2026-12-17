use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::cache::{CachedImageInfo, ImageCache, ImageTier};
use crate::decoder::{DefaultImageDecoder, ImageDecoder, PixelFormat};
use crate::error::CoreError;

/// Scheduling priority for background decode tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum DecodePriority {
    /// Background cache warm-up.
    Low = 0,
    /// Offscreen upcoming Review thumbnails or inactive tabs.
    Prefetch = 1,
    /// Currently visible Review grid thumbnails.
    #[default]
    Visible = 2,
    /// Active Edit tab proxy or 100% focus inspection.
    Immediate = 3,
}

/// Terminal outcome for a background decode job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecodeJobStatus {
    Completed(CachedImageInfo),
    Cancelled,
    Failed(String),
}

/// Event emitted when a background decode job finishes, fails, or is cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeEvent {
    pub job_id: u64,
    pub photo_id: String,
    pub tier: ImageTier,
    pub batch_tag: Option<String>,
    pub status: DecodeJobStatus,
    pub worker_thread: String,
}

/// Snapshot of background decode queue activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DecodeQueueStats {
    pub queued: u32,
    pub in_flight: u32,
    pub completed_total: u64,
    pub cancelled_total: u64,
    pub failed_total: u64,
    pub pending_events: u32,
    pub worker_threads: u32,
}

/// Request submitted to the background decode worker.
#[derive(Debug, Clone)]
pub struct DecodeRequest {
    pub photo_id: String,
    pub source_path: PathBuf,
    pub content_hash: String,
    pub tier: ImageTier,
    pub priority: DecodePriority,
    pub batch_tag: Option<String>,
}

#[derive(Debug, Clone)]
struct QueuedJob {
    job_id: u64,
    seq: u64,
    priority: DecodePriority,
    photo_id: String,
    source_path: PathBuf,
    content_hash: String,
    tier: ImageTier,
    batch_tag: Option<String>,
    cancel_flag: Arc<AtomicBool>,
}

impl PartialEq for QueuedJob {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq && self.job_id == other.job_id
    }
}

impl Eq for QueuedJob {}

impl PartialOrd for QueuedJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedJob {
    fn cmp(&self, other: &Self) -> Ordering {
        // Higher priority first; within same priority, lower sequence number (FIFO) first.
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

#[derive(Debug)]
struct ActiveJobMeta {
    photo_id: String,
    tier: ImageTier,
    batch_tag: Option<String>,
    cancel_flag: Arc<AtomicBool>,
    in_flight: bool,
    emitted_cancel: bool,
}

#[derive(Debug)]
struct QueueState {
    next_job_id: u64,
    next_seq: u64,
    heap: BinaryHeap<QueuedJob>,
    active: HashMap<u64, ActiveJobMeta>,
    events: VecDeque<DecodeEvent>,
    finished_by_id: HashMap<u64, DecodeEvent>,
    completed_total: u64,
    cancelled_total: u64,
    failed_total: u64,
    shutdown: bool,
    started_threads: usize,
}

struct SharedWorker {
    state: Mutex<QueueState>,
    work_cv: Condvar,
    done_cv: Condvar,
    cache: Arc<ImageCache>,
    decoder: Arc<dyn ImageDecoder>,
}

/// Prioritized, cancellable background decode worker pool for thumbnails and proxies.
pub struct DecodeWorker {
    shared: Arc<SharedWorker>,
    desired_threads: usize,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for DecodeWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodeWorker")
            .field("desired_threads", &self.desired_threads)
            .field("stats", &self.stats())
            .finish()
    }
}

impl DecodeWorker {
    /// Creates a new decode worker backed by `cache` and `DefaultImageDecoder`.
    /// Worker threads are spawned lazily upon the first submitted job.
    pub fn new(cache: Arc<ImageCache>) -> Self {
        let default_threads = thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(2, 4))
            .unwrap_or(2);
        Self::with_decoder_and_threads(cache, Arc::new(DefaultImageDecoder::new()), default_threads)
    }

    /// Creates a decode worker with a custom decoder implementation and explicit thread count.
    pub fn with_decoder_and_threads(
        cache: Arc<ImageCache>,
        decoder: Arc<dyn ImageDecoder>,
        worker_threads: usize,
    ) -> Self {
        let desired_threads = worker_threads.max(1);
        let shared = Arc::new(SharedWorker {
            state: Mutex::new(QueueState {
                next_job_id: 1,
                next_seq: 1,
                heap: BinaryHeap::new(),
                active: HashMap::new(),
                events: VecDeque::new(),
                finished_by_id: HashMap::new(),
                completed_total: 0,
                cancelled_total: 0,
                failed_total: 0,
                shutdown: false,
                started_threads: 0,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
            cache,
            decoder,
        });

        Self {
            shared,
            desired_threads,
            threads: Mutex::new(Vec::new()),
        }
    }

    fn ensure_started(&self) {
        let mut handles = self.threads.lock().expect("worker threads mutex poisoned");
        if !handles.is_empty() {
            return;
        }
        {
            let mut st = self.shared.state.lock().expect("worker state poisoned");
            if st.shutdown {
                return;
            }
            st.started_threads = self.desired_threads;
        }
        for idx in 0..self.desired_threads {
            let shared = Arc::clone(&self.shared);
            let name = format!("photo-decode-{idx}");
            let handle = thread::Builder::new()
                .name(name.clone())
                .spawn(move || worker_loop(shared, name))
                .expect("failed to spawn decode worker thread");
            handles.push(handle);
        }
    }

    /// Enqueues a single background decode job and returns its unique `job_id`.
    pub fn enqueue(&self, request: DecodeRequest) -> u64 {
        self.ensure_started();
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        let job_id = push_job_locked(&mut st, request);
        self.shared.work_cv.notify_one();
        job_id
    }

    /// Enqueues a batch of decode jobs atomically so priorities take effect before workers wake.
    pub fn enqueue_batch(&self, requests: Vec<DecodeRequest>) -> Vec<u64> {
        if requests.is_empty() {
            return Vec::new();
        }
        self.ensure_started();
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        let mut ids = Vec::with_capacity(requests.len());
        for req in requests {
            ids.push(push_job_locked(&mut st, req));
        }
        self.shared.work_cv.notify_all();
        ids
    }

    /// Cancels a single queued or in-flight decode job. Returns `true` if the job was active.
    pub fn cancel_job(&self, job_id: u64) -> bool {
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        let cancelled = cancel_job_locked(&mut st, job_id);
        if cancelled {
            self.shared.done_cv.notify_all();
        }
        cancelled
    }

    /// Cancels all queued and in-flight jobs matching `batch_tag`. Returns the number cancelled.
    pub fn cancel_batch(&self, batch_tag: &str) -> usize {
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        let matching_ids: Vec<u64> = st
            .active
            .iter()
            .filter(|(_, meta)| meta.batch_tag.as_deref() == Some(batch_tag))
            .map(|(&id, _)| id)
            .collect();
        let mut count = 0usize;
        for id in matching_ids {
            if cancel_job_locked(&mut st, id) {
                count += 1;
            }
        }
        if count > 0 {
            self.shared.done_cv.notify_all();
        }
        count
    }

    /// Cancels all queued and in-flight jobs across every batch. Returns the number cancelled.
    pub fn cancel_all(&self) -> usize {
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        let all_ids: Vec<u64> = st.active.keys().copied().collect();
        let mut count = 0usize;
        for id in all_ids {
            if cancel_job_locked(&mut st, id) {
                count += 1;
            }
        }
        if count > 0 {
            self.shared.done_cv.notify_all();
        }
        count
    }

    /// Updates the priority of a queued (not yet running) job.
    pub fn reprioritize_job(&self, job_id: u64, new_priority: DecodePriority) -> bool {
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        let is_queued = st
            .active
            .get(&job_id)
            .is_some_and(|meta| !meta.in_flight && !meta.cancel_flag.load(AtomicOrdering::Relaxed));
        if !is_queued {
            return false;
        }
        let mut drained: Vec<QueuedJob> = st.heap.drain().collect();
        let mut updated = false;
        for job in &mut drained {
            if job.job_id == job_id {
                job.priority = new_priority;
                updated = true;
            }
        }
        for job in drained {
            st.heap.push(job);
        }
        if updated {
            self.shared.work_cv.notify_one();
        }
        updated
    }

    /// Drains all newly completed/cancelled/failed decode events in completion order.
    pub fn drain_events(&self) -> Vec<DecodeEvent> {
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        st.events.drain(..).collect()
    }

    /// Blocks until a specific `job_id` finishes (or `timeout` elapses), returning its event.
    pub fn wait_for_job(&self, job_id: u64, timeout: Duration) -> Option<DecodeEvent> {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        loop {
            if let Some(ev) = st.finished_by_id.remove(&job_id) {
                return Some(ev);
            }
            if !st.active.contains_key(&job_id) {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, wait_res) = self
                .shared
                .done_cv
                .wait_timeout(st, deadline - now)
                .expect("worker condvar poisoned");
            st = guard;
            if wait_res.timed_out() {
                return st.finished_by_id.remove(&job_id);
            }
        }
    }

    /// Blocks until all queued and in-flight jobs finish (or `timeout` elapses).
    /// Returns `true` if idle before timeout.
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.state.lock().expect("worker state poisoned");
        loop {
            if st.active.is_empty() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, wait_res) = self
                .shared
                .done_cv
                .wait_timeout(st, deadline - now)
                .expect("worker condvar poisoned");
            st = guard;
            if wait_res.timed_out() {
                return st.active.is_empty();
            }
        }
    }

    /// Returns a snapshot of current queue depths and cumulative counts.
    pub fn stats(&self) -> DecodeQueueStats {
        let st = self.shared.state.lock().expect("worker state poisoned");
        let in_flight = st.active.values().filter(|m| m.in_flight).count() as u32;
        let queued = (st.active.len() as u32).saturating_sub(in_flight);
        DecodeQueueStats {
            queued,
            in_flight,
            completed_total: st.completed_total,
            cancelled_total: st.cancelled_total,
            failed_total: st.failed_total,
            pending_events: st.events.len() as u32,
            worker_threads: st.started_threads as u32,
        }
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        {
            let mut st = self.shared.state.lock().expect("worker state poisoned");
            st.shutdown = true;
            for meta in st.active.values() {
                meta.cancel_flag.store(true, AtomicOrdering::Relaxed);
            }
            st.heap.clear();
            self.shared.work_cv.notify_all();
            self.shared.done_cv.notify_all();
        }
        let mut handles = self.threads.lock().expect("worker threads mutex poisoned");
        for handle in handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn push_job_locked(st: &mut QueueState, request: DecodeRequest) -> u64 {
    let job_id = st.next_job_id;
    st.next_job_id += 1;
    let seq = st.next_seq;
    st.next_seq += 1;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    st.active.insert(
        job_id,
        ActiveJobMeta {
            photo_id: request.photo_id.clone(),
            tier: request.tier,
            batch_tag: request.batch_tag.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
            in_flight: false,
            emitted_cancel: false,
        },
    );

    st.heap.push(QueuedJob {
        job_id,
        seq,
        priority: request.priority,
        photo_id: request.photo_id,
        source_path: request.source_path,
        content_hash: request.content_hash,
        tier: request.tier,
        batch_tag: request.batch_tag,
        cancel_flag,
    });

    job_id
}

fn cancel_job_locked(st: &mut QueueState, job_id: u64) -> bool {
    let Some(meta) = st.active.get_mut(&job_id) else {
        return false;
    };
    meta.cancel_flag.store(true, AtomicOrdering::Relaxed);

    // If the job hasn't been picked up by a worker yet, remove it from `active` and emit
    // its Cancelled event immediately so callers don't wait behind running jobs.
    if !meta.in_flight {
        if let Some(removed) = st.active.remove(&job_id) {
            record_event_locked(
                st,
                DecodeEvent {
                    job_id,
                    photo_id: removed.photo_id,
                    tier: removed.tier,
                    batch_tag: removed.batch_tag,
                    status: DecodeJobStatus::Cancelled,
                    worker_thread: "cancelled-in-queue".to_string(),
                },
            );
        }
    }
    true
}

fn record_event_locked(st: &mut QueueState, event: DecodeEvent) {
    match &event.status {
        DecodeJobStatus::Completed(_) => st.completed_total += 1,
        DecodeJobStatus::Cancelled => st.cancelled_total += 1,
        DecodeJobStatus::Failed(_) => st.failed_total += 1,
    }
    // Keep finished_by_id bounded so long-running sessions don't leak memory when callers
    // only use `drain_events` instead of `wait_for_job`.
    if st.finished_by_id.len() > 2048 {
        st.finished_by_id.clear();
    }
    st.finished_by_id.insert(event.job_id, event.clone());
    st.events.push_back(event);
}

fn worker_loop(shared: Arc<SharedWorker>, thread_name: String) {
    loop {
        let job = {
            let mut st = shared.state.lock().expect("worker state poisoned");
            loop {
                if st.shutdown {
                    return;
                }
                if let Some(candidate) = st.heap.pop() {
                    // Skip jobs that were already cancelled while queued.
                    if let Some(meta) = st.active.get_mut(&candidate.job_id) {
                        if meta.cancel_flag.load(AtomicOrdering::Relaxed) {
                            let removed = st.active.remove(&candidate.job_id).unwrap();
                            if !removed.emitted_cancel {
                                record_event_locked(
                                    &mut st,
                                    DecodeEvent {
                                        job_id: candidate.job_id,
                                        photo_id: removed.photo_id,
                                        tier: removed.tier,
                                        batch_tag: removed.batch_tag,
                                        status: DecodeJobStatus::Cancelled,
                                        worker_thread: thread_name.clone(),
                                    },
                                );
                                shared.done_cv.notify_all();
                            }
                            continue;
                        }
                        meta.in_flight = true;
                        break candidate;
                    }
                    // Already removed on cancellation; skip.
                    continue;
                }
                st = shared.work_cv.wait(st).expect("worker condvar poisoned");
            }
        };

        let status = execute_decode_job(&shared, &job);

        {
            let mut st = shared.state.lock().expect("worker state poisoned");
            st.active.remove(&job.job_id);
            record_event_locked(
                &mut st,
                DecodeEvent {
                    job_id: job.job_id,
                    photo_id: job.photo_id,
                    tier: job.tier,
                    batch_tag: job.batch_tag,
                    status,
                    worker_thread: thread_name.clone(),
                },
            );
            shared.done_cv.notify_all();
        }
    }
}

fn execute_decode_job(shared: &SharedWorker, job: &QueuedJob) -> DecodeJobStatus {
    if job.cancel_flag.load(AtomicOrdering::Relaxed) {
        return DecodeJobStatus::Cancelled;
    }

    let cache_key = shared.cache.key_for(&job.content_hash, job.tier);

    // Fast path: already cached in memory or on disk.
    if let Some(info) = shared.cache.lookup_info(&cache_key) {
        return DecodeJobStatus::Completed(info);
    }

    if job.cancel_flag.load(AtomicOrdering::Relaxed) {
        return DecodeJobStatus::Cancelled;
    }

    let options = shared
        .cache
        .config()
        .decode_options_for(job.tier, PixelFormat::Rgba8);

    match shared
        .decoder
        .decode_file_cancellable(&job.source_path, &options, Some(&job.cancel_flag))
    {
        Ok(decoded) => {
            if job.cancel_flag.load(AtomicOrdering::Relaxed) {
                return DecodeJobStatus::Cancelled;
            }
            match shared.cache.put(cache_key, Arc::new(decoded)) {
                Ok(info) => DecodeJobStatus::Completed(info),
                Err(err) => DecodeJobStatus::Failed(err.to_string()),
            }
        }
        Err(CoreError::Cancelled) => DecodeJobStatus::Cancelled,
        Err(err) => DecodeJobStatus::Failed(err.to_string()),
    }
}
