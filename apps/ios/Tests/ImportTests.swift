import XCTest
@testable import PhotoEditor

final class ImportTests: XCTestCase {
    private var root: URL!
    private var dataDir: URL!
    private var card: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("import")
        dataDir = root.appendingPathComponent("data", isDirectory: true)
        card = root.appendingPathComponent("EOS_DIGITAL", isDirectory: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    /// Lays out a camera-card-like tree: JPEGs, a RAW, AppleDouble junk, a video and a hidden folder.
    private func makeCard() throws -> [URL] {
        let dcim = card.appendingPathComponent("DCIM/100CANON", isDirectory: true)
        let jpegs = try (1...3).map { try TestSupport.writeJPEG(to: dcim.appendingPathComponent("IMG_000\($0).JPG"), seed: $0) }
        try Data("not really a raw".utf8).write(to: dcim.appendingPathComponent("IMG_0004.CR3"))
        try Data("appledouble".utf8).write(to: dcim.appendingPathComponent("._IMG_0001.JPG"))
        try Data("video".utf8).write(to: dcim.appendingPathComponent("MVI_0005.MP4"))
        let trash = card.appendingPathComponent(".Trashes", isDirectory: true)
        try TestSupport.writeJPEG(to: trash.appendingPathComponent("IMG_9999.JPG"), seed: 99)
        return jpegs
    }

    func testScanListsSupportedPhotosOnCard() async throws {
        _ = try makeCard()
        let store = PhotoStore(dataDirectory: dataDir)
        let report = try await store.scanImportFolder(card)
        XCTAssertEqual(report.candidates.map(\.fileName), ["IMG_0001.JPG", "IMG_0002.JPG", "IMG_0003.JPG", "IMG_0004.CR3"])
        XCTAssertEqual(report.candidates.map(\.format), [.jpeg, .jpeg, .jpeg, .raw])
        XCTAssertEqual(report.candidates.first?.relativeDir, "DCIM/100CANON")
        XCTAssertEqual(report.rawCount, 1)
        XCTAssertEqual(report.jpegCount, 3)
        XCTAssertEqual(report.skippedUnsupported, 1)

        let files = try await store.classifyImportFiles([
            card.appendingPathComponent("DCIM/100CANON/IMG_0004.CR3"),
            card.appendingPathComponent("DCIM/100CANON/MVI_0005.MP4"),
        ])
        XCTAssertEqual(files.candidates.map(\.format), [.raw])
        XCTAssertEqual(files.skippedUnsupported, 1)
    }

    func testBackgroundCopyImportLeavesSourcesUntouchedAndPersists() throws {
        let jpegs = try makeCard()
        let sources = jpegs + [card.appendingPathComponent("DCIM/100CANON/IMG_0004.CR3")]
        let before = try sources.map(TestSupport.fingerprint)

        var projectId = ""
        do {
            let store = PhotoStore(dataDirectory: dataDir)
            let project = try store.createProject(name: "Card Import")
            projectId = project.id
            _ = try store.openProject(id: project.id)

            let access = [store.bookmarks.beginAccess(to: card)]
            let finished = expectation(forNotification: ImportCoordinator.jobDidFinish, object: store.imports)
            let job = try store.imports.startImport(paths: sources.map(\.path), access: access)
            XCTAssertEqual(job.total, 4)
            XCTAssertNotNil(store.imports.activeJob(forProject: project.id))
            wait(for: [finished], timeout: 30)

            let done = try XCTUnwrap(store.imports.jobs[job.id])
            XCTAssertTrue(done.isFinished)
            XCTAssertFalse(done.wasCancelled)
            XCTAssertGreaterThanOrEqual(done.imported, 3, done.resultText)
            XCTAssertEqual(done.imported + done.failed + done.skippedUnsupported + done.skippedDuplicates, 4)
            XCTAssertNil(store.imports.activeJob(forProject: project.id))
            // Each copied photo is reported as it lands so the grid can show it before commit.
            XCTAssertEqual(done.importedPhotos.count, Int(done.imported))
            XCTAssertTrue(done.importedPhotos.allSatisfy { FileManager.default.fileExists(atPath: $0.sourcePath) })
            XCTAssertTrue(store.imports.pendingPhotos(forProject: project.id).isEmpty, "Finished jobs are no longer pending")

            let photos = try store.listPhotos()
            XCTAssertEqual(photos.count, Int(done.imported))
            for photo in photos where photo.fileName.hasSuffix(".JPG") {
                XCTAssertTrue(photo.isManagedCopy, "iOS imports copy into the project")
                XCTAssertFalse(photo.sourcePath.hasPrefix(card.path), "Managed copy must not live on the card")
                XCTAssertEqual(photo.format, .jpeg)
                XCTAssertEqual(photo.width, 96)
                XCTAssertEqual(photo.height, 64)
            }

            // Thumbnails for imported photos and the project cover come from photo-core's cache.
            let jpeg = try XCTUnwrap(photos.first { $0.fileName == "IMG_0001.JPG" })
            let controller = try store.requireController()
            let thumb = try controller.getOrGenerateRenditionInfo(photoId: jpeg.id, tier: .thumbnail)
            let thumbPath = try XCTUnwrap(thumb.diskPath)
            XCTAssertNotNil(ImageLoader.downsample(url: URL(fileURLWithPath: thumbPath), maxPixelSize: 200))
            XCTAssertNotNil(try controller.getOrGenerateProjectCoverThumbnail(projectId: project.id))

            // Re-importing the same card is de-duplicated by photo-core.
            let again = expectation(forNotification: ImportCoordinator.jobDidFinish, object: store.imports)
            let second = try store.imports.startImport(paths: jpegs.map(\.path), access: [store.bookmarks.beginAccess(to: card)])
            wait(for: [again], timeout: 30)
            let secondDone = try XCTUnwrap(store.imports.jobs[second.id])
            XCTAssertEqual(secondDone.imported, 0)
            XCTAssertEqual(secondDone.skippedDuplicates, 3)
            XCTAssertEqual(try store.listPhotos().count, photos.count)
        }

        // Sources on the "card" are byte-for-byte unchanged with identical timestamps.
        XCTAssertEqual(try sources.map(TestSupport.fingerprint), before)

        // Relaunch: the project and its catalog persist.
        let relaunched = PhotoStore(dataDirectory: dataDir)
        let project = try XCTUnwrap(try relaunched.listProjects().first { $0.id == projectId })
        XCTAssertGreaterThanOrEqual(project.photoCount, 3)
        _ = try relaunched.openProject(id: projectId)
        XCTAssertEqual(try relaunched.listPhotos().count, Int(project.photoCount))
    }

    func testImportWithoutActiveProjectFails() throws {
        let store = PhotoStore(dataDirectory: dataDir)
        XCTAssertThrowsError(try store.imports.startImport(paths: ["/nonexistent.jpg"]))
    }

    func testFinishedJobCleansUpStagingFiles() throws {
        let store = PhotoStore(dataDirectory: dataDir)
        _ = try store.openProject(id: try store.createProject(name: "Photos").id)
        let staging = root.appendingPathComponent("staging", isDirectory: true)
        let staged = try TestSupport.writeJPEG(to: staging.appendingPathComponent("0/IMG_1001.jpg"), seed: 7)

        let finished = expectation(forNotification: ImportCoordinator.jobDidFinish, object: store.imports)
        try store.imports.startImport(paths: [staged.path], cleanupURLs: [staging])
        wait(for: [finished], timeout: 30)
        XCTAssertEqual(try store.listPhotos().count, 1)

        let removed = expectation(description: "staging removed")
        func check(_ attempts: Int) {
            if !FileManager.default.fileExists(atPath: staging.path) { removed.fulfill(); return }
            if attempts == 0 { return }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { check(attempts - 1) }
        }
        check(60)
        wait(for: [removed], timeout: 5)
    }
}
