import Foundation
import PhotosUI

/// Drives `photo-core`'s background `ImportEngine` for the iOS shell.
///
/// - Source photos are always **copied** into the project (`CopyToProject`): memory cards get
///   ejected and Photos-library exports are temporary, so the project never depends on them.
///   Sources are only ever read, never modified.
/// - Holds a `SecurityScopedAccess` token for every card/drive/Files URL until the job finishes,
///   so imports keep running after the Import screen is dismissed.
/// - Polls `drain_import_events` off the main thread and publishes progress on the main queue.
final class ImportCoordinator {
    static let jobsDidChange = Notification.Name("ImportCoordinator.jobsDidChange")
    static let jobDidFinish = Notification.Name("ImportCoordinator.jobDidFinish")
    static let jobUserInfoKey = "job"

    struct Job: Equatable {
        let id: UInt64
        let projectId: String
        var total: UInt32
        var processed: UInt32 = 0
        var imported: UInt32 = 0
        var skippedDuplicates: UInt32 = 0
        var skippedUnsupported: UInt32 = 0
        var failed: UInt32 = 0
        var isFinished = false
        var wasCancelled = false
        var failures: [ImportFailureDto] = []
        /// Photos copied so far (not yet committed to the catalog until the job finishes), so the
        /// project grid can show them immediately.
        var importedPhotos: [PhotoItemDto] = []

        var fraction: Float { total == 0 ? 1 : Float(processed) / Float(total) }

        var progressText: String {
            isFinished ? resultText : "Importing \(min(processed + 1, total)) of \(total)…"
        }

        var resultText: String {
            var parts = ["Imported \(imported) \(imported == 1 ? "photo" : "photos")"]
            if skippedDuplicates > 0 { parts.append("\(skippedDuplicates) already in project") }
            if skippedUnsupported > 0 { parts.append("\(skippedUnsupported) unsupported") }
            if failed > 0 { parts.append("\(failed) failed") }
            if wasCancelled { parts.append("cancelled") }
            return parts.joined(separator: " · ")
        }
    }

    private struct Resources {
        var accessTokens: [SecurityScopedAccess]
        var cleanupURLs: [URL]
    }

    private unowned let store: PhotoStore
    private let pollQueue = DispatchQueue(label: "org.photoeditor.import-poll", qos: .utility)
    private var pollTimer: Timer?
    private var isPolling = false
    private var resources: [UInt64: Resources] = [:]

    /// All jobs started this session (finished ones are kept for result summaries). Main-thread only.
    private(set) var jobs: [UInt64: Job] = [:]

    /// Photos-library exports being staged before their import job starts, keyed by project id.
    private(set) var preparing: [String: (done: Int, total: Int)] = [:]

    init(store: PhotoStore) {
        self.store = store
    }

    var activeJobs: [Job] {
        jobs.values.filter { !$0.isFinished }.sorted { $0.id < $1.id }
    }

    func activeJob(forProject projectId: String) -> Job? {
        activeJobs.last { $0.projectId == projectId }
    }

    /// Photos copied by still-running jobs for `projectId`, in import order.
    func pendingPhotos(forProject projectId: String) -> [PhotoItemDto] {
        activeJobs.filter { $0.projectId == projectId }.flatMap(\.importedPhotos)
    }

    /// Stages Photos-library picks to temporary files, then copy-imports them into the active
    /// project. Runs independently of the Import screen, which can close immediately.
    func importFromPhotoLibrary(_ results: [PHPickerResult], projectId: String, stager: PhotoLibraryStager = PhotoLibraryStager()) {
        dispatchPrecondition(condition: .onQueue(.main))
        guard !results.isEmpty else { return }
        preparing[projectId] = (0, results.count)
        NotificationCenter.default.post(name: Self.jobsDidChange, object: self)
        Task { @MainActor [weak self] in
            let staged = await stager.stage(results) { done, total in
                self?.preparing[projectId] = (done, total)
                NotificationCenter.default.post(name: Self.jobsDidChange, object: self)
            }
            guard let self else {
                try? FileManager.default.removeItem(at: staged.stagingDirectory)
                return
            }
            self.preparing[projectId] = nil
            do {
                guard !staged.files.isEmpty else { throw PhotoLibraryStager.StagingError.noImageRepresentation }
                try self.startImport(paths: staged.files.map(\.path), cleanupURLs: [staged.stagingDirectory])
            } catch {
                try? FileManager.default.removeItem(at: staged.stagingDirectory)
                var failed = Job(id: 0, projectId: projectId, total: UInt32(results.count))
                failed.isFinished = true
                failed.failed = UInt32(results.count)
                NotificationCenter.default.post(name: Self.jobsDidChange, object: self)
                NotificationCenter.default.post(name: Self.jobDidFinish, object: self, userInfo: [Self.jobUserInfoKey: failed])
            }
        }
    }

