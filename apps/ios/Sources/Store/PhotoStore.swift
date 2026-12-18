import Foundation

/// Single app-level owner of the Rust `PhotoController` over UniFFI.
///
/// FFI dispatch policy:
/// - Fast metadata reads and interactive state mutations (project list, rename, counts) may run
///   synchronously on the main actor; `photo-core` holds its lock only for microseconds.
/// - Heavy I/O (folder scans, package export/import, RAW/JPEG thumbnail generation) runs on
///   `ffiQueue` or `thumbnailQueue` via `run(_:)` / `runThumbnail(_:)`.
/// - Background photo imports run inside `photo-core`'s `ImportEngine`; see `ImportCoordinator`.
final class PhotoStore {
    static let shared: PhotoStore = {
        let dataDir = PhotoStore.defaultDataDirectory()
        return PhotoStore(dataDirectory: dataDir)
    }()

    /// Posted on the main queue whenever the project list or a project's catalog changed.
    static let projectsDidChange = Notification.Name("PhotoStore.projectsDidChange")

    let dataDirectory: URL
    let ffiQueue = DispatchQueue(label: "org.photoeditor.ffi", qos: .userInitiated)
    /// Concurrent, width-limited queue for thumbnail decoding so the grid never waits on exports.
    let thumbnailQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "org.photoeditor.thumbnails"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 3
        return queue
    }()

    private let controller: PhotoController?
    let initializationError: Error?

    let bookmarks: BookmarkManager
    private(set) lazy var imports = ImportCoordinator(store: self)
    /// Renders exports through `photo-core` and saves them to the Photos library.
    @MainActor private(set) lazy var exports = ExportCoordinator(store: self)
    /// Grid thumbnails through `photo-core`'s prioritized decode queue (Review, viewer).
    private(set) lazy var renditions = RenditionPipeline(store: self)
    /// Screen-sized and full-resolution (100% focus check) images for the full-screen loupe.
    private(set) lazy var loupeImages = LoupeImageLoader(store: self)
    /// Editing proxies and full-resolution sources for the Edit canvas.
    private(set) lazy var editImages = EditImageLoader(store: self)

    init(dataDirectory: URL) {
        self.dataDirectory = dataDirectory
        self.bookmarks = BookmarkManager(storeURL: dataDirectory.appendingPathComponent("import-locations.json"))
        do {
            try FileManager.default.createDirectory(
                at: dataDirectory,
                withIntermediateDirectories: true
            )
            let controller = try PhotoController(dataDir: dataDirectory.path)
            Self.applyDisplayCacheTuning(controller)
            self.controller = controller
            self.initializationError = nil
        } catch {
            self.controller = nil
            self.initializationError = error
        }
    }

    enum StoreError: LocalizedError {
        case unavailable(Error?)

        var errorDescription: String? {
            switch self {
            case .unavailable(let underlying):
                return "The photo engine failed to start" + (underlying.map { ": \($0.localizedDescription)" } ?? ".")
            }
        }
    }

    func requireController() throws -> PhotoController {
        guard let controller else { throw StoreError.unavailable(initializationError) }
        return controller
    }

    // MARK: - Async dispatch

    /// Runs heavy FFI work on the serial `ffiQueue`, resuming on the caller's actor.
    func run<T>(_ work: @escaping (PhotoController) throws -> T) async throws -> T {
        let controller = try requireController()
        return try await withCheckedThrowingContinuation { continuation in
            ffiQueue.async {
                continuation.resume(with: Result { try work(controller) })
            }
        }
    }

    /// Runs thumbnail generation on the concurrent thumbnail queue. Returns the operation so
    /// callers (reused cells) can cancel it before it starts.
    @discardableResult
    func runThumbnail<T>(_ work: @escaping (PhotoController) throws -> T, completion: @escaping (Result<T, Error>) -> Void) -> Operation? {
        guard let controller else {
            completion(.failure(StoreError.unavailable(initializationError)))
            return nil
        }
        let operation = BlockOperation()
        // `weak`, never `unowned`: the queue releases the operation before the main-queue hop.
        operation.addExecutionBlock { [weak operation] in
            guard operation?.isCancelled != true else { return }
            let result = Result { try work(controller) }
            DispatchQueue.main.async {
                guard operation?.isCancelled != true else { return }
                completion(result)
            }
        }
        thumbnailQueue.addOperation(operation)
        return operation
    }

    // MARK: - Workspace

    var coreVersion: String {
        photoCoreVersion()
    }

    func workspaceSummary() -> WorkspaceSummaryDto? {
        try? controller?.workspaceSummary()
    }

    func exportPresets() -> [ExportPresetDto] {
        (try? controller?.exportPresets()) ?? []
    }

    func flushPersistence() {
        try? controller?.flushPersistence()
    }

    // MARK: - Projects

    func listProjects() throws -> [ProjectSummaryDto] {
        try requireController().listProjects()
    }

    func activeProject() -> ProjectSummaryDto? {
        (try? controller?.activeProject()) ?? nil
    }

    func project(id: String) -> ProjectSummaryDto? {
        (try? listProjects())?.first { $0.id == id }
    }

    @discardableResult
    func createProject(name: String) throws -> ProjectSummaryDto {
        let project = try requireController().createProject(name: name)
        notifyProjectsChanged()
        return project
    }

    @discardableResult
    func openProject(id: String) throws -> ProjectSummaryDto {
        try requireController().openProject(projectId: id)
    }

    @discardableResult
    func renameProject(id: String, to name: String) throws -> ProjectSummaryDto {
        let project = try requireController().renameProject(projectId: id, newName: name)
        notifyProjectsChanged()
        return project
    }

    func deleteProject(id: String) throws {
        try requireController().deleteProject(projectId: id)
        notifyProjectsChanged()
    }

    /// Packages a project as a portable `.photoproject.zip` (edits, layers, source photos and
    /// assets) for AirDrop / Files sharing. Heavy zipping runs on `ffiQueue`.
    func exportProjectPackage(id: String, name: String) async throws -> URL {
        let shareDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("Share", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: shareDir, withIntermediateDirectories: true)
        let destination = shareDir.appendingPathComponent("\(Self.sanitizedFileName(name)).photoproject.zip")
        let options = PackageExportOptionsDto(
            format: .zipArchive,
            stagingMode: .copy,
            includeWorkspacePresetOverrides: true,
            allowMissingSources: true,
            strictSourceIntegrity: false,
            overwriteExisting: true,
            compressMedia: false
        )
        let report = try await run { try $0.exportProjectPackage(projectId: id, destinationPath: destination.path, options: options) }
        return URL(fileURLWithPath: report.packagePath)
    }

    /// Imports a `.photoproject` folder or `.photoproject.zip` archive picked from Files/AirDrop.
    /// The caller must hold security-scoped access to `url` for the duration of the call.
    func importProjectPackage(at url: URL) async throws -> ProjectSummaryDto {
        let options = PackageImportOptionsDto(
            integrityPolicy: .allowIncomplete,
            conflictPolicy: .createCopy,
            importExportPresetsToWorkspace: false,
            openAfterImport: true
        )
        let report = try await run { try $0.importProjectPackage(packagePath: url.path, options: options) }
        notifyProjectsChanged()
        return report.project
    }

    // MARK: - Catalog

    func listPhotos(filter: PhotoFilterDto = .all) throws -> [PhotoItemDto] {
        try requireController().listPhotos(filter: filter)
    }

    func catalogCounts() -> CatalogCountsDto? {
        try? controller?.catalogCounts()
    }

    func photo(id: String) -> PhotoItemDto? {
        (try? controller?.getPhoto(photoId: id)) ?? nil
    }

    /// Removes photos from the active project catalog, deleting project-managed copies and edits
    /// while never touching external original files.
    @discardableResult
    func removePhotos(photoIds: [String]) throws -> UInt32 {
        guard !photoIds.isEmpty else { return 0 }
        let removed = try requireController().removePhotos(photoIds: photoIds)
        if removed > 0 {
            let cleanup = {
                self.renditions.invalidate(photoIds: photoIds)
                self.loupeImages.cancelPrefetch(photoIds: photoIds)
            }
            if Thread.isMainThread {
                cleanup()
            } else {
                DispatchQueue.main.async(execute: cleanup)
            }
            notifyProjectsChanged()
        }
        return removed
    }

    /// Removes a single photo from the active project catalog.
    @discardableResult
    func removePhoto(id: String) throws -> Bool {
        try removePhotos(photoIds: [id]) > 0
    }

    // MARK: - Review & Selects

    /// Flags or unflags a photo as a Select. Fast manifest mutation; safe on the main actor.
    @discardableResult
    func toggleFlag(photoId: String) throws -> Bool {
        let isFlagged = try requireController().toggleFlag(photoId: photoId)
        notifyProjectsChanged()
        return isFlagged
    }

    /// Toggles the Completed flag (editing finished). Fast manifest mutation; safe on the main actor.
    @discardableResult
    func toggleEditCompleted(photoId: String) throws -> Bool {
        let completed = try requireController().toggleEditCompleted(photoId: photoId)
        notifyProjectsChanged()
        return completed
    }

    /// Records that `photoIds` reached their export destination with their current edits and
    /// caption, so Review badges them as exported until either changes.
    func markPhotosExported(photoIds: [String]) throws {
        guard !photoIds.isEmpty else { return }
        _ = try requireController().markPhotosExported(photoIds: photoIds)
        notifyProjectsChanged()
    }

    /// The photo last inspected in Review/Edit, so both screens restore the same position.
    func lastViewedPhotoId() -> String? {
        (try? controller?.lastViewedPhotoId()) ?? nil
    }

    /// Persists the last-viewed photo off the main thread (each change rewrites the manifest).
    func setLastViewedPhoto(_ photoId: String?) {
        guard let controller else { return }
        ffiQueue.async {
            try? controller.setLastViewedPhoto(photoId: photoId)
        }
    }

    // MARK: - Tabs

    /// Opens (or focuses) the Edit tab for `photoId`.
    @discardableResult
    func openTab(photoId: String) throws -> TabItemDto {
        try requireController().openTab(photoId: photoId)
    }

    func listTabs() -> [TabItemDto] {
        (try? controller?.listTabs()) ?? []
    }

    // MARK: - Import source discovery (read-only; caller holds security-scoped access)

    func scanImportFolder(_ url: URL, recursive: Bool = true) async throws -> ImportScanReportDto {
        let path = url.path
        return try await run { _ in try PhotoEditor.scanImportFolder(folderPath: path, recursive: recursive) }
    }

    func classifyImportFiles(_ urls: [URL]) async throws -> ImportScanReportDto {
        let paths = urls.map(\.path)
        return try await run { _ in PhotoEditor.classifyImportFiles(paths: paths) }
    }

    // MARK: - Helpers

    func notifyProjectsChanged() {
        if Thread.isMainThread {
            NotificationCenter.default.post(name: Self.projectsDidChange, object: self)
        } else {
            DispatchQueue.main.async {
                NotificationCenter.default.post(name: Self.projectsDidChange, object: self)
            }
        }
    }

    static func sanitizedFileName(_ name: String) -> String {
        let invalid = CharacterSet(charactersIn: "/\\:?%*|\"<>").union(.newlines).union(.controlCharacters)
        let cleaned = name.components(separatedBy: invalid).joined(separator: "-")
            .trimmingCharacters(in: .whitespaces)
        return cleaned.isEmpty ? "Project" : String(cleaned.prefix(120))
    }

    /// Grid cells on 3x iPhones are ~390 px wide, so the default 320 px thumbnail tier looks soft.
    static let minimumThumbnailLongEdgePx: UInt32 = 512

    private static func applyDisplayCacheTuning(_ controller: PhotoController) {
        guard var config = try? controller.cacheConfig(),
              config.thumbnailLongEdgePx < minimumThumbnailLongEdgePx
        else { return }
        config.thumbnailLongEdgePx = minimumThumbnailLongEdgePx
        try? controller.setCacheConfig(config: config)
    }

    private static func defaultDataDirectory() -> URL {
        let base = FileManager.default.urls(
            for: .applicationSupportDirectory,
            in: .userDomainMask
        ).first ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent("Photo-editor", isDirectory: true)
    }
}
