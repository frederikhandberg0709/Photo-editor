import CoreImage
import XCTest
@testable import PhotoEditor

final class CropToolTests: XCTestCase {
    private var root: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("crop")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    private func geometry(crop: NormalizedRectDto = NormalizedRectDto(x: 0, y: 0, width: 1, height: 1), straighten: Float = 0, turns: UInt8 = 0, lock: AspectRatioLockDto? = nil) -> CropAndStraightenDto {
        CropAndStraightenDto(crop: crop, straightenDeg: straighten, quarterTurns: turns, aspectRatioLock: lock)
    }

    private func assertRect(_ a: CGRect, _ b: CGRect, accuracy: CGFloat, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(a.minX, b.minX, accuracy: accuracy, file: file, line: line)
        XCTAssertEqual(a.minY, b.minY, accuracy: accuracy, file: file, line: line)
        XCTAssertEqual(a.width, b.width, accuracy: accuracy, file: file, line: line)
        XCTAssertEqual(a.height, b.height, accuracy: accuracy, file: file, line: line)
    }

    // MARK: - Aspect presets

    func testAspectPresetsRoundTripThroughLocks() {
        for preset in CropAspectPreset.allCases {
            for portrait in preset.hasOrientation ? [false, true] : [false] {
                let identified = CropAspectPreset.identify(preset.lock(portrait: portrait))
                XCTAssertEqual(identified.preset, preset)
                XCTAssertEqual(identified.portrait, portrait, "\(preset)")
            }
        }
        // photo-core's transposed lock after a 90° turn is still recognised.
        XCTAssertEqual(CropAspectPreset.identify(.custom(width: 9, height: 16)).preset, .ratio16x9)
        XCTAssertEqual(CropAspectPreset.identify(.custom(width: 3, height: 2)).preset, .ratio3x2)
        XCTAssertNil(CropAspectPreset.identify(.ratio4x5).preset, "No preset button for 4:5")
        XCTAssertEqual(AspectRatioLockDto.original.pixelRatio(orientedAspect: 1.5), 1.5)
        XCTAssertEqual(AspectRatioLockDto.custom(width: 2, height: 3).pixelRatio(orientedAspect: 1.5), 2.0 / 3.0, accuracy: 1e-6)
    }

    // MARK: - Crop space

    func testFrameMatchesPhotoCoreAndRoundTripsThroughTheRequestedRect() {
        let size = CGSize(width: 6000, height: 4000)
        let tilted = geometry(crop: NormalizedRectDto(x: 0.1, y: 0.15, width: 0.6, height: 0.5), straighten: 8)
        let space = CropSpace(sourceSize: size, geometry: tilted)
        let frame = space.frame(for: tilted)
        XCTAssertTrue(space.isValid(frame), "The safe-clamped frame never shows empty corners")

        // Writing the frame back makes photo-core render exactly that frame.
        var written = tilted
        written.crop = space.requestedCrop(for: frame)
        let safe = computeSafeCropTransform(sourceWidth: 6000, sourceHeight: 4000, geometry: written)
        XCTAssertEqual(safe.inscribedScale, 1, accuracy: 1e-4)
        assertRect(space.frame(for: written), frame, accuracy: 0.05)

        // Straightening a full-frame crop shrinks it (zooms in) instead of exposing corners.
        let level = CropSpace(sourceSize: size, quarterTurns: 0, straightenDeg: 0)
        let full = level.frame(for: geometry())
        assertRect(full, CGRect(x: -3000, y: -2000, width: 6000, height: 4000), accuracy: 0.01)
        let straightened = geometry(straighten: 10)
        let turnedSpace = CropSpace(sourceSize: size, geometry: straightened)
        let inscribed = turnedSpace.frame(for: straightened)
        XCTAssertLessThan(inscribed.width, 6000)
        XCTAssertEqual(inscribed.width / inscribed.height, 1.5, accuracy: 0.002, "Aspect is kept")
        XCTAssertTrue(turnedSpace.isValid(inscribed))
        XCTAssertFalse(turnedSpace.isValid(full), "A level full frame doesn't fit a tilted photo")
    }

    func testQuarterTurnsSwapTheFrameSpace() {
        let space = CropSpace(sourceSize: CGSize(width: 6000, height: 4000), quarterTurns: 1, straightenDeg: 0)
        XCTAssertEqual(space.turnedSize, CGSize(width: 4000, height: 6000))
        assertRect(space.frame(for: geometry(turns: 1)), CGRect(x: -2000, y: -3000, width: 4000, height: 6000), accuracy: 0.01)
    }

