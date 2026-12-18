import XCTest
@testable import PhotoEditor

final class BookmarkManagerTests: XCTestCase {
    private var root: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("bookmarks")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    func testRememberResolvePersistAndForget() throws {
        let storeURL = root.appendingPathComponent("import-locations.json")
        let card = root.appendingPathComponent("NIKON_Z9", isDirectory: true)
        try FileManager.default.createDirectory(at: card.appendingPathComponent("DCIM"), withIntermediateDirectories: true)
        let folder = root.appendingPathComponent("Assignments", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)

        let manager = BookmarkManager(storeURL: storeURL)
        let cardLocation = try manager.withAccess(to: card) { try manager.remember(folder: card) }
        XCTAssertEqual(cardLocation.kind, .memoryCard)
        let folderLocation = try manager.remember(folder: folder)
        XCTAssertEqual(folderLocation.kind, .files)
        XCTAssertEqual(folderLocation.displayName, "Assignments")

        // Re-remembering the same folder updates instead of duplicating.
        let again = try manager.remember(folder: card)
        XCTAssertEqual(again.id, cardLocation.id)
        XCTAssertEqual(manager.locations.count, 2)
        XCTAssertEqual(manager.recentLocations.first?.id, cardLocation.id)
        manager.waitForPendingWrites()

        // A new manager (app relaunch) loads the persisted bookmarks and resolves them.
        let relaunched = BookmarkManager(storeURL: storeURL)
        XCTAssertEqual(Set(relaunched.locations.map(\.id)), [cardLocation.id, folderLocation.id])
        let resolved = try relaunched.resolve(cardLocation.id)
        XCTAssertEqual(resolved.standardizedFileURL.resolvingSymlinksInPath().path, card.standardizedFileURL.resolvingSymlinksInPath().path)
        XCTAssertTrue(relaunched.isAvailable(try XCTUnwrap(relaunched.locations.first { $0.id == folderLocation.id })))

        relaunched.forget(folderLocation.id)
        relaunched.waitForPendingWrites()
        XCTAssertEqual(BookmarkManager(storeURL: storeURL).locations.map(\.id), [cardLocation.id])
    }

    func testUnavailableLocationThrowsFriendlyError() throws {
        let storeURL = root.appendingPathComponent("import-locations.json")
        let drive = root.appendingPathComponent("T7 Shield", isDirectory: true)
        try FileManager.default.createDirectory(at: drive, withIntermediateDirectories: true)
        let manager = BookmarkManager(storeURL: storeURL)
        let location = try manager.remember(folder: drive)

        // "Eject" the drive.
        try FileManager.default.removeItem(at: drive)
        XCTAssertFalse(manager.isAvailable(location))
        XCTAssertThrowsError(try manager.resolve(location.id)) { error in
            guard case BookmarkManager.BookmarkError.unavailable(let name) = error else {
                return XCTFail("Unexpected error \(error)")
            }
            XCTAssertEqual(name, "T7 Shield")
        }
        XCTAssertThrowsError(try manager.resolve(UUID()))
    }

    func testSecurityScopedAccessIsBalanced() {
        // Nested grants for one URL (Import browser + background job) are independent and balanced.
        let browser = SecurityScopedAccess(url: root)
        let job = SecurityScopedAccess(url: root)
        browser.end()
        browser.end() // idempotent: never over-releases
        XCTAssertTrue(FileManager.default.isReadableFile(atPath: root.path))
        job.end()
    }
}
