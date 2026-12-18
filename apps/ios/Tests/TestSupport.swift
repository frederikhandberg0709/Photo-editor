import CryptoKit
import UIKit
import XCTest

enum TestSupport {
    static func makeTempDirectory(_ tag: String) -> URL {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("photo-editor-ios-\(tag)-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    /// Writes a small, unique JPEG (distinct colour per `seed` so content hashes differ).
    @discardableResult
    static func writeJPEG(to url: URL, seed: Int, size: CGSize = CGSize(width: 96, height: 64)) throws -> URL {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            UIColor(hue: CGFloat(seed % 12) / 12, saturation: 0.7, brightness: 0.8, alpha: 1).setFill()
            context.fill(CGRect(origin: .zero, size: size))
            UIColor(white: CGFloat(seed % 5) / 5, alpha: 1).setFill()
            context.fill(CGRect(x: seed % 40, y: 8, width: 20, height: 20))
        }
        try XCTUnwrap(image.jpegData(compressionQuality: 0.9)).write(to: url)
        return url
    }

    static func writePNG(to url: URL, size: CGSize = CGSize(width: 40, height: 30)) throws {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            UIColor.systemTeal.setFill()
            context.fill(CGRect(origin: .zero, size: size))
        }
        try XCTUnwrap(image.pngData()).write(to: url)
    }

    struct FileFingerprint: Equatable {
        let sha256: String
        let size: Int
        let modified: Date
    }

    static func fingerprint(_ url: URL) throws -> FileFingerprint {
        let data = try Data(contentsOf: url)
        let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        return FileFingerprint(
            sha256: SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined(),
            size: data.count,
            modified: attributes[.modificationDate] as? Date ?? .distantPast
        )
    }
}