    func testSourceTransformPlacesThePhotoInFrameSpace() {
        let size = CGSize(width: 600, height: 400)
        for turns in UInt8(0)...3 {
            let space = CropSpace(sourceSize: size, quarterTurns: turns, straightenDeg: 7)
            // A half-resolution proxy: CI y-up, so the top-left pixel corner is (0, height).
            let transform = space.sourceToFrameSpace(imageSize: CGSize(width: 300, height: 200))
            let topLeft = CGPoint(x: 0, y: 200).applying(transform)
            let expected: CGPoint
            switch turns {
            case 1: expected = space.toFrameSpace(CGPoint(x: 400, y: 0)) // clockwise: top-left → top-right
            case 2: expected = space.toFrameSpace(CGPoint(x: 600, y: 400))
            case 3: expected = space.toFrameSpace(CGPoint(x: 0, y: 600))
            default: expected = space.toFrameSpace(.zero)
            }
            XCTAssertEqual(topLeft.x, expected.x, accuracy: 1e-6, "turns \(turns)")
            XCTAssertEqual(topLeft.y, expected.y, accuracy: 1e-6, "turns \(turns)")
            // D ↔ Q are inverse.
            let q = CGPoint(x: 123, y: 45)
            let roundTrip = space.toTurned(space.toFrameSpace(q))
            XCTAssertEqual(roundTrip.x, q.x, accuracy: 1e-9)
            XCTAssertEqual(roundTrip.y, q.y, accuracy: 1e-9)
        }
    }

    func testFreeResizeStopsAtThePhotoAndKeepsAMinimumSize() {
        let space = CropSpace(sourceSize: CGSize(width: 6000, height: 4000), quarterTurns: 0, straightenDeg: 0)
        let start = CGRect(x: -1000, y: -1000, width: 2000, height: 2000)
        // Dragging the bottom-right corner far out stops at the photo's corner.
        let grown = space.resized(start, handle: .bottomRight, delta: CGVector(dx: 10_000, dy: 10_000), ratio: nil, minimumSide: 100)
        XCTAssertEqual(grown.maxX, 3000, accuracy: 0.1)
        XCTAssertEqual(grown.maxY, 2000, accuracy: 0.1)
        XCTAssertEqual(grown.minX, -1000, accuracy: 1e-6, "The opposite corner is the anchor")
        // A diagonal drag against one edge keeps sliding along the other axis.
        let slid = space.resized(start, handle: .bottomRight, delta: CGVector(dx: 500, dy: 10_000), ratio: nil, minimumSide: 100)
        XCTAssertEqual(slid.maxX, 1500, accuracy: 0.1)
        XCTAssertEqual(slid.maxY, 2000, accuracy: 0.1)
        // Collapsing the frame stops at the minimum side.
        let tiny = space.resized(start, handle: .leftEdge, delta: CGVector(dx: 5000, dy: 0), ratio: nil, minimumSide: 100)
        XCTAssertEqual(tiny.width, 100, accuracy: 1e-6)
        XCTAssertEqual(tiny.maxX, start.maxX, accuracy: 1e-6)
    }

    func testLockedResizeKeepsTheRatioInsideATiltedPhoto() {
        let size = CGSize(width: 6000, height: 4000)
        let tilted = geometry(straighten: -12, lock: .ratio16x9)
        let space = CropSpace(sourceSize: size, geometry: tilted)
        let start = CGRect(x: -800, y: -450, width: 1600, height: 900)
        let ratio = AspectRatioLockDto.ratio16x9.pixelRatio(orientedAspect: space.turnedAspect)
        for handle in CropHandle.all {
            let frame = space.resized(start, handle: handle, delta: CGVector(dx: 9000, dy: 7000), ratio: ratio, minimumSide: 50)
            XCTAssertEqual(frame.width / frame.height, 16.0 / 9.0, accuracy: 1e-3, "\(handle)")
            XCTAssertTrue(space.isValid(frame), "\(handle) stays inside the tilted photo")
        }
    }

    func testMovingTheFrameStopsAtTheEdges() {
        let space = CropSpace(sourceSize: CGSize(width: 6000, height: 4000), quarterTurns: 0, straightenDeg: 0)
        let start = CGRect(x: -1000, y: -1000, width: 2000, height: 2000)
        let moved = space.moved(start, by: CGVector(dx: -50_000, dy: 300))
        XCTAssertEqual(moved.minX, -3000, accuracy: 0.1)
        XCTAssertEqual(moved.minY, -700, accuracy: 0.1)
        XCTAssertEqual(moved.size, start.size)
    }