    /// Starts a background copy-import into the active project.
    ///
    /// - Parameters:
    ///   - paths: Absolute file paths to import (readable while `access` tokens are held).
    ///   - access: Security-scoped grants kept alive until the job finishes.
    ///   - cleanupURLs: Temporary staging files/folders deleted after the job (Photos library).
    @discardableResult
    func startImport(paths: [String], access: [SecurityScopedAccess] = [], cleanupURLs: [URL] = []) throws -> Job {
        dispatchPrecondition(condition: .onQueue(.main))
        let controller = try store.requireController()
        guard let projectId = try controller.activeProjectId() else {
            throw PhotoFfiError.NoActiveProject
        }
        let jobId = try controller.startImportPhotos(paths: paths, mode: .copyToProject)
        let job = Job(id: jobId, projectId: projectId, total: UInt32(paths.count))
        jobs[jobId] = job
        resources[jobId] = Resources(accessTokens: access, cleanupURLs: cleanupURLs)
        startPolling()
        NotificationCenter.default.post(name: Self.jobsDidChange, object: self)
        return job
    }

    func cancel(jobId: UInt64) {
        guard let controller = try? store.requireController() else { return }
        pollQueue.async { _ = try? controller.cancelImport(jobId: jobId) }
    }

    // MARK: - Polling

    private func startPolling() {
        guard pollTimer == nil else { return }
        let timer = Timer(timeInterval: 0.15, repeats: true) { [weak self] _ in self?.poll() }
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    private func stopPollingIfIdle() {
        guard activeJobs.isEmpty else { return }
        pollTimer?.invalidate()
        pollTimer = nil
    }

    private func poll() {
        guard !isPolling, let controller = try? store.requireController() else { return }
        isPolling = true
        pollQueue.async { [weak self] in
            let events = (try? controller.drainImportEvents()) ?? []
            // Fetch authoritative summaries for finished jobs off the main thread.
            var summaries: [UInt64: ImportJobSummaryDto] = [:]
            for event in events {
                if case .jobFinished = event.kind, let summary = try? controller.importJobSummary(jobId: event.jobId) {
                    summaries[event.jobId] = summary
                }
            }
            if !summaries.isEmpty {
                try? controller.flushPersistence()
            }
            DispatchQueue.main.async {
                self?.apply(events: events, summaries: summaries)
            }
        }
    }

    private func apply(events: [ImportEventDto], summaries: [UInt64: ImportJobSummaryDto]) {
        isPolling = false
        guard !events.isEmpty else { return }
        var finished: [Job] = []
        for event in events {
            guard var job = jobs[event.jobId] else { continue }
            job.total = event.total
            job.processed = event.processed
            switch event.kind {
            case .jobStarted:
                break
            case .photoProcessed(_, let outcome):
                switch outcome {
                case .imported(let photo):
                    job.imported += 1
                    job.importedPhotos.append(photo)
                case .skippedDuplicate: job.skippedDuplicates += 1
                case .skippedUnsupported: job.skippedUnsupported += 1
                case .failed(let path, let reason):
                    job.failed += 1
                    job.failures.append(ImportFailureDto(path: path, reason: reason))
                case .cancelled: break
                }
            case .jobFinished(let wasCancelled):
                job.isFinished = true
                job.wasCancelled = wasCancelled
                if let summary = summaries[event.jobId] {
                    job.imported = summary.imported
                    job.skippedDuplicates = summary.skippedDuplicates
                    job.skippedUnsupported = summary.skippedUnsupported
                    job.failed = summary.failed
                    job.failures = summary.report.failed
                }
                finished.append(job)
            }
            jobs[event.jobId] = job
        }

        NotificationCenter.default.post(name: Self.jobsDidChange, object: self)
        for job in finished {
            releaseResources(for: job.id)
            NotificationCenter.default.post(name: Self.jobDidFinish, object: self, userInfo: [Self.jobUserInfoKey: job])
        }
        if !finished.isEmpty {
            store.notifyProjectsChanged()
        }
        stopPollingIfIdle()
    }

    private func releaseResources(for jobId: UInt64) {
        guard let resources = resources.removeValue(forKey: jobId) else { return }
        resources.accessTokens.forEach { $0.end() }
        let cleanup = resources.cleanupURLs
        guard !cleanup.isEmpty else { return }
        pollQueue.async {
            cleanup.forEach { try? FileManager.default.removeItem(at: $0) }
        }
    }
}
