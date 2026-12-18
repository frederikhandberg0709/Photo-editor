import CoreImage
import XCTest
@testable import PhotoEditor

final class LayerToolTests: XCTestCase {
    private var root: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("layers")
        resetBlurDefaults()
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        resetBlurDefaults()
        super.tearDown()
    }

    /// New regions use the last chosen radius/intensity (persisted); start from the defaults.
    private func resetBlurDefaults() {
        UserDefaults.standard.removeObject(forKey: "layers.blurBorderRadius")
        UserDefaults.standard.removeObject(forKey: "layers.blurIntensity")
        UserDefaults.standard.removeObject(forKey: "layers.blurShape")
        UserDefaults.standard.removeObject(forKey: "layers.pixelated")
        UserDefaults.standard.removeObject(forKey: "layers.brushWidth")
        for shape in LayerToolController.shapes {
            UserDefaults.standard.removeObject(forKey: "layers.blurSize.\(shape)")
        }
    }

    private let space = LayerSpace(imageRect: CGRect(x: 100, y: 50, width: 600, height: 400))

    private func assertPoint(_ a: CGPoint, _ b: CGPoint, accuracy: CGFloat = 0.01, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(a.x, b.x, accuracy: accuracy, file: file, line: line)
        XCTAssertEqual(a.y, b.y, accuracy: accuracy, file: file, line: line)
    }

    // MARK: - Geometry

    func testBoxAndBoundsRoundTrip() {
        let bounds = NormalizedRectDto(x: 0.2, y: 0.1, width: 0.3, height: 0.5)
        let box = space.box(bounds: bounds, rotationDeg: 30)
        assertPoint(box.center, CGPoint(x: 100 + 0.35 * 600, y: 50 + 0.35 * 400))
        XCTAssertEqual(box.size.width, 180, accuracy: 1e-4)
        XCTAssertEqual(box.size.height, 200, accuracy: 1e-4)
        let back = space.bounds(for: box)
        XCTAssertEqual(back.x, bounds.x, accuracy: 1e-5)
        XCTAssertEqual(back.y, bounds.y, accuracy: 1e-5)
        XCTAssertEqual(back.width, bounds.width, accuracy: 1e-5)
        XCTAssertEqual(back.height, bounds.height, accuracy: 1e-5)
        XCTAssertEqual(LayerSpace.degrees(box.rotation), 30, accuracy: 1e-4)
        XCTAssertEqual(LayerSpace.degrees(.pi * 1.5), -90, accuracy: 1e-4, "Normalized to -180…180 like photo-core")

        // Clockwise on screen, like photo-core's rotation_deg: the local +x axis points down-right.
        let local = box.toView(CGPoint(x: 10, y: 0))
        XCTAssertGreaterThan(local.y, box.center.y)
        assertPoint(box.toLocal(local), CGPoint(x: 10, y: 0), accuracy: 1e-6)
    }

    func testCornerResizeKeepsTheOppositeCornerEvenWhenRotated() {
        for degrees: Float in [0, 25, -60] {
            let start = space.box(bounds: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.3, height: 0.3), rotationDeg: degrees)
            let anchor = space.handlePoint(.resize(x: -1, y: -1), of: start)
            let resized = space.resized(start, handle: .resize(x: 1, y: 1), translation: CGVector(dx: 20, dy: 10), aspectLocked: false)
            assertPoint(space.handlePoint(.resize(x: -1, y: -1), of: resized), anchor, accuracy: 1e-3)
            XCTAssertEqual(resized.rotation, start.rotation)
            XCTAssertNotEqual(resized.size, start.size)
        }
        // Unrotated: the size follows the finger exactly.
        let start = space.box(bounds: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.3, height: 0.3), rotationDeg: 0)
        let resized = space.resized(start, handle: .resize(x: 1, y: 0), translation: CGVector(dx: 30, dy: 50), aspectLocked: false)
        XCTAssertEqual(resized.size.width, start.size.width + 30, accuracy: 1e-4)
        XCTAssertEqual(resized.size.height, start.size.height, accuracy: 1e-4, "An edge handle only moves its own side")
    }

    func testAspectLockedResizeKeepsTheRatio() {
        let start = space.box(bounds: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.2, height: 0.1), rotationDeg: 10)
        let ratio = start.size.width / start.size.height
        for handle in LayerHandle.corners + LayerHandle.edges {
            let resized = space.resized(start, handle: handle, translation: CGVector(dx: 25, dy: -12), aspectLocked: true)
            XCTAssertEqual(resized.size.width / resized.size.height, ratio, accuracy: 1e-3, "\(handle)")
        }
    }

    func testResizeStopsAtThePhotoEdgeAndTheFreeAxisSlides() {
        let start = space.box(bounds: NormalizedRectDto(x: 0.7, y: 0.4, width: 0.2, height: 0.2), rotationDeg: 0)
        let resized = space.resized(start, handle: .resize(x: 1, y: 1), translation: CGVector(dx: 500, dy: 40), aspectLocked: false)
        XCTAssertTrue(space.contains(resized))
        XCTAssertEqual(resized.center.x + resized.size.width / 2, space.imageRect.maxX, accuracy: 0.05, "Stops at the right edge")
        XCTAssertEqual(resized.size.height, start.size.height + 40, accuracy: 0.05, "Height still follows the finger")

        // Never smaller than the minimum, never inverted.
        let shrunk = space.resized(start, handle: .resize(x: 1, y: 1), translation: CGVector(dx: -1000, dy: -1000), aspectLocked: false)
        XCTAssertEqual(shrunk.size.width, space.minimumSize.width, accuracy: 1e-4)
        XCTAssertEqual(shrunk.size.height, space.minimumSize.height, accuracy: 1e-4)
    }

    func testMoveAndTransformStayInsideThePhoto() {
        let start = space.box(bounds: NormalizedRectDto(x: 0.4, y: 0.4, width: 0.2, height: 0.2), rotationDeg: 0)
        let moved = space.moved(start, by: CGVector(dx: 10_000, dy: -10_000))
        XCTAssertTrue(space.contains(moved))
        XCTAssertEqual(space.bounds(for: moved).x, 0.8, accuracy: 1e-5)
        XCTAssertEqual(space.bounds(for: moved).y, 0, accuracy: 1e-5)

        let grown = space.transformed(start, translation: .zero, scale: 50, rotation: 0.3)
        XCTAssertTrue(space.contains(grown))
        XCTAssertEqual(grown.size.width / grown.size.height, start.size.width / start.size.height, accuracy: 1e-4, "Pinch scales uniformly")
        XCTAssertEqual(grown.rotation, 0.3, accuracy: 1e-6)
        let tiny = space.transformed(start, translation: .zero, scale: 0.001, rotation: 0)
        XCTAssertGreaterThanOrEqual(tiny.size.width, space.minimumSize.width - 1e-4)
    }

    func testHandleHitTesting() {
        let box = space.box(bounds: NormalizedRectDto(x: 0.25, y: 0.25, width: 0.5, height: 0.5), rotationDeg: 0)
        let all = LayerHandleSet(edges: true, rotate: true)
        XCTAssertEqual(space.handle(at: CGPoint(x: box.center.x - box.size.width / 2 - 4, y: box.center.y - box.size.height / 2 - 3), of: box, handles: all), .resize(x: -1, y: -1))
        XCTAssertEqual(space.handle(at: CGPoint(x: box.center.x + box.size.width / 2 + 2, y: box.center.y), of: box, handles: all), .resize(x: 1, y: 0))
        XCTAssertEqual(space.handle(at: space.handlePoint(.rotate, of: box), of: box, handles: all), .rotate)
        XCTAssertEqual(space.handle(at: box.center, of: box, handles: all), .move)
        XCTAssertNil(space.handle(at: CGPoint(x: 5, y: 5), of: box, handles: all))
        // Without edge handles (locked placed image) the edge midpoint is just the body.
        let cornersOnly = LayerHandleSet(edges: false, rotate: false)
        XCTAssertEqual(space.handle(at: CGPoint(x: box.center.x + box.size.width / 2 - 2, y: box.center.y), of: box, handles: cornersOnly), .move)
        XCTAssertNil(space.handle(at: space.handlePoint(.rotate, of: box), of: box, handles: cornersOnly))
    }

    func testRotationKnobSnapsToQuarterTurns() {
        let center = CGPoint(x: 0, y: 0)
        XCTAssertEqual(LayerSpace.rotation(pointingAt: CGPoint(x: 0, y: -50), center: center).angle, 0, accuracy: 1e-6)
        let right = LayerSpace.rotation(pointingAt: CGPoint(x: 50, y: 1.5), center: center)
        XCTAssertTrue(right.snapped)
        XCTAssertEqual(right.angle, .pi / 2, accuracy: 1e-6, "Pointing right = a clockwise quarter turn")
        let free = LayerSpace.rotation(pointingAt: CGPoint(x: 50, y: -50), center: center)
        XCTAssertFalse(free.snapped)
        XCTAssertEqual(free.angle, .pi / 4, accuracy: 1e-6)
    }

    func testDrawnBoxIsClippedAndHasAMinimumSize() {
        let drawn = space.drawnBox(from: CGPoint(x: 650, y: 400), to: CGPoint(x: 900, y: 30))
        XCTAssertTrue(space.contains(drawn))
        XCTAssertEqual(drawn.center.x + drawn.size.width / 2, 700, accuracy: 1e-4)
        XCTAssertEqual(drawn.center.y - drawn.size.height / 2, 50, accuracy: 1e-4)
        let dot = space.drawnBox(from: CGPoint(x: 300, y: 200), to: CGPoint(x: 301, y: 200))
        XCTAssertEqual(dot.size.width, space.minimumSize.width, accuracy: 1e-4)
        XCTAssertEqual(dot.rotation, 0)
    }

    func testPlacedImageBoundsKeepTheAssetAspectInPixels() throws {
        let canvas = CGSize(width: 3000, height: 2000)
        let bounds = try XCTUnwrap(LayerToolController.placedImageBounds(assetSize: CGSize(width: 400, height: 100), canvasSize: canvas))
        let pixelAspect = CGFloat(bounds.width) * canvas.width / (CGFloat(bounds.height) * canvas.height)
        XCTAssertEqual(pixelAspect, 4, accuracy: 1e-3)
        XCTAssertEqual(CGFloat(bounds.width) * canvas.width, 900, accuracy: 0.5, "30 % of the photo's width")
        XCTAssertEqual(bounds.x + bounds.width / 2, 0.5, accuracy: 1e-6, "Centred")
        XCTAssertNil(LayerToolController.placedImageBounds(assetSize: .zero, canvasSize: canvas))
    }

    func testEditPanelMapsLayerToolsToTheLayersPage() {
        XCTAssertEqual(EditPanelPage(tool: .blur), .layers)
        XCTAssertEqual(EditPanelPage(tool: .placedImage), .layers)
        XCTAssertEqual(EditPanelPage(tool: .cropAndStraighten), .crop)
        XCTAssertEqual(EditPanelPage(tool: .lightAndColor), .light)
    }

    // MARK: - Workspace

    private func makeWorkspace(width: CGFloat = 1024, height: CGFloat = 768, compact: Bool = false) throws -> (PhotoStore, PhotoItemDto, EditWorkspaceViewController, UIWindow) {
        let store = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        let project = try store.createProject(name: "Layers")
        _ = try store.openProject(id: project.id)
        let file = try TestSupport.writeJPEG(to: root.appendingPathComponent("card/IMG_0001.JPG"), seed: 5, size: CGSize(width: 300, height: 200))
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
        workspace.traitOverrides.horizontalSizeClass = compact ? .compact : .regular
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: width, height: height)
        window.rootViewController = navigation
        window.makeKeyAndVisible()
        workspace.view.layoutIfNeeded()
        return (store, photo, workspace, window)
    }

    /// Lets queued main-queue work (e.g. `editsDidChange` notifications) run.
    private func flushMainQueue() {
        let flushed = expectation(description: "main queue")
        DispatchQueue.main.async { flushed.fulfill() }
        wait(for: [flushed], timeout: 2)
    }

    private func writeLogo(_ name: String = "Station Logo.png", size: CGSize = CGSize(width: 80, height: 40)) throws -> URL {
        let url = root.appendingPathComponent(name)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = false
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            UIColor(red: 0.9, green: 0.1, blue: 0.2, alpha: 0.8).setFill()
            context.cgContext.fillEllipse(in: CGRect(origin: .zero, size: size).insetBy(dx: 4, dy: 4))
            UIColor.white.setFill()
            context.fill(CGRect(x: size.width * 0.4, y: size.height * 0.3, width: size.width * 0.2, height: size.height * 0.4))
        }
        try XCTUnwrap(image.pngData()).write(to: url)
        return url
    }

    func testBlurDockEditsTheTappedRegionWithoutAddingAnotherLayer() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        XCTAssertNil(workspace.blurButton.menu)
        workspace.blurButton.sendActions(for: .primaryActionTriggered)
        XCTAssertTrue(workspace.isSelectingBlur)
        XCTAssertFalse(workspace.toolPanel.layersPanel.isHidden)
        let tool = try XCTUnwrap(workspace.layerTool)
        let slider = workspace.intensitySlider
        slider.accessibilityIncrement()
        let frame = workspace.canvas.imageFrame
        let first = CGPoint(x: frame.midX - frame.width / 4, y: frame.midY)
        XCTAssertTrue(tool.handleTap(at: first))
        let firstID = try XCTUnwrap(tool.selectedLayerId)
        XCTAssertEqual(tool.selectedLayer?.blur?.intensity, 0.8)
        XCTAssertTrue(tool.handleTap(at: CGPoint(x: frame.midX + frame.width / 4, y: frame.midY)))
        XCTAssertTrue(tool.handleTap(at: first))
        XCTAssertEqual(tool.selectedLayerId, firstID)
        slider.accessibilityDecrement()
        let graph = try store.editGraph(photoId: photo.id)
        XCTAssertEqual(graph.overlays.count, 2)
        XCTAssertEqual(graph.layer(id: firstID)?.blur?.intensity, 0.75)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.undoCount, 3)
        workspace.undo()
        XCTAssertEqual(slider.value, 0.8, accuracy: 0.001)
        workspace.setDrawBlurArmed(false)
        XCTAssertFalse(workspace.toolDock.isHidden)
        XCTAssertFalse(workspace.toolPanel.layersPanel.stylePicker.isHidden)
    }

    func testPixelationAppliesToNewAndSelectedBlursAndUndoesIndependently() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        workspace.selectBlur(.circle)
        let tool = try XCTUnwrap(workspace.layerTool)
        let menu = try XCTUnwrap(workspace.styleButton.menu)
        XCTAssertEqual(menu.children.compactMap { ($0 as? UIAction)?.title }, ["Gaussian", "Pixelated"])
        tool.choosePixelation(true)
        let frame = workspace.canvas.imageFrame
        XCTAssertTrue(tool.handleTap(at: CGPoint(x: frame.midX, y: frame.midY)))
        let first = try XCTUnwrap(tool.selectedLayer)
        XCTAssertEqual(first.blur?.pixelated, true)
        tool.choosePixelation(false)
        XCTAssertEqual(tool.selectedLayer?.blur?.pixelated, false)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Change Blur Style")
        workspace.undo()
        XCTAssertEqual(tool.selectedLayer, first)
        workspace.setDrawBlurArmed(false)
        let picker = workspace.toolPanel.layersPanel.stylePicker
        XCTAssertEqual(picker.selectedSegmentIndex, 1)
        picker.selectedSegmentIndex = 0
        picker.sendActions(for: .valueChanged)
        XCTAssertEqual(tool.selectedLayer?.blur?.pixelated, false)
        XCTAssertEqual(tool.selectedLayer?.blur?.bounds, first.blur?.bounds)
        XCTAssertEqual(tool.selectedLayer?.blur?.shape, .circle)
    }

    func testPixelatedPreviewUsesSquareBlockMeans() throws {
        var data = Data()
        for _ in 0..<87 {
            for x in 0..<128 {
                data.append(contentsOf: [UInt8(x), 0, x % 5 == 0 ? 250 : 0, 255])
            }
        }
        let size = CGSize(width: 128, height: 87)
        let source = CIImage(bitmapData: data, bytesPerRow: 512, size: size, format: .RGBA8, colorSpace: nil)
        let blur = BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.25, y: 0.25, width: 0.75, height: 0.75),
                                      borderRadius: 0, intensity: 1, rotationDeg: 0, sourceDetectionId: nil, pixelated: true)
        let preview = EditPreviewRenderer.composite(blur: blur, over: source, size: size)
        let pixels = RenderContext.shared.renderRGBA8(preview, width: 128, height: 87)
        for x in 40...44 {
            let i = (43 * 128 + x) * 4
            XCTAssertEqual(Int(pixels[i]), 42, accuracy: 1)
            XCTAssertEqual(Int(pixels[i + 2]), 50, accuracy: 1)
        }
        XCTAssertEqual(Int(pixels[(43 * 128 + 45) * 4]), 47, accuracy: 1)
        XCTAssertEqual(Int(pixels[(43 * 128 + 10) * 4 + 2]), 250, accuracy: 1)
    }

    func testCirclePickerRepeatedPlacementAndShapeUndo() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        let tool = try XCTUnwrap(workspace.layerTool)
        let picker = workspace.toolPanel.layersPanel.shapePicker
        workspace.selectBlur(.circle)
        XCTAssertEqual(workspace.toolPanel.alpha, 1)
        XCTAssertFalse(workspace.toolDock.isUserInteractionEnabled)
        XCTAssertEqual(workspace.selectionButton.configuration?.title, "Circle")
        XCTAssertEqual(LayerToolController.defaultShape, .circle)

        let frame = workspace.canvas.imageFrame
        let space = LayerSpace(imageRect: frame)
        let start = CGPoint(x: frame.midX, y: frame.midY)
        let end = CGPoint(x: start.x + 30, y: start.y + 40)
        tool.dragBegan(at: start, translation: .zero, location: end)
        let live = try XCTUnwrap(tool.selectedLayer.flatMap { space.box(for: $0) })
        assertPoint(live.center, CGPoint(x: start.x + 15, y: start.y + 20))
        XCTAssertEqual(live.size.width, 50, accuracy: 0.1)
        XCTAssertEqual(live.size.height, 50, accuracy: 0.1)
        tool.dragEnded()
        let selection = try XCTUnwrap(workspace.layerOverlay.selection)
        XCTAssertEqual(selection.handles.count, 4)
        let offset = CGVector(dx: 20, dy: 10)
        let moved = CGPoint(x: live.center.x + offset.dx, y: live.center.y + offset.dy)
        tool.dragBegan(at: live.center, translation: offset, location: moved)
        tool.dragEnded()
        assertPoint(try XCTUnwrap(workspace.layerOverlay.selection).item.box.center, moved)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 1)
        XCTAssertTrue(tool.handleTap(at: CGPoint(x: frame.minX + 2, y: frame.minY + 2)))
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 2)
        XCTAssertTrue(tool.isDrawArmed)
        let second = try XCTUnwrap(tool.selectedLayer)
        let box = try XCTUnwrap(space.box(for: second))
        XCTAssertEqual(box.size.width, 50, accuracy: 0.1)
        XCTAssertTrue(space.contains(box))
        XCTAssertFalse(LayerHandleSet(layer: second).edges)
        let handle = space.handlePoint(.resize(x: 1, y: 1), of: box)
        tool.dragBegan(at: handle, translation: offset, location: handle)
        tool.dragEnded()
        XCTAssertGreaterThan(try XCTUnwrap(workspace.layerOverlay.selection).item.box.size.width, 50)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 2)
        workspace.selectBlur(.ellipse)
        XCTAssertEqual(tool.selectedLayer?.blur?.shape, .circle)
        workspace.setDrawBlurArmed(false)
        XCTAssertEqual(picker.selectedSegmentIndex, 1)
        let editingSpace = LayerSpace(imageRect: workspace.canvas.imageFrame)
        let editingBox = try XCTUnwrap(tool.selectedLayer.flatMap { editingSpace.box(for: $0) })
        let corner = editingSpace.handlePoint(.resize(x: 1, y: 1), of: editingBox)
        tool.dragBegan(at: corner, translation: CGVector(dx: 30, dy: 10), location: corner)
        tool.dragEnded()
        let resized = try XCTUnwrap(tool.selectedLayer.flatMap { editingSpace.box(for: $0) })
        XCTAssertGreaterThan(resized.size.width, editingBox.size.width)
        XCTAssertEqual(resized.size.width, resized.size.height, accuracy: 0.01)
        picker.selectedSegmentIndex = 2
        picker.sendActions(for: .valueChanged)
        XCTAssertEqual(tool.selectedLayer?.blur?.shape, .ellipse)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Change Blur Shape")
        workspace.undo()
        XCTAssertEqual(tool.selectedLayer?.blur?.shape, .circle)
        workspace.setDrawBlurArmed(true)
        XCTAssertEqual(workspace.selectionButton.configuration?.title, "Ellipse")
    }

    func testDrawBlurTapAndSlidersAreSingleUndoSteps() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        let tool = try XCTUnwrap(workspace.layerTool, "Layers page enters layers mode")
        XCTAssertFalse(workspace.layerOverlay.isHidden)
        // The regular-width inspector stays open while drawing.
        workspace.setDrawBlurArmed(true)
        var frame = workspace.canvas.imageFrame
        XCTAssertFalse(frame.isNull)
        XCTAssertTrue(tool.isDrawArmed)
        let start = CGPoint(x: frame.minX + frame.width * 0.2, y: frame.minY + frame.height * 0.2)
        tool.dragBegan(at: start, translation: .zero, location: start)
        for step in 1...10 {
            let location = CGPoint(x: start.x + CGFloat(step) * frame.width * 0.03, y: start.y + CGFloat(step) * frame.height * 0.04)
            tool.dragChanged(translation: CGVector(dx: location.x - start.x, dy: location.y - start.y), location: location)
        }
        tool.dragEnded()
        XCTAssertTrue(tool.isDrawArmed, "Keep drawing until Done")
        workspace.setDrawBlurArmed(false)
        var history = try XCTUnwrap(store.historyState(photoId: photo.id))
        XCTAssertEqual(history.undoCount, 1)
        XCTAssertEqual(history.nextUndoLabel, "Draw Blur")
        var graph = try store.editGraph(photoId: photo.id)
        let drawn = try XCTUnwrap(graph.overlays.first?.blur)
        XCTAssertEqual(drawn.bounds.x, 0.2, accuracy: 0.01)
        XCTAssertEqual(drawn.bounds.width, 0.3, accuracy: 0.01)
        XCTAssertEqual(drawn.bounds.height, 0.4, accuracy: 0.01)
        XCTAssertEqual(drawn.intensity, 0.75, accuracy: 1e-6, "Default intensity")
        XCTAssertEqual(tool.selectedLayerId, graph.overlays.first?.id, "The new region is selected")
        XCTAssertEqual(store.listTabs().first?.viewState.selectedLayerId, tool.selectedLayerId, "The tab remembers the selection")
        XCTAssertEqual(workspace.canvas.content?.pixelSize.width ?? 0, 300, accuracy: 1)

        // Intensity slider: many steps, one undo entry, labelled with the slider.
        tool.beginParameter(.intensity)
        for step in 1...8 { tool.changeParameter(.intensity, value: Float(step) * 0.1) }
        tool.endParameter()
        history = try XCTUnwrap(store.historyState(photoId: photo.id))
        XCTAssertEqual(history.undoCount, 2)
        XCTAssertEqual(history.nextUndoLabel, "Blur Intensity")
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.first?.blur?.intensity ?? 0, 0.8, accuracy: 1e-5)

        // Draw Blur + tap: a default region where the photographer tapped.
        workspace.setDrawBlurArmed(true)
        XCTAssertTrue(tool.handleTap(at: CGPoint(x: frame.maxX - 30, y: frame.maxY - 30)))
        graph = try store.editGraph(photoId: photo.id)
        XCTAssertEqual(graph.overlays.count, 2)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Add Blur Region")

        workspace.setDrawBlurArmed(false)
        frame = workspace.canvas.imageFrame
        // Tapping empty canvas clears the selection; tapping a region selects it.
        XCTAssertTrue(tool.handleTap(at: CGPoint(x: frame.minX + 4, y: frame.maxY - 4)))
        XCTAssertNil(tool.selectedLayerId)
        XCTAssertFalse(tool.handleTap(at: CGPoint(x: frame.minX + 4, y: frame.maxY - 4)), "Nothing to clear: the tap toggles chrome")
        let firstBox = try XCTUnwrap(LayerSpace(imageRect: frame).box(for: graph.overlays[0]))
        XCTAssertTrue(tool.handleTap(at: firstBox.center))
        XCTAssertEqual(tool.selectedLayerId, graph.overlays[0].id)

        // Undo walks back through each step and the tool follows.
        workspace.undo()
        workspace.undo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 1)
        workspace.undo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 0)
        XCTAssertNil(tool.selectedLayerId, "A deleted (undone) layer can't stay selected")
        workspace.redo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 1)
    }

    func testMovePinchAndHandleResizeOfAPlacedLogo() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        let tool = try XCTUnwrap(workspace.layerTool)

        let assetPath = try store.requireController().importProjectAsset(sourcePath: try writeLogo().path)
        XCTAssertTrue(assetPath.hasPrefix("assets/"))
        workspace.placeImage(assetPath: assetPath, name: "Station Logo")
        var graph = try store.editGraph(photoId: photo.id)
        let layer = try XCTUnwrap(graph.overlays.first)
        let placed = try XCTUnwrap(layer.placed)
        XCTAssertEqual(layer.name, "Station Logo")
        XCTAssertTrue(placed.aspectLocked, "Aspect ratio is locked by default")
        XCTAssertEqual(tool.selectedLayerId, layer.id)
        XCTAssertEqual(store.listTabs().first?.viewState.activeTool, .placedImage, "The tab remembers the Layers tool")
        let canvasSize = try XCTUnwrap(workspace.canvas.content?.pixelSize)
        let pixelAspect = CGFloat(placed.bounds.width) * canvasSize.width / (CGFloat(placed.bounds.height) * canvasSize.height)
        XCTAssertEqual(pixelAspect, 2, accuracy: 0.02, "Placed at the logo's own aspect ratio")

        let frame = workspace.canvas.imageFrame
        let space = LayerSpace(imageRect: frame)
        let box = try XCTUnwrap(space.box(for: layer))

        // Body drag moves it: one "Move Image" step.
        tool.dragBegan(at: box.center, translation: .zero, location: box.center)
        tool.dragChanged(translation: CGVector(dx: -40, dy: 20), location: CGPoint(x: box.center.x - 40, y: box.center.y + 20))
        tool.dragEnded()
        graph = try store.editGraph(photoId: photo.id)
        let movedBox = try XCTUnwrap(space.box(for: try XCTUnwrap(graph.overlays.first)))
        XCTAssertEqual(movedBox.center.x, box.center.x - 40, accuracy: 0.5)
        XCTAssertEqual(movedBox.center.y, box.center.y + 20, accuracy: 0.5)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Move Image")

        // Pinch + twist together: scale and rotate, aspect preserved, one undo step.
        tool.pinchChanged(.began, centroid: movedBox.center, scale: 1)
        tool.twistChanged(.began, rotation: 0)
        tool.pinchChanged(.changed, centroid: movedBox.center, scale: 1.5)
        tool.twistChanged(.changed, rotation: .pi / 6)
        tool.twistChanged(.ended, rotation: .pi / 6)
        tool.pinchChanged(.ended, centroid: nil, scale: 1.5)
        let undoCount = store.historyState(photoId: photo.id)?.undoCount
        graph = try store.editGraph(photoId: photo.id)
        let pinched = try XCTUnwrap(graph.overlays.first?.placed)
        XCTAssertEqual(pinched.rotationDeg, 30, accuracy: 0.05)
        let pinchedBox = space.box(bounds: pinched.bounds, rotationDeg: pinched.rotationDeg)
        XCTAssertEqual(pinchedBox.size.width, movedBox.size.width * 1.5, accuracy: 0.5)
        XCTAssertEqual(pinchedBox.size.width / pinchedBox.size.height, 2, accuracy: 0.02)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Resize Image")

        // Corner handle on the rotated logo: aspect stays locked, opposite corner holds.
        let anchor = space.handlePoint(.resize(x: -1, y: -1), of: pinchedBox)
        let corner = space.handlePoint(.resize(x: 1, y: 1), of: pinchedBox)
        tool.dragBegan(at: corner, translation: .zero, location: corner)
        tool.dragChanged(translation: CGVector(dx: -15, dy: -10), location: CGPoint(x: corner.x - 15, y: corner.y - 10))
        tool.dragEnded()
        let resized = try XCTUnwrap(try store.editGraph(photoId: photo.id).overlays.first?.placed)
        let resizedBox = space.box(bounds: resized.bounds, rotationDeg: resized.rotationDeg)
        XCTAssertLessThan(resizedBox.size.width, pinchedBox.size.width)
        XCTAssertEqual(resizedBox.size.width / resizedBox.size.height, 2, accuracy: 0.02)
        assertPoint(space.handlePoint(.resize(x: -1, y: -1), of: resizedBox), anchor, accuracy: 0.6)
        XCTAssertEqual(store.historyState(photoId: photo.id)?.undoCount, (undoCount ?? 0) + 1)

        // Opacity + aspect unlock.
        tool.setParameter(.opacity, value: 0.4, label: "Reset Opacity")
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Reset Opacity")
        tool.toggleAspectLock()
        let unlocked = try XCTUnwrap(try store.editGraph(photoId: photo.id).overlays.first?.placed)
        XCTAssertEqual(unlocked.opacity, 0.4, accuracy: 1e-5)
        XCTAssertFalse(unlocked.aspectLocked)
    }

    func testLayersPanelRenameReorderVisibilityDuplicateDelete() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        let tool = try XCTUnwrap(workspace.layerTool)
        let panel = workspace.toolPanel.layersPanel
        let controller = try store.requireController()
        let first = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.1, y: 0.1, width: 0.3, height: 0.3), borderRadius: 0, intensity: 0.5, rotationDeg: 0, sourceDetectionId: nil))
        let second = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.2, y: 0.2, width: 0.3, height: 0.3), borderRadius: 1, intensity: 1, rotationDeg: 0, sourceDetectionId: nil))
        flushMainQueue()
        tool.select(second.id)
        XCTAssertEqual(panel.rows.map(\.id), [second.id, first.id, "source"], "Topmost first, Source Photo fixed at the bottom")
        XCTAssertEqual(panel.selectedId, second.id, "Canvas selection is shown in the panel")
        XCTAssertEqual(panel.tableView.numberOfRows(inSection: 0), 3)

        // Tap a row selects on the canvas.
        panel.tableView(panel.tableView, didSelectRowAt: IndexPath(row: 1, section: 0))
        XCTAssertEqual(tool.selectedLayerId, first.id)

        // Drag-to-reorder: move the bottom blur to the top.
        panel.tableView(panel.tableView, moveRowAt: IndexPath(row: 1, section: 0), to: IndexPath(row: 0, section: 0))
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.map(\.id), [second.id, first.id])
        XCTAssertEqual(panel.rows.map(\.id), [first.id, second.id, "source"])
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Reorder Layer")

        // Visibility, duplicate, delete — all undoable.
        panel.onToggleVisibility?(second.id)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).layer(id: second.id)?.visible, false)
        XCTAssertEqual(panel.rows.first { $0.id == second.id }?.visible, false)
        panel.onDuplicate?(first.id)
        let afterDuplicate = try store.editGraph(photoId: photo.id)
        XCTAssertEqual(afterDuplicate.overlays.count, 3)
        let copy = try XCTUnwrap(afterDuplicate.overlays.last)
        XCTAssertTrue(copy.name.hasSuffix("Copy"))
        XCTAssertEqual(tool.selectedLayerId, copy.id, "The duplicate is selected")
        panel.onDelete?(copy.id)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 2)
        XCTAssertNil(tool.selectedLayerId)
        _ = try store.renameLayer(photoId: photo.id, layerId: first.id, name: "Face 1")
        flushMainQueue()
        XCTAssertEqual(panel.rows.first { $0.id == first.id }?.name, "Face 1", "The panel follows photo-core")
        XCTAssertEqual(try controller.getEditGraph(photoId: photo.id).layer(id: first.id)?.name, "Face 1")
        workspace.undo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).layer(id: first.id)?.name, first.name)
        workspace.undo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays.count, 3, "Undo restores the deleted copy")
    }

    func testLayerHandlesOnlyClaimTouchesOnTheSelectedLayer() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        workspace.openTool(.layers)
        let tool = try XCTUnwrap(workspace.layerTool)
        let layer = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.4, y: 0.4, width: 0.2, height: 0.2), borderRadius: 0.5, intensity: 0.5, rotationDeg: 0, sourceDetectionId: nil))
        flushMainQueue()
        let frame = workspace.canvas.imageFrame
        let box = try XCTUnwrap(LayerSpace(imageRect: frame).box(for: layer))
        // Real UIKit hit testing: whatever the overlay doesn't claim reaches the canvas.
        func hitsCanvas(_ point: CGPoint) -> Bool {
            let hit = workspace.view.hitTest(point, with: nil)
            return hit.map { $0.isDescendant(of: workspace.canvas) } ?? false
        }
        func hitsOverlay(_ point: CGPoint) -> Bool {
            workspace.view.hitTest(point, with: nil) === workspace.layerOverlay
        }
        XCTAssertFalse(tool.claimsTouch(at: box.center), "Unselected layers don't steal pans")
        XCTAssertTrue(hitsCanvas(box.center))
        tool.select(layer.id)
        XCTAssertTrue(hitsOverlay(box.center), "The selected layer's body is grabbed")
        let corner = LayerSpace(imageRect: frame).handlePoint(.resize(x: 1, y: 1), of: box)
        XCTAssertTrue(hitsOverlay(CGPoint(x: corner.x + 8, y: corner.y + 8)), "Handles are grabbed just outside the box too")
        let elsewhere = CGPoint(x: frame.minX + 5, y: frame.minY + 5)
        XCTAssertTrue(hitsCanvas(elsewhere), "Elsewhere the photo pans and pinch-zooms")
        XCTAssertTrue(hitsCanvas(CGPoint(x: box.center.x + box.size.width / 2 + 40, y: box.center.y)), "A pinch next to the layer zooms the photo")
        workspace.setDrawBlurArmed(true)
        XCTAssertTrue(hitsCanvas(elsewhere))
        XCTAssertTrue(hitsCanvas(box.center))
        let scroll = try XCTUnwrap(workspace.canvas.subviews.compactMap { $0 as? UIScrollView }.first)
        XCTAssertEqual(scroll.panGestureRecognizer.minimumNumberOfTouches, 2)
        XCTAssertEqual(scroll.pinchGestureRecognizer?.isEnabled, true)
        XCTAssertTrue(workspace.layerOverlay.items.isEmpty)
        workspace.setDrawBlurArmed(false)
        XCTAssertEqual(scroll.panGestureRecognizer.minimumNumberOfTouches, 1)
        XCTAssertTrue(hitsCanvas(elsewhere))
        workspace.toggleBefore()
        XCTAssertFalse(tool.claimsTouch(at: box.center), "Before shows the photo without overlays")
        workspace.toggleBefore()
        XCTAssertTrue(tool.claimsTouch(at: box.center))
        workspace.openTool(.light)
        XCTAssertNil(workspace.layerTool)
        XCTAssertTrue(workspace.layerOverlay.isHidden)
        XCTAssertTrue(hitsCanvas(box.center), "Other tools give the canvas back")
    }

    func testTappingALayerOnTheCanvasSelectsItFromAnyTool() throws {
        let (store, photo, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        let first = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.1, y: 0.1, width: 0.3, height: 0.3), borderRadius: 0, intensity: 0.5, rotationDeg: 0, sourceDetectionId: nil))
        let second = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.6, y: 0.5, width: 0.3, height: 0.3), borderRadius: 1, intensity: 0.5, rotationDeg: 0, sourceDetectionId: nil))
        flushMainQueue()
        workspace.openTool(.light)
        XCTAssertNil(workspace.layerTool)

        let space = LayerSpace(imageRect: workspace.canvas.imageFrame)
        let secondBox = try XCTUnwrap(space.box(for: second))
        workspace.canvas.onSingleTap?(secondBox.center)
        let tool = try XCTUnwrap(workspace.layerTool, "Tapping a layer opens Layers")
        XCTAssertEqual(workspace.toolPanel.page, .layers)
        XCTAssertEqual(tool.selectedLayerId, second.id)
        XCTAssertEqual(workspace.toolPanel.layersPanel.selectedId, second.id)
        XCTAssertEqual(store.listTabs().first?.viewState.selectedLayerId, second.id)

        // From another tool again, a different layer.
        workspace.openTool(.light)
        let firstBox = try XCTUnwrap(space.box(for: first))
        workspace.canvas.onSingleTap?(firstBox.center)
        XCTAssertEqual(workspace.layerTool?.selectedLayerId, first.id)

        // Empty photo with no tool claiming the tap: chrome toggles as before.
        workspace.openTool(.light)
        let frame = workspace.canvas.imageFrame
        workspace.canvas.onSingleTap?(CGPoint(x: frame.maxX - 3, y: frame.minY + 3))
        XCTAssertNil(workspace.layerTool)
        XCTAssertTrue(workspace.prefersStatusBarHidden, "Chrome hid")
        // With chrome hidden, a tap on a layer only brings chrome back.
        workspace.canvas.onSingleTap?(firstBox.center)
        XCTAssertFalse(workspace.prefersStatusBarHidden)
        XCTAssertNil(workspace.layerTool)
    }

    func testPressAndHoldBeforeIsInstalledOnTheCanvas() throws {
        let (_, _, workspace, window) = try makeWorkspace()
        defer { window.isHidden = true }
        func recognizers(_ view: UIView) -> [UIGestureRecognizer] {
            (view.gestureRecognizers ?? []) + view.subviews.flatMap(recognizers)
        }
        // UIScrollView brings long presses of its own; Before's is the 0.3 s one.
        let presses = recognizers(workspace.canvas)
            .compactMap { $0 as? UILongPressGestureRecognizer }
            .filter { abs($0.minimumPressDuration - 0.3) < 1e-9 }
        XCTAssertEqual(presses.count, 1, "Press-and-hold Before is attached")
        XCTAssertTrue(presses.first?.isEnabled == true)
    }

    func testCompactTapOnALayerOpensTheLayersSheet() throws {
        let (store, photo, workspace, window) = try makeWorkspace(width: 402, height: 874, compact: true)
        defer { window.isHidden = true }
        let layer = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.4, height: 0.4), borderRadius: 0.5, intensity: 0.5, rotationDeg: 0, sourceDetectionId: nil))
        flushMainQueue()
        let box = try XCTUnwrap(LayerSpace(imageRect: workspace.canvas.imageFrame).box(for: layer))
        workspace.canvas.onSingleTap?(box.center)
        let sheet = try XCTUnwrap(workspace.presentedViewController as? EditToolSheetViewController)
        XCTAssertEqual(sheet.panel.page, .layers)
        XCTAssertEqual(workspace.layerTool?.selectedLayerId, layer.id)
        workspace.hideToolSheet(animated: false)
    }

    func testBrushSliderPreviewsActualDiameterWithoutPainting() throws {
        let (store, photo, workspace, window) = try makeWorkspace(width: 402, height: 874, compact: true)
        defer { window.isHidden = true }
        workspace.selectBlur(.brush(points: [], diameter: 1))
        workspace.view.layoutIfNeeded()
        let slider = workspace.brushSizeSlider
        let preview = workspace.brushPreview
        XCTAssertEqual(workspace.selectionButton.menu?.children.compactMap { $0 as? UIAction }.count, 4)
        XCTAssertEqual(slider.value, 32)
        XCTAssertTrue(preview.isHidden)
        slider.sendActions(for: .touchDown)
        XCTAssertFalse(preview.isHidden)
        slider.value = 47.8
        slider.sendActions(for: .valueChanged)
        XCTAssertEqual(preview.bounds.size, CGSize(width: 48, height: 48))
        XCTAssertEqual(preview.layer.cornerRadius, 24)
        let frame = workspace.canvas.imageFrame
        assertPoint(preview.center, CGPoint(x: frame.midX, y: frame.midY))
        XCTAssertFalse(preview.isUserInteractionEnabled)
        slider.sendActions(for: .touchUpOutside)
        XCTAssertTrue(preview.isHidden)
        XCTAssertTrue(try store.editGraph(photoId: photo.id).overlays.isEmpty)
        workspace.selectBlur(.circle)
        workspace.selectBlur(.brush(points: [], diameter: 1))
        XCTAssertEqual(slider.value, 48)
        slider.sendActions(for: .touchDown)
        workspace.setDrawBlurArmed(false)
        XCTAssertTrue(preview.isHidden)
    }

    func testBrushStrokeAndTwoFingerHandoff() throws {
        let (store, photo, workspace, window) = try makeWorkspace(width: 402, height: 874, compact: true)
        defer { window.isHidden = true }
        workspace.selectBlur(.brush(points: [], diameter: 1))
        let tool = try XCTUnwrap(workspace.layerTool)
        XCTAssertNil(workspace.presentedViewController)
        XCTAssertEqual(workspace.selectionButton.configuration?.title, "Brush")
        let frame = workspace.canvas.imageFrame
        let a = CGPoint(x: frame.midX - 60, y: frame.midY - 40)
        let b = CGPoint(x: frame.midX + 60, y: a.y)
        let c = CGPoint(x: b.x, y: frame.midY + 40)
        tool.dragBegan(at: a, translation: .zero, location: b)
        tool.dragChanged(translation: .zero, location: c)
        tool.dragEnded()
        let layer = try XCTUnwrap(tool.selectedLayer)
        let space = LayerSpace(imageRect: frame)
        let box = try XCTUnwrap(space.box(for: layer))
        let path = try XCTUnwrap(layer.blur?.shape.brushPath(in: box))
        XCTAssertTrue(path.contains(CGPoint(x: frame.midX, y: a.y)))
        XCTAssertTrue(path.contains(c))
        XCTAssertFalse(path.contains(CGPoint(x: a.x, y: c.y)))
        XCTAssertEqual(store.historyState(photoId: photo.id)?.nextUndoLabel, "Paint Blur")
        XCTAssertTrue(workspace.layerOverlay.items.isEmpty)
        XCTAssertNotNil(workspace.layerOverlay.selection)
        tool.dragBegan(at: c, translation: CGVector(dx: -10, dy: -10), location: CGPoint(x: c.x - 10, y: c.y - 10))
        let scroll = try XCTUnwrap(workspace.canvas.subviews.compactMap { $0 as? UIScrollView }.first)
        workspace.canvas.scrollViewWillBeginZooming(scroll, with: workspace.canvas.viewForZooming(in: scroll))
        scroll.setZoomScale(2, animated: false)
        XCTAssertEqual(workspace.canvas.imageFrame.width, frame.width * 2, accuracy: 1)
        let zoomed = workspace.canvas.imageFrame
        tool.dragBegan(at: a, translation: .zero, location: c)
        workspace.canvas.scrollViewWillBeginDragging(scroll)
        scroll.contentOffset.x += 24
        XCTAssertEqual(workspace.canvas.imageFrame.minX, zoomed.minX - 24, accuracy: 1)
        XCTAssertTrue(tool.isDrawArmed)
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays, [layer])
        XCTAssertEqual(store.historyState(photoId: photo.id)?.undoCount, 1)
        XCTAssertEqual(tool.selectedLayerId, layer.id)
        workspace.undo()
        XCTAssertTrue(try store.editGraph(photoId: photo.id).overlays.isEmpty)
        workspace.redo()
        XCTAssertEqual(try store.editGraph(photoId: photo.id).overlays, [layer])
        workspace.setDrawBlurArmed(false)
        XCTAssertNil(workspace.layerTool)
    }

    func testCompactLayersOpenInTheToolsSheet() throws {
        let (_, _, workspace, window) = try makeWorkspace(width: 402, height: 874, compact: true)
        defer { window.isHidden = true }
        flushMainQueue()
        workspace.showToolSheet(page: .layers)
        let sheet = try XCTUnwrap(workspace.presentedViewController as? EditToolSheetViewController)
        func waitForTransition() {
            guard let coordinator = sheet.transitionCoordinator else { return }
            let finished = expectation(description: "Sheet transition")
            coordinator.animate(alongsideTransition: nil) { _ in finished.fulfill() }
            wait(for: [finished], timeout: 3)
        }
        waitForTransition()
        XCTAssertEqual(sheet.panel.pages, [.light, .crop, .layers])
        XCTAssertNotNil(workspace.layerTool, "Layers mode runs while the sheet shows Layers")
        workspace.setDrawBlurArmed(true)
        XCTAssertTrue(workspace.isSelectingBlur)
        waitForTransition()
        XCTAssertNil(workspace.presentedViewController)
        XCTAssertTrue(workspace.layerTool?.isDrawArmed == true)
        workspace.selectBlur(.ellipse)
        XCTAssertEqual(LayerToolController.defaultShape, .ellipse)
        workspace.setDrawBlurArmed(false)
        XCTAssertNil(workspace.layerTool)
    }

    // MARK: - Importing overlays

    func testImporterKeepsSRGBFilesAndNormalizesWideGamutOrRotatedOnes() throws {
        // A plain sRGB PNG is staged byte-for-byte.
        let srgbURL = root.appendingPathComponent("plain.png")
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.preferredRange = .standard
        format.opaque = false
        let plain = UIGraphicsImageRenderer(size: CGSize(width: 20, height: 10), format: format).image { context in
            UIColor.red.withAlphaComponent(0.5).setFill()
            context.fill(CGRect(x: 0, y: 0, width: 20, height: 10))
        }
        try XCTUnwrap(plain.pngData()).write(to: srgbURL)
        let staged = try PlacedImageImporter.stage(srgbURL, suggestedName: nil)
        defer { PlacedImageImporter.discard(staged) }
        XCTAssertEqual(staged.name, "plain")
        XCTAssertEqual(try Data(contentsOf: staged.url), try Data(contentsOf: srgbURL))

        // A Display P3 JPEG rotated by EXIF becomes an upright sRGB PNG.
        let p3 = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        let context = try XCTUnwrap(CGContext(data: nil, width: 40, height: 20, bitsPerComponent: 8, bytesPerRow: 0, space: p3, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        context.setFillColor(CGColor(colorSpace: p3, components: [1, 0, 0, 1])!)
        context.fill(CGRect(x: 0, y: 0, width: 40, height: 20))
        let cgImage = try XCTUnwrap(context.makeImage())
        let rotatedURL = root.appendingPathComponent("Rotated Logo.jpg")
        let writer = try XCTUnwrap(CGImageDestinationCreateWithURL(rotatedURL as CFURL, "public.jpeg" as CFString, 1, nil))
        CGImageDestinationAddImage(writer, cgImage, [kCGImagePropertyOrientation: 6] as CFDictionary)
        XCTAssertTrue(CGImageDestinationFinalize(writer))
        let normalized = try PlacedImageImporter.stage(rotatedURL, suggestedName: "Rotated Logo")
        defer { PlacedImageImporter.discard(normalized) }
        XCTAssertEqual(normalized.url.pathExtension, "png")
        let source = try XCTUnwrap(CGImageSourceCreateWithURL(normalized.url as CFURL, nil))
        let properties = try XCTUnwrap(CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any])
        XCTAssertEqual(properties[kCGImagePropertyPixelWidth] as? Int, 20, "Orientation baked into the pixels")
        XCTAssertEqual(properties[kCGImagePropertyPixelHeight] as? Int, 40)
        XCTAssertTrue(PlacedImageImporter.isSRGB(profile: properties[kCGImagePropertyProfileName] as? String))

        // photo-core accepts the staged file into the project's assets.
        let store = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        _ = try store.openProject(id: try store.createProject(name: "Assets").id)
        let assetPath = try store.requireController().importProjectAsset(sourcePath: normalized.url.path)
        XCTAssertTrue(assetPath.hasSuffix("Rotated Logo.png") || assetPath.hasSuffix("Rotated_Logo.png"), assetPath)
    }

    // MARK: - Render parity with photo-core

    func testOverlappingBlursAndTransparentLogoMatchPhotoCoreRender() throws {
        let store = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        let project = try store.createProject(name: "Parity")
        _ = try store.openProject(id: project.id)
        let file = root.appendingPathComponent("card/IMG_0002.JPG")
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let size = CGSize(width: 240, height: 160)
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            let colors = [UIColor.black.cgColor, UIColor(red: 0.2, green: 0.5, blue: 0.9, alpha: 1).cgColor, UIColor.white.cgColor] as CFArray
            let gradient = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: colors, locations: [0, 0.5, 1])!
            context.cgContext.drawLinearGradient(gradient, start: .zero, end: CGPoint(x: size.width, y: size.height), options: [])
            UIColor(red: 0.95, green: 0.8, blue: 0.2, alpha: 1).setFill()
            context.fill(CGRect(x: 60, y: 40, width: 50, height: 60))
        }
        try XCTUnwrap(image.jpegData(compressionQuality: 0.95)).write(to: file)
        let controller = try store.requireController()
        _ = try controller.importPhotos(paths: [file.path], mode: .copyToProject)
        let photo = try XCTUnwrap(try store.listPhotos().first)

        _ = try controller.updateCropAndStraighten(photoId: photo.id, geometry: CropAndStraightenDto(
            crop: NormalizedRectDto(x: 0.05, y: 0.05, width: 0.9, height: 0.85), straightenDeg: 0, quarterTurns: 0, aspectRatioLock: nil
        ))
        _ = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.15, y: 0.2, width: 0.35, height: 0.4), borderRadius: 0.4, intensity: 0.35, rotationDeg: 0, sourceDetectionId: nil))
        _ = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.3, height: 0.3), borderRadius: 1, intensity: 0.2, rotationDeg: 20, sourceDetectionId: nil))
        _ = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .ellipse, bounds: NormalizedRectDto(x: 0.1, y: 0.45, width: 0.6, height: 0.2), borderRadius: 0, intensity: 0.7, rotationDeg: 25, sourceDetectionId: nil, pixelated: true))
        _ = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .circle, bounds: NormalizedRectDto(x: 0.1, y: 0.1, width: 0.22, height: 0.35), borderRadius: 0, intensity: 0.6, rotationDeg: 0, sourceDetectionId: nil))
        let assetPath = try controller.importProjectAsset(sourcePath: try writeLogo().path)
        _ = try store.addPlacedImage(photoId: photo.id, name: "Logo", PlacedImageLayerDto(
            assetPath: assetPath, bounds: NormalizedRectDto(x: 0.55, y: 0.6, width: 0.3, height: 0.25), rotationDeg: -12, opacity: 0.85, aspectLocked: true
        ))
        let painted: BlurShapeDto = .brush(points: [
            BrushPointDto(x: 0.1, y: 0.25), BrushPointDto(x: 0.9, y: 0.25), BrushPointDto(x: 0.9, y: 0.75)
        ], diameter: 0.3)
        _ = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: painted, bounds: NormalizedRectDto(x: 0.15, y: 0.1, width: 0.65, height: 0.55), borderRadius: 0, intensity: 1, rotationDeg: 0, sourceDetectionId: nil))
        let hidden = try store.addBlurRegion(photoId: photo.id, BlurRegionLayerDto(shape: .rectangle, bounds: NormalizedRectDto(x: 0, y: 0, width: 1, height: 1), borderRadius: 0, intensity: 1, rotationDeg: 0, sourceDetectionId: nil))
        _ = try store.toggleLayerVisibility(photoId: photo.id, layerId: hidden.id)
        let graph = try store.editGraph(photoId: photo.id)
        XCTAssertEqual(graph.visibleOverlayCount, 6)

        let reference = try controller.renderPhotoWithGraph(
            photoId: photo.id,
            editGraph: graph,
            options: RenderOptionsDto(pixelFormat: .rgba8, maxLongEdge: nil, resampleFilter: .catmullRom, applyEdits: true)
        )
        let decoded = try controller.decodePhoto(photoId: photo.id, mode: .fullQuality, pixelFormat: .rgba8, maxLongEdge: nil)
        let source = try XCTUnwrap(LoupeImageLoader.makeCGImage(decoded))
        let preview = EditPreviewRenderer.render(source: CIImage(cgImage: source), graph: graph) { store.editImages.placedAsset(path: $0) }
        XCTAssertEqual(UInt32(preview.size.width), reference.width)
        XCTAssertEqual(UInt32(preview.size.height), reference.height)
        let pixels = RenderContext.shared.renderRGBA8(preview.image, width: Int(reference.width), height: Int(reference.height))
        let metrics = try compareImageBuffers(width: reference.width, height: reference.height, pixelFormat: .rgba8, pixelsA: reference.pixels, pixelsB: pixels)
        // RENDER_MATH.md: full composite ≥ 40 dB / mean ΔE ≤ 0.80.
        XCTAssertGreaterThanOrEqual(metrics.psnrDb, 40, "PSNR \(metrics.psnrDb) dB, mean ΔE \(metrics.meanDeltaE)")
        XCTAssertLessThanOrEqual(metrics.meanDeltaE, 0.8)
    }
}
