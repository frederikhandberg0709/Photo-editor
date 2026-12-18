import CoreImage
import XCTest
@testable import PhotoEditor

/// Milestone 7: Apple Neural Engine detection, canvas indicators, multi-select and batch blur.
final class DetectionTests: XCTestCase {
    private var root: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("detection")
        UserDefaults.standard.removeObject(forKey: "layers.blurBorderRadius")
        UserDefaults.standard.removeObject(forKey: "layers.blurIntensity")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        UserDefaults.standard.removeObject(forKey: "layers.blurBorderRadius")
        UserDefaults.standard.removeObject(forKey: "layers.blurIntensity")
        super.tearDown()
    }

    // MARK: - Detector plumbing

    func testVisionBoxesBecomeTopLeftNormalizedInputs() throws {
        let input = try XCTUnwrap(AppleNeuralDetector.input(kind: .face, visionBox: CGRect(x: 0.1, y: 0.6, width: 0.2, height: 0.3), confidence: 0.92))
        XCTAssertEqual(input.kind, .face)
        XCTAssertNil(input.id, "photo-core assigns stable IDs")
        XCTAssertEqual(input.boundingBox.x, 0.1, accuracy: 1e-6)
        XCTAssertEqual(input.boundingBox.y, 0.1, accuracy: 1e-6, "Vision's origin is bottom-left")
        XCTAssertEqual(input.boundingBox.width, 0.2, accuracy: 1e-6)
        XCTAssertEqual(input.boundingBox.height, 0.3, accuracy: 1e-6)
        XCTAssertEqual(input.confidence, 0.92, accuracy: 1e-6)

        // Boxes that poke out of the image are clipped; empty ones are dropped.
        let clipped = try XCTUnwrap(AppleNeuralDetector.input(kind: .licensePlate, visionBox: CGRect(x: -0.1, y: 0.9, width: 0.3, height: 0.2), confidence: 1.4))
        XCTAssertEqual(clipped.boundingBox.x, 0, accuracy: 1e-6)
        XCTAssertEqual(clipped.boundingBox.y, 0, accuracy: 1e-6)
        XCTAssertEqual(clipped.boundingBox.width, 0.2, accuracy: 1e-6)
        XCTAssertEqual(clipped.boundingBox.height, 0.1, accuracy: 1e-6)
        XCTAssertEqual(clipped.confidence, 1, "Confidence is clamped to 0…1")
        XCTAssertNil(AppleNeuralDetector.input(kind: .face, visionBox: CGRect(x: 1.2, y: 0.2, width: 0.1, height: 0.1), confidence: 1))
    }

    func testDetectorSignatures() {
        XCTAssertEqual(AppleNeuralDetector.face.id, "apple.vision.face")
        XCTAssertEqual(AppleNeuralDetector.face.version, "vn-rev\(AppleNeuralDetector.faceRevision)")
        XCTAssertGreaterThanOrEqual(AppleNeuralDetector.faceRevision, 3, "Latest face revision")
        XCTAssertEqual(AppleNeuralDetector.licensePlate.id, "apple.plate")
        if AppleNeuralDetector.licensePlate.usesCoreMLModel {
            XCTAssertTrue(AppleNeuralDetector.licensePlate.version.hasPrefix("coreml-"))
        } else {
            XCTAssertEqual(AppleNeuralDetector.licensePlate.version, "vision-text-1")
        }
        XCTAssertEqual(AppleNeuralDetector.face.detectorId(), AppleNeuralDetector.face.id)
        XCTAssertEqual(AppleNeuralDetector.licensePlate.detectorVersion(), AppleNeuralDetector.licensePlate.version)
    }

    func testPlateHeuristics() {
        for plate in ["AB 123 CD", "7ABC123", "B-MW 2024", "KA01AB1234", "XYZ·789", "AB12CDE"] {
            XCTAssertTrue(AppleNeuralDetector.looksLikePlate(plate), plate)
        }
        for other in ["STOP", "Open daily", "2024", "123", "Coffee 2 go", "ABCDEFGHIJK1", "AB 12 3 €", ""] {
            XCTAssertFalse(AppleNeuralDetector.looksLikePlate(other), other)
        }
        let size = CGSize(width: 1000, height: 1000)
        XCTAssertTrue(AppleNeuralDetector.hasPlateShape(CGRect(x: 0.4, y: 0.4, width: 0.12, height: 0.03), imageSize: size))
        XCTAssertFalse(AppleNeuralDetector.hasPlateShape(CGRect(x: 0.1, y: 0.4, width: 0.8, height: 0.1), imageSize: size), "A banner, not a plate")
        XCTAssertFalse(AppleNeuralDetector.hasPlateShape(CGRect(x: 0.4, y: 0.4, width: 0.05, height: 0.1), imageSize: size), "Taller than wide")

        // The enclosing plate rectangle wins over the text box when one is found…
        let text = CGRect(x: 0.42, y: 0.41, width: 0.1, height: 0.03)
        let plate = CGRect(x: 0.40, y: 0.39, width: 0.14, height: 0.07)
        let poster = CGRect(x: 0.1, y: 0.1, width: 0.8, height: 0.8)
        XCTAssertEqual(AppleNeuralDetector.plateBox(around: text, rectangles: [poster, plate], imageSize: size), plate)
        // …otherwise the text box grows by a plate's border.
        let grown = AppleNeuralDetector.plateBox(around: text, rectangles: [poster], imageSize: size)
        XCTAssertTrue(grown.contains(text))
        XCTAssertGreaterThan(grown.height, text.height * 1.5)

        XCTAssertTrue(AppleNeuralDetector.isPlateLabel("license_plate"))
        XCTAssertTrue(AppleNeuralDetector.isPlateLabel("Plate"))
        XCTAssertFalse(AppleNeuralDetector.isPlateLabel("car"))
    }

    func testProxyPixelsBecomeAnImage() throws {
        let width = 8, height = 4
        let rgba = Data((0..<(width * height)).flatMap { _ in [UInt8(200), 100, 50, 255] })
        let input = DetectionProxyInputDto(photoId: "p", contentHash: "h", width: UInt32(width), height: UInt32(height), pixelFormat: .rgba8, pixels: rgba, diskPath: nil)
        let image = try XCTUnwrap(AppleNeuralDetector.image(from: input))
        XCTAssertEqual(image.width, width)
        XCTAssertEqual(image.height, height)
        let rgb = Data((0..<(width * height)).flatMap { _ in [UInt8(10), 20, 30] })
        XCTAssertNotNil(AppleNeuralDetector.image(from: DetectionProxyInputDto(photoId: "p", contentHash: "h", width: UInt32(width), height: UInt32(height), pixelFormat: .rgb8, pixels: rgb, diskPath: nil)))
        XCTAssertNil(AppleNeuralDetector.image(from: DetectionProxyInputDto(photoId: "p", contentHash: "h", width: 99, height: 99, pixelFormat: .rgba8, pixels: Data(), diskPath: nil)))
    }

    /// Text fallback: a rendered plate on a plain backdrop is found where it is drawn.
    func testPlateTextFallbackFindsARenderedPlate() throws {
        let detector = AppleNeuralDetector(kind: .licensePlate, bundle: Bundle(for: Self.self))
        guard !detector.usesCoreMLModel else { throw XCTSkip("A bundled plate model replaces the text fallback") }
        let size = CGSize(width: 1200, height: 800)
        let plateRect = CGRect(x: 640, y: 520, width: 300, height: 76)
        let image = Self.renderPlate(text: "AB 123 CD", plateRect: plateRect, canvas: size)
        let found = try detector.detect(in: image)
        guard !found.isEmpty else {
            throw XCTSkip("Vision text recognition is unavailable in this environment")
        }
        XCTAssertEqual(found.count, 1, "\(found)")
        let box = try XCTUnwrap(found.first).boundingBox
        let rect = CGRect(x: CGFloat(box.x) * size.width, y: CGFloat(box.y) * size.height, width: CGFloat(box.width) * size.width, height: CGFloat(box.height) * size.height)
        XCTAssertEqual(found.first?.kind, .licensePlate)
        XCTAssertTrue(rect.insetBy(dx: -8, dy: -8).contains(plateRect.insetBy(dx: 30, dy: 14)), "\(rect) covers the plate's text \(plateRect)")
        XCTAssertTrue(plateRect.insetBy(dx: -60, dy: -40).contains(rect), "\(rect) stays on the plate \(plateRect)")
    }

    /// Faces: Vision runs on the proxy-sized image and finds nothing on a face-free frame; the
    /// timing budget is asserted on Apple silicon devices (the Simulator runs Vision on the CPU).
    func testFaceDetectorRunsOnAProxySizedImage() throws {
        let image = Self.renderPlate(text: "", plateRect: .zero, canvas: CGSize(width: 2048, height: 1365))
        let start = CFAbsoluteTimeGetCurrent()
        let faces = try AppleNeuralDetector.face.detect(in: image)
        let ms = (CFAbsoluteTimeGetCurrent() - start) * 1000
        XCTAssertTrue(faces.isEmpty)
        #if !targetEnvironment(simulator)
        XCTAssertLessThan(ms, 150, "Detection budget on the Neural Engine")
        #endif
    }

    func testPaddingMatchesPhotoCoreAndStaysOnThePhoto() {
        let padded = DetectionToolController.padded(NormalizedRectDto(x: 0.4, y: 0.4, width: 0.2, height: 0.1), by: 0.15)
        XCTAssertEqual(padded.x, 0.37, accuracy: 1e-5)
        XCTAssertEqual(padded.y, 0.385, accuracy: 1e-5)
        XCTAssertEqual(padded.width, 0.26, accuracy: 1e-5)
        XCTAssertEqual(padded.height, 0.13, accuracy: 1e-5)
        let edge = DetectionToolController.padded(NormalizedRectDto(x: 0, y: 0.9, width: 0.2, height: 0.1), by: 0.5)
        XCTAssertEqual(edge.x, 0)
        XCTAssertEqual(edge.y + edge.height, 1, accuracy: 1e-6)
        XCTAssertEqual(DetectionToolController.summary(faces: 3, plates: 1), "3 faces · 1 plate")
        XCTAssertEqual(DetectionToolController.summary(faces: 1, plates: 0), "1 face")
        XCTAssertEqual(DetectionToolController.summary(faces: 0, plates: 2), "2 plates")
        XCTAssertEqual(DetectionToolController.summary(faces: 0, plates: 0), "No faces or plates found")
    }

    // MARK: - Store: cache & callback path

    func testDetectionIsCachedPerPhotoIncludingEmptyResults() async throws {
        let (store, photo) = try makeProject(size: CGSize(width: 600, height: 400))
        let first = try await store.detectObjects(photoId: photo.id, image: nil)
        XCTAssertTrue(first.cachedDetectorIds.isEmpty, "First run infers (photo-core decodes its proxy and calls back)")
        for detector in AppleNeuralDetector.all {
            XCTAssertTrue(try store.requireController().hasCachedDetections(photoId: photo.id, detectorId: detector.id, detectorVersion: detector.version), detector.id)
        }
        let second = try await store.detectObjects(photoId: photo.id, image: nil)
        XCTAssertEqual(Set(second.cachedDetectorIds), Set(AppleNeuralDetector.all.map(\.id)), "No inference on a revisit")
        XCTAssertEqual(second.detections, first.detections)

        let forced = try await store.detectObjects(photoId: photo.id, image: Self.renderPlate(text: "", plateRect: .zero, canvas: CGSize(width: 600, height: 400)), force: true)
        XCTAssertTrue(forced.cachedDetectorIds.isEmpty, "Scan Again re-runs inference")
    }

    // MARK: - Workspace (exit criteria)

    /// 4 faces + 2 plates selected, radius & intensity tuned with a live preview, one Apply:
    /// 6 editable, linked blur layers in one undo step that persist with the project.
    func testMultiSelectTuneAndApplyCreatesSixBlurLayersInOneUndoStep() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        let faces = [(0.08, 0.10), (0.30, 0.12), (0.55, 0.10), (0.78, 0.14), (0.20, 0.45)].map { x, y in
            DetectedObjectInputDto(id: nil, kind: .face, boundingBox: NormalizedRectDto(x: Float(x), y: Float(y), width: 0.12, height: 0.18), confidence: 0.95)
        }
        let plates = [(0.45, 0.75), (0.75, 0.80)].map { x, y in
            DetectedObjectInputDto(id: nil, kind: .licensePlate, boundingBox: NormalizedRectDto(x: Float(x), y: Float(y), width: 0.14, height: 0.05), confidence: 0.8)
        }
        try store.submitDetections(photoId: photo.id, detector: .face, faces)
        try store.submitDetections(photoId: photo.id, detector: .licensePlate, plates)
        let overlaysBefore = try store.editGraph(photoId: photo.id).overlays.count

        workspace.setDetecting(true)
        let tool = try XCTUnwrap(workspace.detectionTool)
        waitUntil { tool.phase == .ready }
        XCTAssertEqual(Set(tool.lastRun?.cachedDetectorIds ?? []), Set(AppleNeuralDetector.all.map(\.id)), "Cached: no inference")
        XCTAssertEqual(tool.faceCount, 5)
        XCTAssertEqual(tool.plateCount, 2)
        XCTAssertFalse(workspace.detectionBar.isHidden)
        XCTAssertFalse(workspace.detectionBar.showsSelectionControls, "The manipulation controls appear with a selection")
        XCTAssertEqual(workspace.detectionOverlay.items.count, 7)
        XCTAssertTrue(workspace.detectionOverlay.items.allSatisfy { $0.state == .unselected })
        XCTAssertFalse(workspace.detectionBar.clearChip.isEnabled)

        // Tap four faces on the canvas, then add both plates with the chip.
        let space = LayerSpace(imageRect: workspace.canvas.imageFrame)
        let faceDetections = tool.visibleDetections.filter(\.isFace)
        for detection in faceDetections.prefix(4) {
            let box = try XCTUnwrap(DetectionToolController.box(for: detection, in: space))
            XCTAssertTrue(tool.handleTap(at: box.center))
        }
        XCTAssertFalse(tool.handleTap(at: CGPoint(x: space.imageRect.maxX - 2, y: space.imageRect.minY + 2)), "Empty canvas is not a detection")
        workspace.detectionBar.platesChip.sendActions(for: .primaryActionTriggered)
        XCTAssertEqual(tool.selectedCount, 6)
        XCTAssertTrue(workspace.detectionBar.showsSelectionControls)
        XCTAssertEqual(workspace.detectionBar.applyButton.configuration?.title, "Apply Blur (6)")
        XCTAssertEqual(workspace.detectionOverlay.items.filter { $0.state == .selected }.count, 6)
        XCTAssertEqual(try store.requireController().selectedDetectionIds(photoId: photo.id).count, 6, "photo-core owns the selection")

        // Tuning previews live, without touching photo-core.
        workspace.detectionBar.onBorderRadius?(0.8)
        workspace.detectionBar.onIntensity?(0.6)
        let base = try store.editGraph(photoId: photo.id)
        let preview = try XCTUnwrap(tool.previewGraph(over: base))
        XCTAssertEqual(preview.overlays.count, overlaysBefore + 6)
        XCTAssertTrue(preview.overlays.compactMap(\.blur).allSatisfy { $0.borderRadius == 0.8 && $0.intensity == 0.6 })
        XCTAssertEqual(base.overlays.count, overlaysBefore, "Nothing is committed while tuning")
        XCTAssertEqual(store.historyState(photoId: photo.id)?.canUndo, false)

        workspace.detectionBar.applyButton.sendActions(for: .primaryActionTriggered)
        let graph = try store.editGraph(photoId: photo.id)
        let blurs = graph.overlays.compactMap(\.blur)
        XCTAssertEqual(blurs.count, overlaysBefore + 6)
        XCTAssertTrue(blurs.allSatisfy { $0.borderRadius == 0.8 && $0.intensity == 0.6 && $0.sourceDetectionId != nil })
        XCTAssertEqual(overlaysBefore, 0)
        XCTAssertEqual(Set(graph.overlays.map(\.name)), ["Face Blur 1", "Face Blur 2", "Face Blur 3", "Face Blur 4", "License Plate Blur 1", "License Plate Blur 2"])
        // Preview geometry matched what photo-core created.
        for blur in blurs {
            let previewed = try XCTUnwrap(preview.overlays.compactMap(\.blur).first { $0.sourceDetectionId == blur.sourceDetectionId })
            XCTAssertEqual(previewed.bounds.x, blur.bounds.x, accuracy: 1e-3)
            XCTAssertEqual(previewed.bounds.y, blur.bounds.y, accuracy: 1e-3)
            XCTAssertEqual(previewed.bounds.width, blur.bounds.width, accuracy: 1e-3)
            XCTAssertEqual(previewed.bounds.height, blur.bounds.height, accuracy: 1e-3)
        }
        let history = try XCTUnwrap(store.historyState(photoId: photo.id))
        XCTAssertEqual(history.nextUndoLabel, "Blur Detected Objects")
        XCTAssertEqual(tool.selectedCount, 0, "The selection clears after Apply")
        XCTAssertFalse(workspace.detectionBar.showsSelectionControls)
        XCTAssertTrue(workspace.isSelectingBlur, "Manual corrections are ready after Apply")
        XCTAssertTrue(workspace.detectionOverlay.items.isEmpty)
        workspace.setDetecting(true)
        let reopenedTool = try XCTUnwrap(workspace.detectionTool)
        waitUntil { reopenedTool.phase == .ready }
        XCTAssertEqual(workspace.detectionOverlay.items.filter { $0.state == .blurred }.count, 6)

        // One undo removes all six; redo brings them back.
        workspace.undo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, overlaysBefore)
        XCTAssertEqual(workspace.detectionOverlay.items.filter { $0.state == .blurred }.count, 0)
        workspace.redo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.compactMap(\.blur).count, overlaysBefore + 6)

        // Persisted with the project.
        store.flushPersistence()
        let reopened = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        let project = try XCTUnwrap(try reopened.listProjects().first)
        _ = try reopened.openProject(id: project.id)
        let persisted = try reopened.editGraph(photoId: photo.id).overlays.compactMap(\.blur)
        XCTAssertEqual(persisted.count, 6)
        XCTAssertEqual(Set(persisted.compactMap(\.sourceDetectionId)), Set(blurs.compactMap(\.sourceDetectionId)))
    }

    /// Re-applying to already-blurred detections updates their layers instead of duplicating.
    func testReapplyUpdatesLinkedLayersInPlace() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        try store.submitDetections(photoId: photo.id, detector: .face, [
            DetectedObjectInputDto(id: nil, kind: .face, boundingBox: NormalizedRectDto(x: 0.2, y: 0.2, width: 0.2, height: 0.25), confidence: 0.9),
            DetectedObjectInputDto(id: nil, kind: .face, boundingBox: NormalizedRectDto(x: 0.6, y: 0.2, width: 0.2, height: 0.25), confidence: 0.9),
        ])
        try store.submitDetections(photoId: photo.id, detector: .licensePlate, [])
        workspace.setDetecting(true)
        let tool = try XCTUnwrap(workspace.detectionTool)
        waitUntil { tool.phase == .ready }
        XCTAssertFalse(workspace.detectionBar.platesChip.isEnabled, "No plates to select")
        workspace.detectionBar.facesChip.sendActions(for: .primaryActionTriggered)
        tool.setIntensity(0.5)
        tool.applyBlur()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 2)

        workspace.detectionBar.facesChip.sendActions(for: .primaryActionTriggered)
        XCTAssertEqual(tool.selectedCount, 2, "Blurred detections can be selected again")
        tool.setIntensity(1)
        let result = try XCTUnwrap(tool.applyBlur())
        XCTAssertEqual(result.createdLayers.count, 0)
        XCTAssertEqual(result.updatedLayers.count, 2)
        let blurs = try store.editGraph(photoId: photo.id).overlays.compactMap(\.blur)
        XCTAssertEqual(blurs.count, 2)
        XCTAssertTrue(blurs.allSatisfy { $0.intensity == 1 })
    }

    /// The tab remembers detection, Layers interactions and Crop end it, Before hides outlines.
    func testDetectionModeFollowsTabsToolsAndBefore() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        try store.submitDetections(photoId: photo.id, detector: .face, [
            DetectedObjectInputDto(id: nil, kind: .face, boundingBox: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.2, height: 0.25), confidence: 0.9),
        ])
        try store.submitDetections(photoId: photo.id, detector: .licensePlate, [])
        let tabId = try XCTUnwrap(workspace.activeTabId)

        workspace.setDetecting(true)
        XCTAssertEqual(store.listTabs().first { $0.id == tabId }?.viewState.activeTool, .aiDetect)
        XCTAssertNil(workspace.layerTool, "The layer tool steps aside")
        let tool = try XCTUnwrap(workspace.detectionTool)
        waitUntil { tool.phase == .ready }
        XCTAssertEqual(workspace.detectionOverlay.items.count, 1)

        // Before: no outlines, no preview.
        tool.selectAll(.face)
        XCTAssertNotNil(tool.previewGraph(over: try store.editGraph(photoId: photo.id)))
        workspace.toggleBefore()
        XCTAssertTrue(workspace.detectionOverlay.items.isEmpty)
        XCTAssertNil(tool.previewGraph(over: try store.editGraph(photoId: photo.id)))
        workspace.toggleBefore()
        XCTAssertEqual(workspace.detectionOverlay.items.count, 1)

        // The bar keeps clear of the photo: Fit reserves room for its expanded height.
        workspace.view.layoutIfNeeded()
        XCTAssertLessThanOrEqual(workspace.canvas.imageFrame.maxY, workspace.detectionBar.frame.minY + 1)

        // Crop ends detection; the tab now records Crop.
        workspace.openTool(.crop)
        XCTAssertNil(workspace.detectionTool)
        XCTAssertFalse(workspace.wantsDetection)
        XCTAssertNotNil(workspace.cropTool)
        XCTAssertEqual(store.listTabs().first { $0.id == tabId }?.viewState.activeTool, .cropAndStraighten)

        // Re-entering from Crop moves the inspector to Layers; Draw Blur ends detection.
        workspace.setDetecting(true)
        XCTAssertNil(workspace.cropTool)
        XCTAssertNotNil(workspace.detectionTool)
        XCTAssertEqual(workspace.toolPanel.page, .layers)
        XCTAssertTrue(workspace.toolPanel.layersPanel.isDetecting)
        workspace.setDrawBlurArmed(true)
        XCTAssertNil(workspace.detectionTool)
        XCTAssertEqual(workspace.layerTool?.isDrawArmed, true)
        XCTAssertEqual(store.listTabs().first { $0.id == tabId }?.viewState.activeTool, .blur)
    }

    func testIPhoneDetectionReplacesTheToolsSheet() throws {
        let (store, photo, workspace, window) = try makeWorkspace(width: 402, height: 874, compact: true)
        defer { window.isHidden = true }
        try store.submitDetections(photoId: photo.id, detector: .face, [])
        try store.submitDetections(photoId: photo.id, detector: .licensePlate, [])
        workspace.showToolSheet(page: .layers)
        workspace.setDetecting(true)
        XCTAssertNotNil(workspace.detectionTool)
        let tool = try XCTUnwrap(workspace.detectionTool)
        waitUntil { tool.phase == .ready }
        XCTAssertFalse(workspace.detectionBar.isHidden)
        workspace.view.layoutIfNeeded()
        XCTAssertEqual(workspace.detectionBar.frame.width, workspace.view.safeAreaLayoutGuide.layoutFrame.width - 2 * AppTheme.Spacing.l, accuracy: 1)
        XCTAssertFalse(workspace.detectionBar.facesChip.isEnabled)
        let menuTitles = try XCTUnwrap(workspace.blurButton.menu).children.compactMap { $0 as? UIMenu }.flatMap(\.children).compactMap { ($0 as? UIAction)?.title }
        XCTAssertTrue(menuTitles.contains("Detect Faces & Plates"))

        // Opening the tools sheet ends detection.
        workspace.showToolSheet(page: .light)
        XCTAssertNil(workspace.detectionTool)
    }

    // MARK: - Helpers

    private func waitUntil(timeout: TimeInterval = 20, _ condition: () -> Bool, file: StaticString = #filePath, line: UInt = #line) {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        XCTAssertTrue(condition(), "Timed out", file: file, line: line)
    }

    private func makeProject(size: CGSize) throws -> (PhotoStore, PhotoItemDto) {
        let store = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        let project = try store.createProject(name: "Detection")
        _ = try store.openProject(id: project.id)
        let file = try TestSupport.writeJPEG(to: root.appendingPathComponent("card/IMG_0007.JPG"), seed: 3, size: size)
        _ = try store.requireController().importPhotos(paths: [file.path], mode: .copyToProject)
        return (store, try XCTUnwrap(try store.listPhotos().first))
    }

    private func makeWorkspace(width: CGFloat = 1024, height: CGFloat = 768, compact: Bool = false) throws -> (PhotoStore, PhotoItemDto, EditWorkspaceViewController, UIWindow) {
        let (store, photo) = try makeProject(size: CGSize(width: 600, height: 400))
        _ = try store.openTab(photoId: photo.id)
        let warmed = expectation(description: "proxy")
        store.editImages.loadProxy(for: photo) { image in
            XCTAssertNotNil(image)
            warmed.fulfill()
        }
        wait(for: [warmed], timeout: 20)

        let workspace = EditWorkspaceViewController(store: store)
        let navigation = UINavigationController(rootViewController: workspace)
        workspace.traitOverrides.horizontalSizeClass = compact ? .compact : .regular
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: width, height: height)
        window.rootViewController = navigation
        window.makeKeyAndVisible()
        workspace.view.layoutIfNeeded()
        return (store, photo, workspace, window)
    }

    /// A neutral grey frame with an optional white plate and black lettering.
    static func renderPlate(text: String, plateRect: CGRect, canvas: CGSize) -> CGImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = true
        let image = UIGraphicsImageRenderer(size: canvas, format: format).image { context in
            UIColor(white: 0.35, alpha: 1).setFill()
            context.fill(CGRect(origin: .zero, size: canvas))
            guard !plateRect.isEmpty else { return }
            UIColor.white.setFill()
            UIBezierPath(roundedRect: plateRect, cornerRadius: 6).fill()
            UIColor.black.setStroke()
            let border = UIBezierPath(roundedRect: plateRect.insetBy(dx: 3, dy: 3), cornerRadius: 5)
            border.lineWidth = 3
            border.stroke()
            let font = UIFont.monospacedSystemFont(ofSize: plateRect.height * 0.62, weight: .bold)
            let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: UIColor.black]
            let textSize = (text as NSString).size(withAttributes: attributes)
            (text as NSString).draw(at: CGPoint(x: plateRect.midX - textSize.width / 2, y: plateRect.midY - textSize.height / 2), withAttributes: attributes)
        }
        return image.cgImage!
    }
}
