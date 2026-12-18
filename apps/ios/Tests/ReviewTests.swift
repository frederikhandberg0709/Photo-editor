import XCTest
@testable import PhotoEditor

final class ReviewTests: XCTestCase {
    private var root: URL!
    private var dataDir: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("review")
        dataDir = root.appendingPathComponent("data", isDirectory: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    /// A store with an open project holding `count` imported JPEGs (catalog order = file order).
    private func makeShoot(count: Int, size: CGSize = CGSize(width: 96, height: 64)) throws -> (PhotoStore, [PhotoItemDto]) {
        let store = PhotoStore(dataDirectory: dataDir)
        let project = try store.createProject(name: "Review")
        _ = try store.openProject(id: project.id)
        let card = root.appendingPathComponent("card", isDirectory: true)
        let files = try (1...count).map {
            try TestSupport.writeJPEG(to: card.appendingPathComponent(String(format: "IMG_%04d.JPG", $0)), seed: $0, size: size)
        }
        let report = try store.requireController().importPhotos(paths: files.map(\.path), mode: .copyToProject)
        XCTAssertEqual(report.imported.count, count)
        return (store, try store.listPhotos())
    }

    // MARK: - Selects

    func testFlaggingUpdatesSelectsFilterAndLiveCounts() throws {
        let (store, photos) = try makeShoot(count: 5)
        XCTAssertEqual(store.catalogCounts()?.selects, 0)
        XCTAssertTrue(try store.listPhotos(filter: .selects).isEmpty)

        let changed = expectation(forNotification: PhotoStore.projectsDidChange, object: store)
        changed.expectedFulfillmentCount = 3
        XCTAssertTrue(try store.toggleFlag(photoId: photos[3].id))
        XCTAssertTrue(try store.toggleFlag(photoId: photos[1].id))
        XCTAssertEqual(store.catalogCounts()?.selects, 2)
        // Selects keep the shoot's order (a subset of All Photos).
        XCTAssertEqual(try store.listPhotos(filter: .selects).map(\.id), [photos[1].id, photos[3].id])
        XCTAssertEqual(store.project(id: try XCTUnwrap(store.activeProject()).id)?.selectCount, 2)

        XCTAssertFalse(try store.toggleFlag(photoId: photos[3].id))
        wait(for: [changed], timeout: 2)
        XCTAssertEqual(try store.listPhotos(filter: .selects).map(\.id), [photos[1].id])
        XCTAssertEqual(store.catalogCounts()?.total, 5)
        XCTAssertEqual(store.photo(id: photos[1].id)?.isFlagged, true)
    }

    func testRemovingPhotoUpdatesCatalogCountsAndDeletesManagedCopyOnly() throws {
        let (store, photos) = try makeShoot(count: 3)
        let target = photos[0]
        let originalCardFile = root.appendingPathComponent("card/IMG_0001.JPG")
        XCTAssertTrue(FileManager.default.fileExists(atPath: originalCardFile.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: target.sourcePath))

        XCTAssertTrue(try store.toggleFlag(photoId: target.id))
        _ = try store.openTab(photoId: target.id)
        store.setLastViewedPhoto(target.id)
        store.ffiQueue.sync {}

        let changed = expectation(forNotification: PhotoStore.projectsDidChange, object: store)
        XCTAssertTrue(try store.removePhoto(id: target.id))
        wait(for: [changed], timeout: 2)

        XCTAssertFalse(try store.removePhoto(id: target.id), "Removing an already-removed photo is a no-op")
        XCTAssertEqual(try store.listPhotos().map(\.id), [photos[1].id, photos[2].id])
        XCTAssertEqual(store.catalogCounts()?.total, 2)
        XCTAssertEqual(store.catalogCounts()?.selects, 0)
        XCTAssertNil(store.photo(id: target.id))
        XCTAssertTrue(store.listTabs().isEmpty)
        XCTAssertNil(store.lastViewedPhotoId())
        XCTAssertFalse(FileManager.default.fileExists(atPath: target.sourcePath), "Project-managed copy is cleaned up")
        XCTAssertTrue(FileManager.default.fileExists(atPath: originalCardFile.path), "External original is never touched")
    }

    func testContextMenuIncludesDestructiveRemoveAction() throws {
        let (store, photos) = try makeShoot(count: 1)
        let project = try XCTUnwrap(store.activeProject())
        let controller = ReviewViewController(store: store, project: project)

        let menu = controller.makeContextMenu(for: photos[0], isPending: false)
        XCTAssertEqual(menu.title, photos[0].fileName)
        let destructiveSection = try XCTUnwrap(menu.children.last as? UIMenu)
        XCTAssertTrue(destructiveSection.options.contains(.displayInline))
        let removeAction = try XCTUnwrap(destructiveSection.children.first as? UIAction)
        XCTAssertEqual(removeAction.title, "Remove")
        XCTAssertTrue(removeAction.attributes.contains(.destructive))
        XCTAssertFalse(removeAction.attributes.contains(.disabled))

        let pendingMenu = controller.makeContextMenu(for: photos[0], isPending: true)
        let pendingRemove = try XCTUnwrap((pendingMenu.children.last as? UIMenu)?.children.first as? UIAction)
        XCTAssertTrue(pendingRemove.attributes.contains([.destructive, .disabled]))
    }

    // MARK: - Export status

    @MainActor
    func testWorkflowFlagsSelectCompletedAndExported() throws {
        let (store, photos) = try makeShoot(count: 2)
        let id = photos[0].id
        XCTAssertTrue(PhotoFlags(photo: try XCTUnwrap(store.photo(id: id))).isEmpty)

        XCTAssertTrue(try store.toggleFlag(photoId: id))
        XCTAssertTrue(try store.toggleEditCompleted(photoId: id))
        let changed = expectation(forNotification: PhotoStore.projectsDidChange, object: store)
        try store.markPhotosExported(photoIds: [id])
        wait(for: [changed], timeout: 2)
        var flags = PhotoFlags(photo: try XCTUnwrap(store.photo(id: id)))
        XCTAssertEqual(flags, PhotoFlags(isSelect: true, isCompleted: true, export: .current))
        XCTAssertEqual(flags.marks.map(\.color), [AppTheme.flagSelect, AppTheme.flagCompleted, AppTheme.flagExported])
        XCTAssertEqual(flags.accessibilityParts, ["Select", "Completed", "Exported"])

        // Editing after export keeps Completed and outlines the Exported flag.
        let light = LightAndColorDto(exposureEv: 1, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0)
        _ = try store.requireController().updateLightAndColor(photoId: id, lightAndColor: light)
        flags = PhotoFlags(photo: try XCTUnwrap(store.photo(id: id)))
        XCTAssertEqual(flags, PhotoFlags(isSelect: true, isCompleted: true, export: .outdated))
        XCTAssertEqual(flags.marks.last?.systemImage, "flag")

        // Re-exporting makes it current; unmarking Completed leaves the other flags alone.
        try store.markPhotosExported(photoIds: [id])
        XCTAssertFalse(try store.toggleEditCompleted(photoId: id))
        XCTAssertEqual(PhotoFlags(photo: try XCTUnwrap(store.photo(id: id))), PhotoFlags(isSelect: true, export: .current))
        XCTAssertTrue(PhotoFlags(photo: try XCTUnwrap(store.photo(id: photos[1].id))).isEmpty)
    }

    @MainActor
    func testEditedThumbnailAppliesCropAndRefreshesAfterCommittedEdit() throws {
        let (store, photos) = try makeShoot(count: 1, size: CGSize(width: 96, height: 64))
        let photo = photos[0]
        let pipeline = store.renditions

        func load(_ photo: PhotoItemDto) throws -> UIImage {
            let done = expectation(description: "edited")
            var result: UIImage?
            pipeline.requestEdited(photo, maxPixelSize: 256) { result = $0; done.fulfill() }
            wait(for: [done], timeout: 10)
            return try XCTUnwrap(result)
        }

        // Unedited: the plain rendition (3:2).
        let original = try load(photo)
        XCTAssertEqual(original.size.width / original.size.height, 1.5, accuracy: 0.05)

        // A committed square crop re-renders the thumbnail square and bumps the generation.
        let refreshed = expectation(forNotification: RenditionPipeline.editedRenditionDidChange, object: pipeline) { notification in
            // Lists refresh their stale entry from the notification.
            (notification.userInfo?[RenditionPipeline.photoUserInfoKey] as? PhotoItemDto)?.hasEdits == true
        }
        let generation = pipeline.editGeneration(for: photo.id)
        var geometry = try XCTUnwrap(try store.editGraph(photoId: photo.id).sourceAdjustments?.geometry)
        geometry.crop = NormalizedRectDto(x: 1.0 / 6.0, y: 0, width: 2.0 / 3.0, height: 1)
        _ = try store.updateCropAndStraighten(photoId: photo.id, geometry)
        wait(for: [refreshed], timeout: 2)
        XCTAssertEqual(pipeline.editGeneration(for: photo.id), generation + 1)

        let edited = try load(try XCTUnwrap(store.photo(id: photo.id)))
        XCTAssertEqual(edited.size.width / edited.size.height, 1, accuracy: 0.05)
    }

    @MainActor
    func testLoupeShowsEditedFrameAtDisplayAndFullResolution() throws {
        let (store, photos) = try makeShoot(count: 1, size: CGSize(width: 96, height: 64))
        let loupe = store.loupeImages
        XCTAssertNil(loupe.editedPixelSize(for: photos[0]))

        var geometry = try XCTUnwrap(try store.editGraph(photoId: photos[0].id).sourceAdjustments?.geometry)
        geometry.crop = NormalizedRectDto(x: 1.0 / 6.0, y: 0, width: 2.0 / 3.0, height: 1)
        _ = try store.updateCropAndStraighten(photoId: photos[0].id, geometry)
        let photo = try XCTUnwrap(store.photo(id: photos[0].id))
        XCTAssertEqual(loupe.editedPixelSize(for: photo), CGSize(width: 64, height: 64))

        let display = expectation(description: "display")
        var displayImage: UIImage?
        loupe.loadDisplayImage(for: photo, maxPixelSize: 96) { displayImage = $0; display.fulfill() }
        let full = expectation(description: "full")
        var fullImage: CGImage?
        loupe.loadFullResolution(for: photo) { fullImage = $0; full.fulfill() }
        wait(for: [display, full], timeout: 10)

        let shown = try XCTUnwrap(displayImage)
        XCTAssertEqual(shown.size.width / shown.size.height, 1, accuracy: 0.05, "the crop, not the original 3:2")
        let fullResolution = try XCTUnwrap(fullImage)
        XCTAssertEqual(fullResolution.width, 64)
        XCTAssertEqual(fullResolution.height, 64)
    }

    @MainActor
    func testContextMenuOffersExportToPhotos() throws {
        let (store, photos) = try makeShoot(count: 1)
        let controller = ReviewViewController(store: store, project: try XCTUnwrap(store.activeProject()))
        let menu = controller.makeContextMenu(for: photos[0], isPending: false)
        let exportSection = try XCTUnwrap(menu.children.dropLast().last as? UIMenu)
        let completed = try XCTUnwrap(menu.children.compactMap { $0 as? UIAction }.first { $0.title == "Mark Completed" })
        XCTAssertFalse(completed.attributes.contains(.disabled))
        let export = try XCTUnwrap(exportSection.children.first as? UIAction)
        XCTAssertEqual(export.title, "Export to Photos")
        XCTAssertNotNil(export.subtitle, "shows the remembered preset")
    }

    func testLastViewedPhotoPersistsAcrossRelaunch() throws {
        var expected = ""
        var projectId = ""
        do {
            let (store, photos) = try makeShoot(count: 3)
            projectId = try XCTUnwrap(store.activeProject()).id
            expected = photos[2].id
            store.setLastViewedPhoto(expected)
            store.ffiQueue.sync {}
            XCTAssertEqual(store.lastViewedPhotoId(), expected)
            store.flushPersistence()
        }
        let relaunched = PhotoStore(dataDirectory: dataDir)
        _ = try relaunched.openProject(id: projectId)
        XCTAssertEqual(relaunched.lastViewedPhotoId(), expected)
    }

    func testEditOpensOrFocusesOneTabPerPhoto() throws {
        let (store, photos) = try makeShoot(count: 2)
        let first = try store.openTab(photoId: photos[0].id)
        _ = try store.openTab(photoId: photos[1].id)
        let again = try store.openTab(photoId: photos[0].id)
        XCTAssertEqual(again.id, first.id, "Edit focuses the existing tab")
        XCTAssertEqual(store.listTabs().map(\.photoId), [photos[0].id, photos[1].id])
    }

    func testFilterSegmentTitlesUseLiveCounts() {
        XCTAssertEqual(ReviewFilter.all.segmentTitle(count: 1204), "All Photos  \(UInt32(1204).formatted())")
        XCTAssertEqual(ReviewFilter.selects.segmentTitle(count: 0), "Selects  0")
        XCTAssertEqual(ReviewFilter.selects.dto, .selects)
        XCTAssertEqual(ReviewFilter.completed.segmentTitle(count: 3), "Completed  3")
        XCTAssertEqual(ReviewFilter.completed.dto, .completed)
    }

    @MainActor
    func testFilterPanTracksFingerAndSettlesOnRelease() async throws {
        let (store, photos) = try makeShoot(count: 3)
        _ = try store.toggleFlag(photoId: photos[0].id)
        let controller = ReviewViewController(store: store, project: try XCTUnwrap(store.activeProject()))
        controller.view.frame = CGRect(x: 0, y: 0, width: 400, height: 800)
        controller.view.layoutIfNeeded()
        let grid = try XCTUnwrap(controller.view.subviews.compactMap { $0 as? UICollectionView }.first)
        let bar = try XCTUnwrap(controller.view.subviews.compactMap { $0 as? ReviewFilterBar }.first)

        controller.updateFilterPan(translation: -120)
        let preview = try XCTUnwrap(controller.view.subviews.compactMap { $0 as? UICollectionView }.last)
        XCTAssertEqual(grid.transform.tx, -120)
        XCTAssertEqual(preview.transform.tx, 280)
        XCTAssertEqual(preview.numberOfItems(inSection: 0), 1)
        XCTAssertEqual(bar.filter, .all)
        let thumb = try XCTUnwrap(bar.subviews.last)
        XCTAssertFalse(thumb.isHidden)
        let firstX = thumb.frame.minX
        controller.updateFilterPan(translation: -60)
        XCTAssertEqual(thumb.frame.minX - 2, (firstX - 2) / 2, accuracy: 0.5)
        XCTAssertGreaterThan(thumb.frame.minX, 2)
        XCTAssertEqual(grid.transform.tx, -60)
        controller.endFilterPan(translation: -60, velocity: -1200, cancelled: true)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertNil(preview.superview)
        XCTAssertTrue(thumb.isHidden)
        XCTAssertEqual(grid.transform, .identity)
        XCTAssertEqual(bar.filter, .all)

        controller.updateFilterPan(translation: -240)
        controller.endFilterPan(translation: -240, velocity: 0, cancelled: false)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertTrue(thumb.isHidden)
        XCTAssertEqual(bar.filter, .selects)
        XCTAssertEqual(grid.numberOfItems(inSection: 0), 1)
        XCTAssertEqual(grid.transform, .identity)
    }

    @MainActor
    func testFilterPanUsesDistanceAndDirectionalVelocity() {
        XCTAssertFalse(ReviewViewController.shouldSwitchFilter(distance: 75, velocity: 0, width: 400))
        XCTAssertTrue(ReviewViewController.shouldSwitchFilter(distance: 200, velocity: 0, width: 400))
        XCTAssertTrue(ReviewViewController.shouldSwitchFilter(distance: 45, velocity: 900, width: 400))
        XCTAssertFalse(ReviewViewController.shouldSwitchFilter(distance: 220, velocity: -800, width: 400))
    }


    func testFilterSwipeOrderFollowsSegments() {
        XCTAssertEqual(ReviewFilter.allCases, [.all, .selects, .completed])
        XCTAssertNil(ReviewFilter.all.neighbor(-1))
        XCTAssertEqual(ReviewFilter.all.neighbor(1), .selects)
        XCTAssertEqual(ReviewFilter.selects.neighbor(1), .completed)
        XCTAssertEqual(ReviewFilter.completed.neighbor(-1), .selects)
        XCTAssertNil(ReviewFilter.completed.neighbor(1))
    }

    func testCompletedFilterAndCountFollowTheFlag() throws {
        let (store, photos) = try makeShoot(count: 3)
        XCTAssertEqual(store.catalogCounts()?.completed, 0)
        XCTAssertTrue(try store.toggleEditCompleted(photoId: photos[2].id))
        XCTAssertTrue(try store.toggleEditCompleted(photoId: photos[0].id))
        XCTAssertEqual(try store.listPhotos(filter: .completed).map(\.id), [photos[0].id, photos[2].id])
        let counts = ReviewFilter.Counts(store.catalogCounts())
        XCTAssertEqual(ReviewFilter.completed.count(in: counts), 2)
        XCTAssertEqual(ReviewFilter.all.count(in: counts), 3)
        XCTAssertFalse(try store.toggleEditCompleted(photoId: photos[2].id))
        XCTAssertEqual(try store.listPhotos(filter: .completed).map(\.id), [photos[0].id])
    }

    // MARK: - Thumbnail pipeline (photo-core priority queue)

    func testPipelineDeliversThumbnailsThroughDecodeQueueAndCachesThem() throws {
        let (store, photos) = try makeShoot(count: 4)
        let pipeline = store.renditions

        var tickets: [RenditionTicket] = []
        let loaded = expectation(description: "thumbnails")
        loaded.expectedFulfillmentCount = photos.count
        for photo in photos {
            tickets.append(pipeline.request(photo, maxPixelSize: 128) { image in
                XCTAssertNotNil(image)
                if let image { XCTAssertLessThanOrEqual(max(image.size.width, image.size.height) * image.scale, 128) }
                loaded.fulfill()
            })
        }
        wait(for: [loaded], timeout: 20)

        // The renditions are now in photo-core's cache…
        let controller = try store.requireController()
        for photo in photos {
            XCTAssertNotNil(try controller.lookupCachedRendition(photoId: photo.id, tier: .thumbnail)?.diskPath)
        }
        // …and a repeat request completes synchronously from memory (no flash on reconfigure).
        var synchronous: UIImage?
        _ = pipeline.request(photos[0], maxPixelSize: 128) { synchronous = $0 }
        XCTAssertNotNil(synchronous)
        withExtendedLifetime(tickets) {}
    }

    func testCancelledRequestNeverCompletes() throws {
        let (store, photos) = try makeShoot(count: 1)
        let ticket = store.renditions.request(photos[0], maxPixelSize: 96) { _ in
            XCTFail("Cancelled tickets must not complete")
        }
        ticket.cancel()
        XCTAssertTrue(ticket.isCancelled)
        // Give the queue time to resolve; nothing should be delivered.
        let settle = expectation(description: "settle")
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { settle.fulfill() }
        wait(for: [settle], timeout: 3)
    }

    func testPrefetchGeneratesRenditionsAhead() throws {
        let (store, photos) = try makeShoot(count: 6)
        store.renditions.prefetch(photos, maxPixelSize: 128)
        let controller = try store.requireController()
        let ready = expectation(description: "prefetched")
        func poll() {
            let cached = photos.filter { (try? controller.lookupCachedRendition(photoId: $0.id, tier: .thumbnail)) != nil }
            if cached.count == photos.count { ready.fulfill() } else { DispatchQueue.main.asyncAfter(deadline: .now() + 0.05, execute: poll) }
        }
        poll()
        wait(for: [ready], timeout: 20)
    }

    func testPendingImportPhotoFallsBackToSourceFile() throws {
        let store = PhotoStore(dataDirectory: dataDir)
        _ = try store.openProject(id: try store.createProject(name: "Pending").id)
        let url = try TestSupport.writeJPEG(to: root.appendingPathComponent("loose/IMG_0001.JPG"), seed: 3)
        // Not in the catalog, like a photo whose import job hasn't committed yet.
        let pending = PhotoItemDto(
            id: "pending-1", fileName: "IMG_0001.JPG", sourcePath: url.path, isManagedCopy: true, format: .jpeg,
            width: 96, height: 64, exifOrientation: 1, fileSizeBytes: 0, contentHash: "", capturedUnixSecs: nil,
            importedUnixSecs: 0, isFlagged: false, isMissing: false, hasEdits: false,
            metadata: IptcMetadataDto(caption: "", byline: "", credit: "", headline: "", city: "", country: "", keywords: []),
            isEditCompleted: false, exportedUnixSecs: nil, isExportCurrent: false
        )
        let loaded = expectation(description: "fallback")
        let ticket = store.renditions.request(pending, maxPixelSize: 64) { image in
            XCTAssertNotNil(image)
            loaded.fulfill()
        }
        wait(for: [loaded], timeout: 10)
        withExtendedLifetime(ticket) {}
    }

    // MARK: - Loupe images

    func testFullResolutionDecodeKeepsEveryCapturedPixel() throws {
        let (store, photos) = try makeShoot(count: 1, size: CGSize(width: 1200, height: 800))
        let photo = photos[0]
        let loaded = expectation(description: "full")
        store.loupeImages.loadFullResolution(for: photo) { image in
            XCTAssertEqual(image?.width, 1200)
            XCTAssertEqual(image?.height, 800)
            loaded.fulfill()
        }
        wait(for: [loaded], timeout: 10)

        let display = expectation(description: "display")
        store.loupeImages.loadDisplayImage(for: photo, maxPixelSize: 600) { image in
            XCTAssertEqual(image.map { max($0.size.width, $0.size.height) * $0.scale }, 600)
            display.fulfill()
        }
        wait(for: [display], timeout: 10)
        XCTAssertNotNil(store.loupeImages.cachedDisplayImage(for: photo, maxPixelSize: 600))
    }

    func testPhotoCorePixelBufferWrapsAsCGImage() throws {
        let pixels = Data([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255])
        let rgb = DecodedImageDto(
            width: 2, height: 2, pixelFormat: .rgb8, pixels: pixels, originalWidth: 2, originalHeight: 2,
            exifOrientation: 1, iccProfile: nil, usedEmbeddedPreview: true
        )
        let image = try XCTUnwrap(LoupeImageLoader.makeCGImage(rgb))
        XCTAssertEqual(image.width, 2)
        XCTAssertEqual(image.bitsPerPixel, 24)

        let truncated = DecodedImageDto(
            width: 4, height: 4, pixelFormat: .rgba8, pixels: pixels, originalWidth: 4, originalHeight: 4,
            exifOrientation: 1, iccProfile: nil, usedEmbeddedPreview: false
        )
        XCTAssertNil(LoupeImageLoader.makeCGImage(truncated), "Short buffers are rejected, never read out of bounds")
    }

    // MARK: - 100% focus zoom math

    func testOneToOneScaleMapsImagePixelsToScreenPixels() {
        // 6000×4000 frame fitted to 393×262 pt on a 3× screen: 1:1 needs 6000 / (393 × 3) ≈ 5.09×.
        let scale = LoupeZoomMath.oneToOneScale(imagePixelSize: CGSize(width: 6000, height: 4000), fittedSize: CGSize(width: 393, height: 262), screenScale: 3)
        XCTAssertEqual(scale, 6000 / (393 * 3), accuracy: 0.0001)
        // Orientation-agnostic: same answer with the catalog's pre-rotation size.
        let rotated = LoupeZoomMath.oneToOneScale(imagePixelSize: CGSize(width: 4000, height: 6000), fittedSize: CGSize(width: 393, height: 262), screenScale: 3)
        XCTAssertEqual(rotated, scale, accuracy: 0.0001)
        XCTAssertEqual(LoupeZoomMath.readout(zoomScale: scale, oneToOne: scale), "100%")
        XCTAssertEqual(LoupeZoomMath.readout(zoomScale: 1, oneToOne: scale), "Fit")
        XCTAssertEqual(LoupeZoomMath.readout(zoomScale: scale / 2, oneToOne: scale), "50%")
        XCTAssertGreaterThanOrEqual(LoupeZoomMath.maximumScale(oneToOne: scale), scale * 2)
    }

    func testFocusScaleAndTiledDetailLevels() {
        XCTAssertEqual(LoupeZoomMath.focusScale(oneToOne: 5), 5)
        XCTAssertEqual(LoupeZoomMath.focusScale(oneToOne: 0.6), 2, "Small images still zoom in")
        // 2^3 = 8 ≥ 5.09: three magnified levels give full detail at 1:1.
        XCTAssertEqual(LoupeZoomMath.tiledLevelsOfDetailBias(oneToOne: 5.09), 3)
        XCTAssertEqual(LoupeZoomMath.tiledLevelsOfDetailBias(oneToOne: 0.5), 0)

        let rect = LoupeZoomMath.zoomRect(centeredOn: CGPoint(x: 100, y: 50), scale: 4, viewportSize: CGSize(width: 400, height: 800))
        XCTAssertEqual(rect, CGRect(x: 50, y: -50, width: 100, height: 200))
    }

    func testDoubleTapZoomAnimationGeometry() {
        // Spring starts at rest, rises monotonically and settles by the end of the animation.
        XCTAssertEqual(LoupeZoomMath.springProgress(elapsed: 0), 0)
        let samples = stride(from: 0.0, through: LoupeZoomMath.zoomAnimationDuration, by: 1.0 / 120).map { LoupeZoomMath.springProgress(elapsed: $0) }
        XCTAssertEqual(samples, samples.sorted())
        XCTAssertGreaterThan(LoupeZoomMath.springProgress(elapsed: LoupeZoomMath.zoomAnimationDuration), 0.99)

        // Content smaller than the viewport is centred; larger content can't scroll past its edges.
        let viewport = CGSize(width: 400, height: 800)
        XCTAssertEqual(LoupeZoomMath.clampedOffset(CGPoint(x: 999, y: 999), contentSize: CGSize(width: 400, height: 300), viewport: viewport), CGPoint(x: 0, y: -250))
        XCTAssertEqual(LoupeZoomMath.clampedOffset(CGPoint(x: -50, y: 2000), contentSize: CGSize(width: 2000, height: 1500), viewport: viewport), CGPoint(x: 0, y: 700))
        XCTAssertEqual(LoupeZoomMath.clampedOffset(CGPoint(x: 300, y: 200), contentSize: CGSize(width: 2000, height: 1500), viewport: viewport), CGPoint(x: 300, y: 200))
    }

    func testGridZoomLevelsAndSnapping() {
        let phone = ReviewGridZoom.columnLevels(forWidth: 402)
        XCTAssertEqual(phone, [1, 2, 3, 5, 7])
        XCTAssertEqual(phone[ReviewGridZoom.defaultLevel], 3, "default matches the original phone grid")
        let pad = ReviewGridZoom.columnLevels(forWidth: 1024)
        XCTAssertEqual(pad[ReviewGridZoom.defaultLevel], 6, "default matches the original iPad grid")
        XCTAssertEqual(pad, pad.sorted())
        XCTAssertEqual(Set(pad).count, pad.count)

        // Pinching far out reaches the 1-column grid.
        XCTAssertEqual(phone[ReviewGridZoom.nearestLevel(toColumns: 0.8, levels: phone)], 1)
        XCTAssertEqual(phone[ReviewGridZoom.nearestLevel(toColumns: 1.6, levels: phone)], 2)
        // A small pinch stays put; halfway (on a log scale) between 3 and 5 moves on.
        XCTAssertEqual(phone[ReviewGridZoom.nearestLevel(toColumns: 3.4, levels: phone)], 3)
        XCTAssertEqual(phone[ReviewGridZoom.nearestLevel(toColumns: 4.2, levels: phone)], 5)
        XCTAssertEqual(phone[ReviewGridZoom.nearestLevel(toColumns: 40, levels: phone)], 7)
        XCTAssertEqual(ReviewGridZoom.clamp(9, levels: phone), 4)
        XCTAssertEqual(ReviewGridZoom.clamp(-1, levels: phone), 0)

        XCTAssertEqual(ReviewGridZoom.rubberBand(1.2, min: 0.5, max: 1.5), 1.2)
        XCTAssertLessThan(ReviewGridZoom.rubberBand(3, min: 0.5, max: 1.5), 2)
        XCTAssertGreaterThan(ReviewGridZoom.rubberBand(0.1, min: 0.5, max: 1.5), 0.3)
    }

    func testGridLayoutFramesAndContentHeight() {
        final class Items: NSObject, UICollectionViewDataSource {
            func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int { 20 }
            func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
                collectionView.dequeueReusableCell(withReuseIdentifier: "cell", for: indexPath)
            }
        }
        let layout = ReviewGridLayout()
        layout.level = 2
        let collectionView = UICollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 800), collectionViewLayout: layout)
        collectionView.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "cell")
        let items = Items()
        collectionView.dataSource = items
        collectionView.layoutIfNeeded()
        XCTAssertEqual(layout.columns, 3)
        let side = (402 - 2 * ReviewGridLayout.spacing) / 3
        XCTAssertEqual(layout.frame(at: 7), CGRect(x: side + 2, y: 2 * (side + 2), width: side, height: side))
        XCTAssertEqual(layout.collectionViewContentSize.height, 7 * (side + 2) - 2 + ReviewGridLayout.bottomInset, accuracy: 0.01)
        layout.level = 3
        collectionView.layoutIfNeeded()
        XCTAssertEqual(layout.columns, 5)
        XCTAssertEqual(collectionView.layoutAttributesForItem(at: IndexPath(item: 7, section: 0))?.frame, layout.frame(at: 7, columns: 5))
    }

    func testPinchLaysOutEnoughColumnsForItsTileSize() {
        func count(_ columns: CGFloat, current: Int = 3, margin: CGFloat = 0) -> Int {
            ReviewGridZoom.zoomColumnCount(forColumns: columns, current: current, margin: margin)
        }
        // Tiles `width / 2.5` wide need 3 columns; the third runs off the right edge.
        XCTAssertEqual(count(2.5), 3)
        XCTAssertEqual(count(3), 3)
        XCTAssertEqual(count(3.2), 4)
        XCTAssertEqual(count(0.7), 1)
        // Near a boundary it holds the current count until the pinch is clearly past it.
        XCTAssertEqual(count(3.03, current: 3, margin: 0.06), 3)
        XCTAssertEqual(count(3.1, current: 3, margin: 0.06), 4)
        XCTAssertEqual(count(2.97, current: 4, margin: 0.06), 4)
        XCTAssertEqual(count(2.9, current: 4, margin: 0.06), 3)
        // Big jumps skip straight there.
        XCTAssertEqual(count(6.5, current: 3, margin: 0.06), 7)
    }

    func testPinchLayoutOverflowsThePartialColumnOnTheRight() {
        final class Items: NSObject, UICollectionViewDataSource {
            func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int { 20 }
            func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
                collectionView.dequeueReusableCell(withReuseIdentifier: "cell", for: indexPath)
            }
        }
        let layout = ReviewGridLayout()
        layout.level = 2
        let collectionView = UICollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 800), collectionViewLayout: layout)
        collectionView.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "cell")
        let items = Items()
        collectionView.dataSource = items
        collectionView.layoutIfNeeded()
        layout.zoom = ReviewGridLayout.Zoom(columns: 3, fit: 2.5)
        collectionView.layoutIfNeeded()
        let side = (402 - 1.5 * ReviewGridLayout.spacing) / 2.5
        // Item 2 is the third in the first row: left aligned, partly past the right edge.
        let third = layout.frame(at: 2)
        XCTAssertEqual(third.minX, 2 * (side + 2), accuracy: 0.01)
        XCTAssertGreaterThan(third.maxX, 402)
        XCTAssertEqual(layout.frame(at: 3).minY, side + 2, accuracy: 0.01)
        // At the level itself the zoom is exactly the resting grid.
        layout.zoom = ReviewGridLayout.Zoom(columns: 3, fit: 3)
        XCTAssertEqual(layout.frame(at: 7), layout.frame(at: 7, columns: 3))
    }

    func testThumbnailPixelSizesAreBucketed() {
        XCTAssertEqual(ReviewViewController.bucketedPixelSize(390), 448)
        XCTAssertEqual(ReviewViewController.bucketedPixelSize(10), 64)
        XCTAssertEqual(ReviewViewController.bucketedPixelSize(2000), PhotoStore.minimumThumbnailLongEdgePxCG)
    }

    func testGridShowsThumbnailWhileLoadingAndSkipsSpinnerForCachedPreview() throws {
        let (store, photos) = try makeShoot(count: 1, size: CGSize(width: 1800, height: 1200))
        let photo = try XCTUnwrap(photos.first)
        let pipeline = store.renditions
        let warm = expectation(description: "Thumbnail prefetched")
        pipeline.requestEdited(photo, maxPixelSize: 512) { _ in warm.fulfill() }
        wait(for: [warm], timeout: 5)

        let cell = ReviewThumbnailCell(frame: CGRect(x: 0, y: 0, width: 400, height: 400))
        let spinner = try XCTUnwrap(cell.contentView.subviews.compactMap { $0 as? UIActivityIndicatorView }.first)
        cell.configure(with: photo, pipeline: pipeline, pixelSize: 1536)
        XCTAssertEqual(cell.imageView.image?.cgImage?.width, 512)
        for columns in [1, 2, 3, 4, 5, 7, 3] {
            cell.gridColumns = columns
            XCTAssertEqual(spinner.isAnimating, columns == 3, "Grid has \(columns) columns")
        }
        let finished = NSPredicate { _, _ in !spinner.isAnimating }
        let ready = expectation(for: finished, evaluatedWith: cell)
        wait(for: [ready], timeout: 10)
        XCTAssertEqual(cell.imageView.image?.cgImage?.width, 1536)
        cell.prepareForReuse()
        cell.configure(with: photo, pipeline: pipeline, pixelSize: 1536)
        XCTAssertEqual(cell.imageView.image?.cgImage?.width, 1536)
        XCTAssertFalse(spinner.isAnimating)

        cell.configure(with: photo, pipeline: pipeline, pixelSize: 1792)
        XCTAssertTrue(spinner.isAnimating)
        cell.prepareForReuse()
        XCTAssertFalse(spinner.isAnimating)
        XCTAssertNil(cell.imageView.image)
    }

    func testGridSizesForAspectFillAndLoadsLargeTilesFromProxy() throws {
        let (store, photos) = try makeShoot(count: 1, size: CGSize(width: 1800, height: 1200))
        var photo = try XCTUnwrap(photos.first)
        func size(_ pixels: CGFloat) -> CGFloat {
            ReviewViewController.renditionSize(tilePixels: pixels, photo: photo, limit: 2048)
        }
        XCTAssertEqual(size(10), 64)
        XCTAssertEqual(size(300), 512)
        XCTAssertEqual(size(2000), 2048)
        let target = size(1000)
        XCTAssertEqual(target, 1536)
        let loaded = expectation(description: "Grid image fills the square without upscaling")
        store.renditions.requestEdited(photo, maxPixelSize: target) { image in
            XCTAssertGreaterThanOrEqual(image?.cgImage?.height ?? 0, 1000)
            loaded.fulfill()
        }
        wait(for: [loaded], timeout: 10)
        photo.width = 1200
        photo.height = 1800
        XCTAssertEqual(size(1000), target)
    }
}
