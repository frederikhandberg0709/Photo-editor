# Concurrency, FFI Hardening & Error Propagation (`photo-core` + `photo-ffi`)

This document describes the locking architecture, background job queues, persistence durability model, typed error taxonomy, and CI verification checks introduced in **Milestone 8**.

---

## 1. Fine-Grained Locking & Lock-Free I/O Architecture

`PhotoController` (`crates/photo-ffi`) enforces strict separation between interactive main-thread UI state and background I/O/CPU workloads:

```text
PhotoController (UniFFI Object)
├── inner: Arc<RwLock<AppController>>       # Shared reads; microsecond in-memory writes
├── cache: Arc<ImageCache>                  # Lock-free w.r.t. controller
├── detection_cache: Arc<DetectionCache>    # Lock-free w.r.t. controller
├── decode_worker: Arc<DecodeWorker>        # Prioritized thumbnail/proxy pool
├── export_engine: Arc<ExportEngine>        # Multi-threaded batch JPEG+IPTC exporter
├── import_engine: Arc<ImportEngine>        # Background EXIF/hash/copy photo importer
└── package_engine: Arc<PackageEngine>      # Background .photoproject / .zip packager
```

### Lock Rules
1. **Concurrent Readers:** All read-only FFI methods (`revisions`, `list_photos`, `list_tabs`, `get_edit_graph`, `get_before_after_snapshot`, `history_state`, `projected_detections`, etc.) take `RwLock::read()`, allowing parallel UI reads without contention.
2. **Zero Controller Lock for Background Queues & Cache:** Cache stats/config/eviction (`cache_stats`, `clear_memory_cache`, `clear_disk_cache`) and all job controls (`cancel_*`, `drain_*_events`, `*_job_summary`, `wait_for_*_job`, `reprioritize_decode_job`) operate directly on their `Arc` subsystem handles without ever acquiring `inner`.
3. **Heavy I/O Always Runs Outside Locks:**
   - **Photo import (`import_photos`, `start_import_photos`):** Snapshots `ImportPreparation` under a brief `read()`, executes EXIF inspection, SHA-256 hashing, and managed-copy writes lock-free via `stage_photo_imports`, then commits under a brief `write()` lock.
   - **Portable packages (`export_project_package`, `import_project_package`, `start_*_project_package`):** Snapshots inputs under `read()`, streams/verifies/zips completely lock-free, and registers imported projects under a brief `write()` lock.
   - **Asset import (`import_project_asset`):** Reads, decodes, hashes, and copies overlay PNG/JPEG/TIFF files completely outside controller locks.
   - **Missing-file checks (`refresh_missing_status`):** Stats all catalog paths outside controller locks and acquires `write()` only if status changed.
   - **Decode, Render, Export, AI Detection:** Resolve lightweight inputs under `read()`, execute pixel decoding, compositing, JPEG encoding, and ML inference completely lock-free.
4. **Acyclic Lock Ordering (Deadlock-Free):**
   - `PhotoController` never waits on a background engine while holding `inner`.
   - Background commit hooks hold `Weak<RwLock<AppController>>` and never hold engine mutexes when calling `inner.write()`.
   - `PhotoController::drop` cancels all background engines and flushes pending durability syncs cleanly.

---

## 2. Sub-2 ms Interactive Persistence & Durability

Interactive edit mutations (`update_light_and_color`, `add_blur_region`, `undo`, `redo`, `open_tab`, `activate_tab`, etc.) must stay `< 2 ms` even while a 50-photo batch JPEG export saturates CPU and disk:

- **O(1) Catalog Lookup:** `AppController` maintains a `photo_index_by_id: HashMap<String, usize>` index so lookups on 1,000+ photo projects are constant time.
- **Coalesced Gesture Edits:** `update_gesture` mutates state purely in memory (`persist = false`); disk persistence happens once on `commit_gesture`.
- **Fast Atomic Manifest Writes + Background `DurabilityFlusher`:**
  - `ProjectStore::save_manifest` writes compact UTF-8 JSON to a sibling `.tmp` file and atomically `rename`s it into `manifest.json` on the caller thread, ensuring immediate visibility to all readers and immediate propagation of `DiskFull` / `PermissionDenied` errors without stalling on `fsync`.
  - A coalescing background thread (`photo-durability-sync`) asynchronously calls `sync_data()` on modified paths, deduplicating rapid bursts of edits.
  - Redundant `projects_index.json` writes are elided when the active project is already top-ranked with an unchanged `ProjectSummary`, and flushed on `close_project()`, `flush_persistence()`, or `Drop`.

