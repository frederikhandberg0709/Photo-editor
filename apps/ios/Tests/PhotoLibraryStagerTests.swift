import ImageIO
import UniformTypeIdentifiers
import XCTest
@testable import PhotoEditor

final class PhotoLibraryStagerTests: XCTestCase {
    func testTranscodesUnsupportedFormatsToJPEGWithoutTouchingSource() throws {
        let dir = TestSupport.makeTempDirectory("stager")
        defer { try? FileManager.default.removeItem(at: dir) }
        let png = dir.appendingPathComponent("Screenshot.png")
        try TestSupport.writePNG(to: png)
        let before = try TestSupport.fingerprint(png)

        // photo-core does not decode PNG/HEIC, so the stager converts a copy to JPEG.
        XCTAssertNil(classifyPhotoPath(path: png.path))
        let jpeg = dir.appendingPathComponent("Screenshot.jpg")
        try PhotoLibraryStager.transcodeToJPEG(source: png, destination: jpeg)

        XCTAssertEqual(classifyPhotoPath(path: jpeg.path), .jpeg)
        let source = try XCTUnwrap(CGImageSourceCreateWithURL(jpeg as CFURL, nil))
        XCTAssertEqual(CGImageSourceGetType(source) as String?, UTType.jpeg.identifier)
        let props = try XCTUnwrap(CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any])
        XCTAssertEqual(props[kCGImagePropertyPixelWidth] as? Int, 40)
        XCTAssertEqual(props[kCGImagePropertyPixelHeight] as? Int, 30)
        XCTAssertEqual(try TestSupport.fingerprint(png), before)
    }

    func testTranscodeFailsForNonImage() throws {
        let dir = TestSupport.makeTempDirectory("stager-bad")
        defer { try? FileManager.default.removeItem(at: dir) }
        let bogus = dir.appendingPathComponent("notes.txt")
        try Data("hello".utf8).write(to: bogus)
        XCTAssertThrowsError(try PhotoLibraryStager.transcodeToJPEG(source: bogus, destination: dir.appendingPathComponent("x.jpg")))
    }
}
