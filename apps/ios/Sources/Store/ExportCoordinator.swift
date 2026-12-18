import Foundation
import Photos

/// Exports photos straight into the Photos library.
///
/// - `photo-core`'s background `ExportEngine` renders each JPEG (edits, IPTC caption/byline,
///   camera EXIF) into a private temporary folder; the coordinator polls the job summary off the
///   main thread.
/// - Each finished JPEG is moved into the Photos library as soon as it's rendered (add-only
///   access), then recorded with `mark_photos_exported` so Review can badge it as exported until
///   its edits or caption change.
/// - One job at a time per project; progress and results are published on the main queue.
@MainActor
final class ExportCoordinator {
    static let jobsDidChange = Notification.Name("ExportCoordinator.jobsDidChange")
    static let jobUserInfoKey = "job"

    struct Job: Equatable {
        let id: UInt64
        let projectId: String
        let total: Int
        /// Photos whose JPEG reached the Photos library.
        var saved = 0
        var failed = 0
        /// Photos with a final outcome (saved, failed or cancelled).
        var processed = 0
        var isFinished = false
        var wasCancelled = false
        var firstFailure: String?

        var fraction: Float { total == 0 ? 1 : Float(processed) / Float(total) }

        var progressText: String {
            total == 1 ? "Exporting to Photos…" : "Exporting \(min(processed + 1, total)) of \(total) to Photos…"
        }

        var resultText: String {
            if saved == 0, failed > 0 {
                return total == 1 ? "Export failed: \(firstFailure ?? "unknown error")" : "Export failed for \(failed) of \(total) photos"
            }
            var parts = [saved == 1 ? "Saved 1 photo to Photos" : "Saved \(saved) photos to Photos"]
            if failed > 0 { parts.append("\(failed) failed") }
            if wasCancelled { parts.append("cancelled") }
            return parts.joined(separator: " · ")
        }
    }

    enum ExportError: LocalizedError {
        case photosAccessDenied
        case alreadyExporting

        var errorDescription: String? {
            switch self {
            case .photosAccessDenied:
                return "Allow Photo-editor to add photos in Settings › Privacy & Security › Photos."
            case .alreadyExporting:
                return "An export is already running for this project."
            }
        }
    }

    private unowned let store: PhotoStore
    private let pollQueue = DispatchQueue(label: "org.photoeditor.export-poll", qos: .utility)
    private static let presetDefaultsKey = "ExportCoordinator.presetId"

    /// Jobs started this session (finished ones are kept for result summaries).
    private(set) var jobs: [UInt64: Job] = [:]

    init(store: PhotoStore) {
        self.store = store
    }

    func activeJob(forProject projectId: String) -> Job? {
        jobs.values.filter { !$0.isFinished && $0.projectId == projectId }.max { $0.id < $1.id }
    }

    // MARK: Presets

    /// The preset exports use: the last one picked, else the first newsroom preset.
    var preferredPreset: ExportPresetDto? {
        let presets = store.effectiveExportPresets()
        let stored = UserDefaults.standard.string(forKey: Self.presetDefaultsKey)
        return presets.first { $0.id == stored } ?? presets.first
    }

    func setPreferredPreset(id: String) {
        UserDefaults.standard.set(id, forKey: Self.presetDefaultsKey)
    }

    // MARK: Export

    /// Renders `photoIds` with `presetId` and saves each JPEG to the Photos library. Returns the
    /// finished job (also posted through `jobsDidChange`).
    @discardableResult
    func exportToPhotos(photoIds: [String], presetId: String) async throws -> Job {
        guard let projectId = store.activeProject()?.id else { throw PhotoStore.StoreError.unavailable(nil) }
        guard activeJob(forProject: projectId) == nil else { throw ExportError.alreadyExporting }
        try await Self.requestAddAccess()

        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("Export", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        let jobId = try await store.run {
            try $0.startExport(photoIds: photoIds, presetId: presetId, destinationDir: directory.path, collisionPolicy: .uniquify, maxParallel: 0)
        }
        var job = Job(id: jobId, projectId: projectId, total: Set(photoIds).count)
        publish(job)

        var handled = Set<UInt32>()
        while true {
            guard let summary = try await summary(jobId: jobId) else { break }
            var exported: [String] = []
            for result in summary.results where !handled.contains(result.index) {
                handled.insert(result.index)
                switch result.status {
                case .completed(let file):
                    if jobs[jobId]?.wasCancelled == true {
                        job.processed += 1
                        continue
                    }
                    do {
                        try await Self.saveToPhotos(fileURL: URL(fileURLWithPath: file.outputPath), fileName: file.fileName)
                        exported.append(result.photoId)
                        job.saved += 1
                    } catch {
                        job.failed += 1
                        job.firstFailure = job.firstFailure ?? error.localizedDescription
                    }
                case .skipped:
                    // A fresh temporary folder never collides; nothing reached Photos.
                    job.failed += 1
                case .failed(let reason):
                    job.failed += 1
                    job.firstFailure = job.firstFailure ?? reason
                case .cancelled:
                    break
                }
                job.processed += 1
                job.wasCancelled = jobs[jobId]?.wasCancelled ?? job.wasCancelled
                publish(job)
            }
            if !exported.isEmpty {
                try? store.markPhotosExported(photoIds: exported)
            }
            if summary.isFinished, handled.count == summary.results.count {
                job.wasCancelled = job.wasCancelled || summary.wasCancelled
                break
            }
            try? await Task.sleep(for: .milliseconds(120))
        }
        job.processed = job.total
        job.isFinished = true
        job.wasCancelled = job.wasCancelled || jobs[jobId]?.wasCancelled == true
        publish(job)
        return job
    }

    /// Stops rendering; photos already in the Photos library stay there.
    func cancel(jobId: UInt64) {
        guard var job = jobs[jobId], !job.isFinished else { return }
        job.wasCancelled = true
        jobs[jobId] = job
        _ = try? store.requireController().cancelExport(jobId: jobId)
    }

    // MARK: Helpers

    private func publish(_ job: Job) {
        var job = job
        job.wasCancelled = job.wasCancelled || jobs[job.id]?.wasCancelled == true
        jobs[job.id] = job
        NotificationCenter.default.post(name: Self.jobsDidChange, object: self, userInfo: [Self.jobUserInfoKey: job])
    }

    private func summary(jobId: UInt64) async throws -> ExportJobSummaryDto? {
        let controller = try store.requireController()
        return try await withCheckedThrowingContinuation { continuation in
            pollQueue.async {
                continuation.resume(with: Result { try controller.exportJobSummary(jobId: jobId) })
            }
        }
    }

    private static func requestAddAccess() async throws {
        let status = await PHPhotoLibrary.requestAuthorization(for: .addOnly)
        guard status == .authorized || status == .limited else { throw ExportError.photosAccessDenied }
    }

    private static func saveToPhotos(fileURL: URL, fileName: String) async throws {
        try await PHPhotoLibrary.shared().performChanges {
            let options = PHAssetResourceCreationOptions()
            options.originalFilename = fileName
            options.shouldMoveFile = true
            PHAssetCreationRequest.forAsset().addResource(with: .photo, fileURL: fileURL, options: options)
        }
    }
}
