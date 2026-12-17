import XCTest
@testable import PhotoEditor

final class PhotoStoreTests: XCTestCase {
    func testInitializesRustControllerOverUniFFI() {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("photo-editor-ios-test-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let store = PhotoStore(dataDirectory: tempDir)
        XCTAssertNil(store.initializationError)

        let summary = store.workspaceSummary()
        XCTAssertNotNil(summary)
        XCTAssertEqual(summary?.coreVersion, store.coreVersion)
        XCTAssertEqual(summary?.schemaVersion, 1)
        XCTAssertEqual(store.exportPresets().count, 3)
    }
}
