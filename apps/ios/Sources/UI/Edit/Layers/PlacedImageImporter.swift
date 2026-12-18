import CoreImage
import ImageIO
import PhotosUI
import UIKit
import UniformTypeIdentifiers

/// Picks a logo / overlay image from **Files** or **Photos** and stages it as a PNG or JPEG file
/// that `photo-core` can validate and copy into the project's `assets/` (`import_project_asset`).
///
/// - PNG and JPEG are staged byte-for-byte (transparency and quality untouched).
/// - Anything else ImageIO reads (HEIC, TIFF, WebP, …) is transcoded to PNG so alpha survives.
/// - Files are picked as copies, so the original is never touched; Photos picks use the current
///   representation (a PNG logo stays a PNG).
///
/// The staged file lives in a per-pick temporary folder; call `discard(_:)` once it is imported.
final class PlacedImageImporter: NSObject {
    struct Picked {
        /// Staged PNG/JPEG file.
        let url: URL
        /// Layer name (the original file name without extension).
        let name: String
    }

    var onPick: ((Picked) -> Void)?
    var onError: ((Error) -> Void)?

    enum ImportError: LocalizedError {
        case unreadable

        var errorDescription: String? {
            "The image couldn’t be read. Choose a PNG or JPEG file."
        }
    }

    func presentFiles(from presenter: UIViewController) {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.png, .jpeg, .image], asCopy: true)
        picker.allowsMultipleSelection = false
        picker.delegate = self
        presenter.present(picker, animated: true)
    }

    func presentPhotos(from presenter: UIViewController) {
        var configuration = PHPickerConfiguration()
        configuration.filter = .images
        configuration.selectionLimit = 1
        configuration.preferredAssetRepresentationMode = .current
        let picker = PHPickerViewController(configuration: configuration)
        picker.delegate = self
        presenter.present(picker, animated: true)
    }

    /// Removes a staged file's temporary folder.
    static func discard(_ picked: Picked) {
        try? FileManager.default.removeItem(at: picked.url.deletingLastPathComponent())
    }

    // MARK: - Staging

    /// Copies `source` into a fresh temporary folder, byte-for-byte when it is an sRGB (or
    /// untagged), upright PNG/JPEG. Anything else — other formats, wide-gamut / Adobe RGB
    /// profiles, EXIF-rotated JPEGs — is rendered to an upright sRGB PNG, because `photo-core`
    /// composites asset pixels as stored (sRGB values, no orientation) on export.
    static func stage(_ source: URL, suggestedName: String?) throws -> Picked {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("PlacedImages", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let baseName = sanitizedName(suggestedName ?? source.deletingPathExtension().lastPathComponent)

        guard let imageSource = CGImageSourceCreateWithURL(source as CFURL, nil),
              CGImageSourceGetCount(imageSource) > 0
        else { throw ImportError.unreadable }
        let properties = CGImageSourceCopyPropertiesAtIndex(imageSource, 0, nil) as? [CFString: Any] ?? [:]
        let orientation = (properties[kCGImagePropertyOrientation] as? NSNumber)?.uint32Value ?? 1
        let profile = properties[kCGImagePropertyProfileName] as? String
        let type = CGImageSourceGetType(imageSource).flatMap { UTType($0 as String) }

        if let type, type.conforms(to: .png) || type.conforms(to: .jpeg), orientation <= 1, isSRGB(profile: profile) {
            let ext = type.conforms(to: .png) ? "png" : "jpg"
            let destination = folder.appendingPathComponent(baseName).appendingPathExtension(ext)
            try FileManager.default.copyItem(at: source, to: destination)
            return Picked(url: destination, name: baseName)
        }

        guard let image = CGImageSourceCreateImageAtIndex(imageSource, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary) else {
            throw ImportError.unreadable
        }
        var ci = CIImage(cgImage: image)
        if orientation > 1, let exif = CGImagePropertyOrientation(rawValue: orientation) {
            ci = ci.oriented(exif)
        }
        let sRGB = RenderContext.shared.sRGB
        let extent = ci.extent.integral
        guard let upright = RenderContext.shared.ciContext.createCGImage(ci, from: extent, format: .RGBA8, colorSpace: sRGB) else {
            throw ImportError.unreadable
        }
        let destination = folder.appendingPathComponent(baseName).appendingPathExtension("png")
        guard let writer = CGImageDestinationCreateWithURL(destination as CFURL, UTType.png.identifier as CFString, 1, nil) else {
            throw ImportError.unreadable
        }
        CGImageDestinationAddImage(writer, upright, nil)
        guard CGImageDestinationFinalize(writer) else { throw ImportError.unreadable }
        return Picked(url: destination, name: baseName)
    }

    /// Untagged images are treated as sRGB by both renderers; tagged ones must be sRGB.
    static func isSRGB(profile: String?) -> Bool {
        guard let profile else { return true }
        return profile.lowercased().contains("srgb")
    }

    static func sanitizedName(_ name: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleaned = trimmed.replacingOccurrences(of: "/", with: "-").replacingOccurrences(of: ":", with: "-")
        return cleaned.isEmpty ? "Image" : String(cleaned.prefix(64))
    }

    private func deliver(_ result: Result<Picked, Error>) {
        DispatchQueue.main.async {
            switch result {
            case .success(let picked): self.onPick?(picked)
            case .failure(let error): self.onError?(error)
            }
        }
    }
}

// MARK: - Files

extension PlacedImageImporter: UIDocumentPickerDelegate {
    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first else { return }
        // `asCopy: true` hands us an app-owned copy; scope access anyway for provider-backed URLs.
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        deliver(Result { try Self.stage(url, suggestedName: nil) })
    }
}

// MARK: - Photos

extension PlacedImageImporter: PHPickerViewControllerDelegate {
    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        guard let provider = results.first?.itemProvider else { return }
        let typeIdentifier = [UTType.png, .jpeg].first { provider.hasItemConformingToTypeIdentifier($0.identifier) }?.identifier
            ?? provider.registeredTypeIdentifiers.first { UTType($0)?.conforms(to: .image) == true }
            ?? UTType.image.identifier
        let suggestedName = provider.suggestedName
        provider.loadFileRepresentation(forTypeIdentifier: typeIdentifier) { [weak self] url, error in
            guard let self else { return }
            // The provided file only exists during this callback: stage it now.
            guard let url else {
                self.deliver(.failure(error ?? ImportError.unreadable))
                return
            }
            self.deliver(Result { try Self.stage(url, suggestedName: suggestedName) })
        }
    }
}
