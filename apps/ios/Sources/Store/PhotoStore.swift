import Foundation

/// Single app-level owner of the Rust `PhotoController` over UniFFI.
///
/// FFI dispatch policy:
/// - Fast metadata reads and interactive state mutations may run synchronously on the main actor.
/// - Heavy I/O, RAW decoding, thumbnail generation, and exports run on `ffiQueue`.
final class PhotoStore {
    static let shared: PhotoStore = {
        let dataDir = PhotoStore.defaultDataDirectory()
        return PhotoStore(dataDirectory: dataDir)
    }()

    let dataDirectory: URL
    let ffiQueue = DispatchQueue(label: "org.photoeditor.ffi", qos: .userInitiated)

    private let controller: PhotoController?
    let initializationError: Error?

    init(dataDirectory: URL) {
        self.dataDirectory = dataDirectory
        do {
            try FileManager.default.createDirectory(
                at: dataDirectory,
                withIntermediateDirectories: true
            )
            self.controller = try PhotoController(dataDir: dataDirectory.path)
            self.initializationError = nil
        } catch {
            self.controller = nil
            self.initializationError = error
        }
    }

    var coreVersion: String {
        photoCoreVersion()
    }

    func workspaceSummary() -> WorkspaceSummaryDto? {
        try? controller?.workspaceSummary()
    }

    func exportPresets() -> [ExportPresetDto] {
        (try? controller?.exportPresets()) ?? []
    }

    private static func defaultDataDirectory() -> URL {
        let base = FileManager.default.urls(
            for: .applicationSupportDirectory,
            in: .userDomainMask
        ).first ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent("Photo-editor", isDirectory: true)
    }
}
