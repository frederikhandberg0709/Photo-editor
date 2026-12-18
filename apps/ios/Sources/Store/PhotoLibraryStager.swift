import Foundation
import ImageIO
import PhotosUI
import UniformTypeIdentifiers

/// Exports `PHPickerViewController` results to temporary files that `photo-core` can import.
///
/// - RAW (DNG / ProRAW and camera RAW) and JPEG originals are copied byte-for-byte.
/// - HEIC/HEIF/PNG and other formats `photo-core` cannot decode are transcoded to a high-quality
///   JPEG copy with ImageIO, preserving EXIF/GPS/IPTC metadata. The Photos library is never modified.
///
/// The staging folder is deleted by `ImportCoordinator` once the copy-import job finishes.
final class PhotoLibraryStager {
    struct Result {
        let stagingDirectory: URL
        let files: [URL]
        let failures: [String]
    }

    static let transcodeQuality: CGFloat = 0.95

    let stagingRoot: URL

    init(stagingRoot: URL = FileManager.default.temporaryDirectory.appendingPathComponent("PhotosImport", isDirectory: true)) {
        self.stagingRoot = stagingRoot
    }

    func stage(_ results: [PHPickerResult], progress: @escaping (Int, Int) -> Void) async -> Result {
        let batchDir = stagingRoot.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? FileManager.default.createDirectory(at: batchDir, withIntermediateDirectories: true)

        var files: [URL?] = Array(repeating: nil, count: results.count)
        var failures: [String] = []
        var completed = 0
        // Load a few providers at a time: large RAW exports are memory- and I/O-heavy.
        let maxConcurrent = 3
        await withTaskGroup(of: (Int, Swift.Result<URL, Error>).self) { group in
            var next = 0
            func enqueue() {
                guard next < results.count else { return }
                let index = next
                let provider = results[index].itemProvider
                let itemDir = batchDir.appendingPathComponent(String(format: "%05d", index), isDirectory: true)
                group.addTask {
                    do {
                        return (index, .success(try await Self.stageItem(provider, into: itemDir)))
                    } catch {
                        return (index, .failure(error))
                    }
                }
                next += 1
            }
            for _ in 0..<maxConcurrent { enqueue() }
            while let (index, result) = await group.next() {
                switch result {
                case .success(let url): files[index] = url
                case .failure(let error):
                    let name = results[index].itemProvider.suggestedName ?? "Photo \(index + 1)"
                    failures.append("\(name): \(error.localizedDescription)")
                }
                completed += 1
                let done = completed
                await MainActor.run { progress(done, results.count) }
                enqueue()
            }
        }
        return Result(stagingDirectory: batchDir, files: files.compactMap { $0 }, failures: failures)
    }

    // MARK: - Per item

    enum StagingError: LocalizedError {
        case noImageRepresentation
        case transcodeFailed

        var errorDescription: String? {
            switch self {
            case .noImageRepresentation: return "No photo data available."
            case .transcodeFailed: return "Couldn’t convert the photo to JPEG."
            }
        }
    }

    private static func stageItem(_ provider: NSItemProvider, into itemDir: URL) async throws -> URL {
        try FileManager.default.createDirectory(at: itemDir, withIntermediateDirectories: true)
        let registered = provider.registeredTypeIdentifiers.compactMap(UTType.init)
        let raw = registered.first { $0.conforms(to: .rawImage) }
        let jpeg = registered.first { $0.conforms(to: .jpeg) }
        let anyImage = registered.first { $0.conforms(to: .image) }

        guard let type = raw ?? jpeg ?? anyImage else { throw StagingError.noImageRepresentation }
        let baseName = sanitizedBaseName(provider.suggestedName)
        let staged = try await loadFile(provider, type: type, into: itemDir, baseName: baseName)
        if raw != nil || jpeg != nil {
            return staged
        }
        // photo-core decodes RAW + JPEG only: transcode HEIC/PNG/etc. to a JPEG copy.
        let jpegURL = itemDir.appendingPathComponent(baseName).appendingPathExtension("jpg")
        try transcodeToJPEG(source: staged, destination: jpegURL)
        try? FileManager.default.removeItem(at: staged)
        return jpegURL
    }

    private static func loadFile(_ provider: NSItemProvider, type: UTType, into dir: URL, baseName: String) async throws -> URL {
        try await withCheckedThrowingContinuation { continuation in
            provider.loadFileRepresentation(forTypeIdentifier: type.identifier) { url, error in
                guard let url else {
                    continuation.resume(throwing: error ?? StagingError.noImageRepresentation)
                    return
                }
                // The provided file is deleted when this handler returns: copy it synchronously.
                let ext = url.pathExtension.isEmpty ? (type.preferredFilenameExtension ?? "jpg") : url.pathExtension
                let destination = dir.appendingPathComponent(baseName).appendingPathExtension(ext)
                do {
                    try? FileManager.default.removeItem(at: destination)
                    try FileManager.default.copyItem(at: url, to: destination)
                    continuation.resume(returning: destination)
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    /// Re-encodes any ImageIO-readable image as JPEG, carrying over EXIF/GPS/IPTC metadata and
    /// orientation. The source file is only read.
    static func transcodeToJPEG(source: URL, destination: URL, quality: CGFloat = transcodeQuality) throws {
        guard let imageSource = CGImageSourceCreateWithURL(source as CFURL, nil),
              CGImageSourceGetCount(imageSource) > 0,
              let destinationRef = CGImageDestinationCreateWithURL(destination as CFURL, UTType.jpeg.identifier as CFString, 1, nil)
        else {
            throw StagingError.transcodeFailed
        }
        let options: [CFString: Any] = [kCGImageDestinationLossyCompressionQuality: quality]
        CGImageDestinationAddImageFromSource(destinationRef, imageSource, 0, options as CFDictionary)
        guard CGImageDestinationFinalize(destinationRef) else {
            throw StagingError.transcodeFailed
        }
    }

    private static func sanitizedBaseName(_ suggested: String?) -> String {
        let name = PhotoStore.sanitizedFileName(suggested ?? "Photo")
        // Suggested names sometimes already carry an extension.
        let url = URL(fileURLWithPath: name)
        if let type = UTType(filenameExtension: url.pathExtension), type.conforms(to: .image) {
            return url.deletingPathExtension().lastPathComponent
        }
        return name
    }
}