---

## 3. Typed Error Propagation (`CoreError` -> `PhotoFfiError`)

Every failure crosses UniFFI as an actionable, strongly-typed `PhotoFfiError` variant:

| `CoreError` | `PhotoFfiError` | User-Facing Condition |
| --- | --- | --- |
| `MissingSourceFile { path }` | `MissingSourceFile { path }` | Referenced RAW/JPEG source file is offline or deleted |
| `MissingOverlayAsset { path }` | `MissingOverlayAsset { path }` | Placed PNG/JPEG logo overlay asset is missing |
| `UnsupportedRaw(detail)` | `UnsupportedRaw { detail }` | Valid camera RAW container whose model/compression is unsupported |
| `DiskFull(detail)` | `DiskFull { detail }` | `StorageFull` / `ENOSPC` / `EDQUOT` / Windows disk-full I/O error |
| `PermissionDenied(detail)` | `PermissionDenied { detail }` | OS filesystem permission error (e.g. read-only volume/sandbox) |
| `InvalidPreset(detail)` | `InvalidPreset { detail }` | Invalid export preset bounds or illegal built-in preset operation |
| `InvalidPackage(detail)` | `CorruptPackage { detail }` | Malformed/truncated `.photoproject` bundle, path traversal, or symlink |
| `IntegrityError(detail)` | `IntegrityError { detail }` | SHA-256 checksum or byte-length mismatch during bundle verification |
| `Decode(detail)` | `Decode { detail }` | Corrupt/truncated image stream or zero-byte media file |
| `UnsupportedSchemaVersion` | `UnsupportedSchemaVersion` | Project or edit graph created by a newer incompatible schema version |
| `NoActiveProject` | `NoActiveProject` | Operation requires an open project |
| `NotFound(detail)` | `NotFound { detail }` | Unknown project, photo, tab, layer, preset, or detection ID |
| `InvalidArgument(detail)` | `InvalidArgument { detail }` | Caller passed invalid parameters |
| `Serialization(detail)` | `Serialization { detail }` | Corrupt project manifest or JSON payload |
| `Cancelled` | `Cancelled` | Background or cancellable operation was cancelled |
| `Io(err)` | `Io { detail }` | Other OS I/O error |
| *(FFI poison guard)* | `Internal { detail }` | Internal synchronization failure |

---

## 4. Corrupt-File Resilience

- All third-party image decoders (`zune-jpeg`, `rawler`, `image`) are wrapped in `std::panic::catch_unwind` so malformed/fuzzed media files never panic across FFI.
- JPEG header decoding enforces a `32,768 × 32,768` dimension ceiling to prevent crafted SOF0 dimension-bomb OOMs.
- EXIF/TIFF/IPTC/XMP/ICC parsers enforce checked arithmetic, cycle detection on IFD chains, and segment/entry caps.
- `crates/photo-core/tests/milestone8.rs` includes deterministic seeded fuzzing (250 mutated inputs across JPEG, TIFF/RAW, PNG, IPTC/IIM, IRB, XMP, and ZIP) plus zero-byte, truncated, and missing-asset fixtures asserting zero panics.

---

## 5. Reproducible CI & FFI Binding Drift Verification

- `./scripts/check-ffi-drift.sh` builds `photo-ffi`, regenerates Swift (`PhotoFFI.swift`) and Kotlin (`photo_ffi.kt`) bindings via `uniffi-bindgen`, and diffs them against the checked-in generated files.
- `./scripts/ci.sh` runs `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `./scripts/check-ffi-drift.sh` (automatically including `apps/desktop` when Qt 6 is installed).
- `.github/workflows/ci.yml` runs the backend test and lint matrix across `ubuntu-latest`, `macos-latest`, and `windows-latest`, plus an `ios-simulator` job building `PhotoFFI.xcframework` and running `xcodebuild test`.