    func testDisplayFitsAndGlidesTheFrame() {
        let frame = CGRect(x: -300, y: -100, width: 600, height: 200)
        let area = CGRect(x: 20, y: 80, width: 400, height: 600)
        let fit = CropDisplay.fit(frame, in: area)
        let shown = fit.toView(frame)
        XCTAssertEqual(shown.width, 400, accuracy: 1e-6)
        XCTAssertEqual(shown.midX, area.midX, accuracy: 1e-6)
        XCTAssertEqual(shown.midY, area.midY, accuracy: 1e-6)
        let other = CropDisplay(scale: 0.25, offset: CGPoint(x: 10, y: 10))
        XCTAssertEqual(CropDisplay.interpolate(other, fit, frame: frame, progress: 0), other)
        let end = CropDisplay.interpolate(other, fit, frame: frame, progress: 1)
        XCTAssertEqual(end.scale, fit.scale, accuracy: 1e-9)
        XCTAssertEqual(end.offset.x, fit.offset.x, accuracy: 1e-9)
    }

    func testOverlayHitTestingFindsHandles() {
        let overlay = CropOverlayView(frame: CGRect(x: 0, y: 0, width: 400, height: 400))
        overlay.apply(frameRect: CGRect(x: 100, y: 100, width: 200, height: 150), fineGrid: false, interacting: false, pixelSize: nil)
        XCTAssertEqual(overlay.handle(at: CGPoint(x: 96, y: 104)), .topLeft)
        XCTAssertEqual(overlay.handle(at: CGPoint(x: 305, y: 255)), .bottomRight)
        XCTAssertEqual(overlay.handle(at: CGPoint(x: 200, y: 98)), .topEdge)
        XCTAssertEqual(overlay.handle(at: CGPoint(x: 302, y: 175)), .rightEdge)
        XCTAssertEqual(overlay.handle(at: CGPoint(x: 200, y: 175)), .move)
    }

    // MARK: - Gestures & workspace

    private func makeWorkspace(width: CGFloat = 1024, height: CGFloat = 768, compact: Bool = false) throws -> (PhotoStore, PhotoItemDto, EditWorkspaceViewController, UIWindow) {
        let store = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        let project = try store.createProject(name: "Crop")
        _ = try store.openProject(id: project.id)
        let file = try TestSupport.writeJPEG(to: root.appendingPathComponent("card/IMG_0001.JPG"), seed: 3, size: CGSize(width: 300, height: 200))
        _ = try store.requireController().importPhotos(paths: [file.path], mode: .copyToProject)
        let photo = try XCTUnwrap(try store.listPhotos().first)
        _ = try store.openTab(photoId: photo.id)
        let warmed = expectation(description: "proxy")
        store.editImages.loadProxy(for: photo) { image in
            XCTAssertNotNil(image)
            warmed.fulfill()
        }
        wait(for: [warmed], timeout: 20)

        let workspace = EditWorkspaceViewController(store: store)
        let navigation = UINavigationController(rootViewController: workspace)
        if compact { workspace.traitOverrides.horizontalSizeClass = .compact }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: width, height: height)
        window.rootViewController = navigation
        window.makeKeyAndVisible()
        workspace.view.layoutIfNeeded()
        return (store, photo, workspace, window)
    }

    func testSliderDragIsOneUndoStep() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.light)
        let panel = workspace.toolPanel.lightPanel
        let before = try XCTUnwrap(workspace.canvas.content?.after)

        panel.onBegin?("Exposure")
        var values = panel.values
        for step in 1...20 {
            values.exposureEv = Float(step) * 0.05
            panel.onChange?(values)
        }
        XCTAssertEqual(store.historyState(photoId: photo.id)?.hasActiveGesture, true)
        XCTAssertFalse(workspace.canvas.content?.after === before, "Each scrub step redraws the canvas")
        panel.onEnd?()

        let history = try XCTUnwrap(store.historyState(photoId: photo.id))
        XCTAssertEqual(history.undoCount, 1, "One drag = one undo entry")
        XCTAssertEqual(history.nextUndoLabel, "Exposure")
        XCTAssertFalse(history.hasActiveGesture)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).sourceAdjustments?.lightAndColor.exposureEv ?? 0, 1, accuracy: 1e-6)

        // Double-tap reset is its own labelled step; Undo brings the drag's value back.
        var reset = panel.values
        reset.exposureEv = 0
        panel.onSet?(reset, "Reset Exposure")
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Reset Exposure")
        workspace.undo()
        XCTAssertEqual(panel.values.exposureEv, 1, accuracy: 1e-6, "Sliders follow undo")
    }

    func testCropModeStraightenAndHandleDragsAreSingleUndoSteps() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.crop)
        let tool = try XCTUnwrap(workspace.cropTool, "Crop page enters crop mode")
        XCTAssertNotNil(workspace.canvas.cropPresentation)
        XCTAssertEqual(store.listTabs().first?.viewState.activeTool, .cropAndStraighten, "The tab remembers its tool")

        // Straighten: many dial steps, one undo entry, the frame zooms in to stay inside.
        let fullFrame = tool.frame
        tool.beginStraighten()
        for step in 1...10 { tool.changeStraighten(Float(step) * 0.5) }
        tool.endStraighten()
        XCTAssertEqual(store.historyState(photoId: photo.id)?.undoCount, 1)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Straighten")
        XCTAssertEqual(tool.geometry.straightenDeg, 5, accuracy: 1e-5)
        XCTAssertLessThan(tool.frame.width, fullFrame.width)

        // A corner drag through the overlay: one more undo entry, a smaller crop.
        let overlay = workspace.view.subviews.compactMap { $0 as? CropOverlayView }.first
        let cropOverlay = try XCTUnwrap(overlay)
        let frameOnScreen = cropOverlay.frameRect
        XCTAssertGreaterThan(frameOnScreen.width, 0)
        cropOverlay.onBegin?(.bottomRight)
        cropOverlay.onChange?(CGVector(dx: -40, dy: -20))
        cropOverlay.onChange?(CGVector(dx: -80, dy: -60))
        cropOverlay.onEnd?()
        XCTAssertEqual(store.historyState(photoId: photo.id)?.undoCount, 2)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Crop")
        let crop = try store.editGraph(photoId: photo.id).sourceAdjustments!.geometry
        XCTAssertLessThan(crop.crop.width, 1)
        XCTAssertLessThan(crop.crop.height, 1)
        XCTAssertTrue(tool.isInteracting == false)

        // 90° rotate turns the frame space.
        tool.rotate(clockwise: true)
        XCTAssertEqual(tool.geometry.quarterTurns, 1)

        // Done leaves crop mode and the canvas shows the cropped, rotated result.
        workspace.finishCrop()
        XCTAssertNil(workspace.cropTool)
        XCTAssertNil(workspace.canvas.cropPresentation)
        let content = try XCTUnwrap(workspace.canvas.content)
        let graph = try store.editGraph(photoId: photo.id)
        let expected = EditPreviewRenderer.render(source: CIImage(cgImage: try XCTUnwrap(store.editImages.cachedProxy(photoId: photo.id))), graph: graph)
        XCTAssertEqual(content.pixelSize, expected.size)
        XCTAssertGreaterThan(content.pixelSize.height, content.pixelSize.width * 0.5, "Rotated a quarter turn")
    }

    func testAspectPresetFitsTheCropAndUndoRestoresIt() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.crop)
        let tool = try XCTUnwrap(workspace.cropTool)
        tool.setAspect(.square, portrait: false)
        XCTAssertEqual(tool.frame.width, tool.frame.height, accuracy: 1)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).sourceAdjustments?.geometry.aspectRatioLock, .square)
        workspace.undo()
        XCTAssertNil(try store.editGraph(photoId: photo.id).sourceAdjustments?.geometry.aspectRatioLock)
        XCTAssertEqual(tool.frame.width / tool.frame.height, 1.5, accuracy: 0.01, "The crop tool follows undo")
    }

    func testCompactToolsOpenInADetentSheet() throws {
        let (_, _, workspace, window) = try makeWorkspace(width: 402, height: 874, compact: true)
        defer { window.isHidden = true }
        XCTAssertEqual(workspace.traitCollection.horizontalSizeClass, .compact)
        workspace.showToolSheet(page: .crop)
        let sheet = try XCTUnwrap(workspace.presentedViewController as? EditToolSheetViewController)
        XCTAssertEqual(sheet.sheetPresentationController?.detents.count, 2)
        XCTAssertEqual(sheet.sheetPresentationController?.largestUndimmedDetentIdentifier, .medium, "Canvas stays live behind the sheet")
        XCTAssertEqual(sheet.panel.pages, [.light, .crop, .layers])
        XCTAssertNotNil(workspace.cropTool, "Crop mode runs while the sheet shows Crop")
        workspace.hideToolSheet(animated: false)
        XCTAssertNil(workspace.cropTool)
    }
}
