import CoreImage
import Metal
import XCTest
@testable import PhotoEditor

final class EditWorkspaceTests: XCTestCase {
    private var root: URL!
    private var dataDir: URL!

    override func setUp() {
        super.setUp()
        root = TestSupport.makeTempDirectory("edit")
        dataDir = root.appendingPathComponent("data", isDirectory: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    /// A store with an open project holding `count` imported JPEGs (catalog order = file order).
    private func makeShoot(count: Int, gradient: Bool = false) throws -> (PhotoStore, [PhotoItemDto]) {
        let store = PhotoStore(dataDirectory: dataDir)
        let project = try store.createProject(name: "Edit")
        _ = try store.openProject(id: project.id)
        let card = root.appendingPathComponent("card", isDirectory: true)
        let files = try (1...count).map { index -> URL in
            let url = card.appendingPathComponent(String(format: "IMG_%04d.JPG", index))
            if gradient {
                try Self.writeGradientJPEG(to: url, seed: index)
                return url
            }
            return try TestSupport.writeJPEG(to: url, seed: index)
        }
        let report = try store.requireController().importPhotos(paths: files.map(\.path), mode: .copyToProject)
        XCTAssertEqual(report.imported.count, count)
        return (store, try store.listPhotos())
    }

    /// A smooth colour/brightness gradient so tone curves are exercised across the range.
    private static func writeGradientJPEG(to url: URL, seed: Int, size: CGSize = CGSize(width: 160, height: 120)) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            let cg = context.cgContext
            let colors = [UIColor.black.cgColor, UIColor(hue: CGFloat(seed % 7) / 7, saturation: 0.8, brightness: 0.9, alpha: 1).cgColor, UIColor.white.cgColor] as CFArray
            let gradient = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: colors, locations: [0, 0.5, 1])!
            cg.drawLinearGradient(gradient, start: .zero, end: CGPoint(x: size.width, y: size.height), options: [])
            UIColor(red: 0.2, green: 0.6, blue: 0.3, alpha: 0.5).setFill()
            cg.fill(CGRect(x: 10, y: 10, width: 50, height: 40))
        }
        try XCTUnwrap(image.jpegData(compressionQuality: 0.95)).write(to: url)
    }

    // MARK: - Viewport math

    func testViewportRoundTripsThroughTabViewState() {
        let state = TabViewStateDto(activeTool: .blur, zoomScale: 3.5, panX: 0.2, panY: -0.1, selectedLayerId: "layer-1")
        let viewport = CanvasViewport(state)
        XCTAssertEqual(viewport.zoom, 3.5, accuracy: 1e-6)
        XCTAssertEqual(viewport.pan.x, 0.2, accuracy: 1e-6)
        XCTAssertEqual(viewport.pan.y, -0.1, accuracy: 1e-6)

        let written = CanvasViewport(zoom: 2, pan: CGPoint(x: -0.25, y: 0.3)).applied(to: state)
        XCTAssertEqual(written.zoomScale, 2)
        XCTAssertEqual(written.panX, -0.25, accuracy: 1e-6)
        XCTAssertEqual(written.panY, 0.3, accuracy: 1e-6)
        XCTAssertEqual(written.activeTool, .blur, "Tool is preserved")
        XCTAssertEqual(written.selectedLayerId, "layer-1", "Selected layer is preserved")

        // Defaults from photo-core (zoom 1, pan 0) are Fit, centred.
        XCTAssertEqual(CanvasViewport(TabViewStateDto(activeTool: .lightAndColor, zoomScale: 1, panX: 0, panY: 0, selectedLayerId: nil)), .fit)
    }

    func testContentOffsetAndViewportAreInverse() {
        let bounds = CGSize(width: 1024, height: 768)
        let insets = UIEdgeInsets(top: 60, left: 8, bottom: 100, right: 8)
        let image = CGSize(width: 6000, height: 4000)
        let fitted = CanvasViewportMath.fittedSize(imageSize: image, in: CGSize(width: bounds.width - 16, height: bounds.height - 160))
        XCTAssertEqual(fitted.width / fitted.height, 1.5, accuracy: 0.01)

        let target = CanvasViewport(zoom: 4, pan: CGPoint(x: 0.12, y: -0.2))
        let offset = CanvasViewportMath.contentOffset(for: target, fittedSize: fitted, bounds: bounds, fitInsets: insets)
        let content = CGSize(width: fitted.width * 4, height: fitted.height * 4)
        let restored = CanvasViewportMath.viewport(zoom: 4, contentOffset: offset, contentSize: content, bounds: bounds, fitInsets: insets)
        XCTAssertEqual(restored.pan.x, target.pan.x, accuracy: 1e-6)
        XCTAssertEqual(restored.pan.y, target.pan.y, accuracy: 1e-6)

        // At Fit the photo is centred in the fit area.
        let fitInsets = CanvasViewportMath.centeringInsets(contentSize: fitted, bounds: bounds, fitInsets: insets)
        XCTAssertEqual(fitInsets.left + fitted.width / 2, insets.left + (bounds.width - insets.left - insets.right) / 2, accuracy: 0.5)
        XCTAssertEqual(fitInsets.top + fitted.height / 2, insets.top + (bounds.height - insets.top - insets.bottom) / 2, accuracy: 0.5)
    }

    func testDrawTransformPlacesImageCornersOnScreen() {
        let image = CGSize(width: 2000, height: 1000)
        let content = CGSize(width: 800, height: 400)
        let offset = CGPoint(x: -100, y: -50) // image top-left 100 pt right, 50 pt down
        let transform = CanvasViewportMath.drawTransform(imageSize: image, contentSize: content, contentOffset: offset, screenScale: 2, drawableHeight: 1600)
        // Image top-left (CI: 0, height) → drawable (200 px, 1600 - 100 px) in CI y-up space.
        let topLeft = CGPoint(x: 0, y: image.height).applying(transform)
        XCTAssertEqual(topLeft.x, 200, accuracy: 1e-6)
        XCTAssertEqual(topLeft.y, 1500, accuracy: 1e-6)
        let bottomRight = CGPoint(x: image.width, y: 0).applying(transform)
        XCTAssertEqual(bottomRight.x, 200 + 1600, accuracy: 1e-6)
        XCTAssertEqual(bottomRight.y, 1500 - 800, accuracy: 1e-6)
    }

    // MARK: - Preview geometry

    /// 40 × 20 test card: left half red, right half blue.
    private func splitImage() -> CIImage {
        let red = CIImage(color: CIColor(red: 1, green: 0, blue: 0)).cropped(to: CGRect(x: 0, y: 0, width: 20, height: 20))
        let blue = CIImage(color: CIColor(red: 0, green: 0, blue: 1)).cropped(to: CGRect(x: 20, y: 0, width: 20, height: 20))
        return blue.composited(over: red)
    }

    private func pixel(_ data: Data, width: Int, x: Int, y: Int) -> (UInt8, UInt8, UInt8) {
        let index = (y * width + x) * 4
        return (data[index], data[index + 1], data[index + 2])
    }

    private func graph(geometry: CropAndStraightenDto = .full, light: LightAndColorDto = .neutral, overlays: [LayerDto] = []) -> PhotoEditGraphDto {
        PhotoEditGraphDto(schemaVersion: 1, layers: [
            LayerDto(id: "source", name: "Source Photo", visible: true, kind: .sourcePhoto(adjustments: PhotoAdjustmentsDto(geometry: geometry, lightAndColor: light))),
        ] + overlays)
    }

    func testQuarterTurnRotatesClockwiseLikePhotoCore() {
        var geometry = CropAndStraightenDto.full
        geometry.quarterTurns = 1
        let output = EditPreviewRenderer.render(source: splitImage(), graph: graph(geometry: geometry))
        XCTAssertEqual(output.size, CGSize(width: 20, height: 40))
        let data = RenderContext.shared.renderRGBA8(output.image, width: 20, height: 40)
        // Clockwise: the left (red) half ends up on top, the right (blue) half at the bottom.
        XCTAssertEqual(pixel(data, width: 20, x: 10, y: 5).0, 255)
        XCTAssertEqual(pixel(data, width: 20, x: 10, y: 35).2, 255)
    }

    /// Regression: the canvas drew photos mirrored vertically because the drawable destination
    /// wasn't flipped. Renders a top-red / bottom-blue card through the canvas destination into a
    /// Metal texture (top row first, like a drawable) and reads it back.
    func testCanvasDestinationKeepsPhotoUpright() throws {
        let context = RenderContext.shared
        let device = try XCTUnwrap(context.device)
        let queue = try XCTUnwrap(context.commandQueue)
        let size = CGSize(width: 8, height: 8)
        // CI y-up: blue bottom half, red top half.
        let image = CIImage(color: CIColor(red: 1, green: 0, blue: 0)).cropped(to: CGRect(x: 0, y: 4, width: 8, height: 4))
            .composited(over: CIImage(color: CIColor(red: 0, green: 0, blue: 1)).cropped(to: CGRect(x: 0, y: 0, width: 8, height: 4)))
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 8, height: 8, mipmapped: false)
        descriptor.usage = [.shaderRead, .shaderWrite, .renderTarget]
        descriptor.storageMode = .shared
        let texture = try XCTUnwrap(device.makeTexture(descriptor: descriptor))
        let commandBuffer = try XCTUnwrap(queue.makeCommandBuffer())
        let destination = PhotoCanvasView.makeDestination(size: size, pixelFormat: .bgra8Unorm, commandBuffer: commandBuffer) { texture }
        _ = try context.ciContext.startTask(toRender: image, to: destination)
        commandBuffer.commit()
        commandBuffer.waitUntilCompleted()

        var bytes = [UInt8](repeating: 0, count: 8 * 8 * 4)
        texture.getBytes(&bytes, bytesPerRow: 8 * 4, from: MTLRegionMake2D(0, 0, 8, 8), mipmapLevel: 0)
        // BGRA; texture row 0 is the top of the screen.
        XCTAssertEqual(bytes[2], 255, "Top row is red")
        XCTAssertEqual(bytes[0], 0)
        let bottom = 7 * 8 * 4
        XCTAssertEqual(bytes[bottom], 255, "Bottom row is blue")
        XCTAssertEqual(bytes[bottom + 2], 0)
    }

    func testCropFramesTheRequestedRegion() {
        var geometry = CropAndStraightenDto.full
        geometry.crop = NormalizedRectDto(x: 0.5, y: 0, width: 0.5, height: 1)
        let output = EditPreviewRenderer.render(source: splitImage(), graph: graph(geometry: geometry))
        XCTAssertEqual(output.size, CGSize(width: 20, height: 20))
        let data = RenderContext.shared.renderRGBA8(output.image, width: 20, height: 20)
        XCTAssertEqual(pixel(data, width: 20, x: 2, y: 10).2, 255, "Right (blue) half only")
        XCTAssertEqual(pixel(data, width: 20, x: 17, y: 10).0, 0)
    }

    func testBeforeModeKeepsFramingButDropsToneAndOverlays() {
        var light = LightAndColorDto.neutral
        light.exposureEv = -2
        var geometry = CropAndStraightenDto.full
        geometry.crop = NormalizedRectDto(x: 0, y: 0, width: 0.5, height: 1)
        let blur = LayerDto(id: "b", name: "Blur", visible: true, kind: .blurRegion(blur: BlurRegionLayerDto(
            shape: .rectangle,
            bounds: NormalizedRectDto(x: 0, y: 0, width: 1, height: 1), borderRadius: 0, intensity: 1, rotationDeg: 0, sourceDetectionId: nil
        )))
        let edited = graph(geometry: geometry, light: light, overlays: [blur])
        XCTAssertEqual(edited.visibleOverlayCount, 1)
        let before = EditPreviewRenderer.render(source: splitImage(), graph: edited, mode: .before)
        let after = EditPreviewRenderer.render(source: splitImage(), graph: edited, mode: .after)
        XCTAssertEqual(before.size, after.size, "Before and After line up pixel for pixel")
        let data = RenderContext.shared.renderRGBA8(before.image, width: 20, height: 20)
        XCTAssertEqual(pixel(data, width: 20, x: 10, y: 10).0, 255, "Unedited tone")
    }

    // MARK: - Render parity with photo-core

    private func parity(store: PhotoStore, photo: PhotoItemDto) throws -> ImageParityMetricsDto {
        let controller = try store.requireController()
        let graph = try store.editGraph(photoId: photo.id)
        let reference = try controller.renderPhotoWithGraph(
            photoId: photo.id,
            editGraph: graph,
            options: RenderOptionsDto(pixelFormat: .rgba8, maxLongEdge: nil, resampleFilter: .catmullRom, applyEdits: true)
        )
        // Same decoded pixels on both sides, so only the edit math is compared.
        let decoded = try controller.decodePhoto(photoId: photo.id, mode: .fullQuality, pixelFormat: .rgba8, maxLongEdge: nil)
        let source = try XCTUnwrap(LoupeImageLoader.makeCGImage(decoded))
        let preview = EditPreviewRenderer.render(source: CIImage(cgImage: source), graph: graph)
        XCTAssertEqual(UInt32(preview.size.width), reference.width)
        XCTAssertEqual(UInt32(preview.size.height), reference.height)
        let pixels = RenderContext.shared.renderRGBA8(preview.image, width: Int(reference.width), height: Int(reference.height))
        return try compareImageBuffers(width: reference.width, height: reference.height, pixelFormat: .rgba8, pixelsA: reference.pixels, pixelsB: pixels)
    }

    func testLightAndColorPreviewMatchesPhotoCoreRender() throws {
        let (store, photos) = try makeShoot(count: 1, gradient: true)
        let photo = photos[0]
        _ = try store.requireController().updateLightAndColor(photoId: photo.id, lightAndColor: LightAndColorDto(
            exposureEv: 0.6, contrast: 0.35, highlights: -0.5, shadows: 0.4, temperature: 0.3, tint: -0.2
        ))
        let metrics = try parity(store: store, photo: photo)
        // RENDER_MATH.md: Light & Color ≥ 48 dB / mean ΔE ≤ 0.35 (exact kernel or LUT fallback).
        XCTAssertGreaterThanOrEqual(metrics.psnrDb, 48, "PSNR \(metrics.psnrDb) dB, mean ΔE \(metrics.meanDeltaE), kernels: \(PreviewKernels.usesMetalKernels)")
        XCTAssertLessThanOrEqual(metrics.meanDeltaE, 0.35)
    }

    func testLightAndColorUniformsMatchCanonicalMath() {
        let uniforms = LightColorUniforms(LightAndColorDto(exposureEv: 1, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0))
        XCTAssertEqual(uniforms.gainR, 2, accuracy: 1e-6)
        // Mid grey + 1 EV: linear 0.214 → 0.428 → sRGB ≈ 0.686.
        let out = uniforms.apply(r: 0.5, g: 0.5, b: 0.5)
        XCTAssertEqual(out.0, 0.686, accuracy: 0.002)
        XCTAssertTrue(LightColorUniforms(.neutral).isIdentity)
        // White balance gains preserve luminance.
        let wb = LightColorUniforms(LightAndColorDto(exposureEv: 0, contrast: 0, highlights: 0, shadows: 0, temperature: 0.7, tint: 0.3))
        XCTAssertEqual(0.2126 * wb.gainR + 0.7152 * wb.gainG + 0.0722 * wb.gainB, 1, accuracy: 1e-5)
    }

    func testCroppedAndBlurredPreviewTracksPhotoCoreRender() throws {
        let (store, photos) = try makeShoot(count: 1, gradient: true)
        let photo = photos[0]
        let controller = try store.requireController()
        var geometry = CropAndStraightenDto.full
        geometry.crop = NormalizedRectDto(x: 0.1, y: 0.2, width: 0.75, height: 0.6)
        _ = try controller.updateCropAndStraighten(photoId: photo.id, geometry: geometry)
        _ = try controller.addBlurRegion(photoId: photo.id, name: nil, blur: BlurRegionLayerDto(
            shape: .rectangle,
            bounds: NormalizedRectDto(x: 0.3, y: 0.3, width: 0.4, height: 0.4), borderRadius: 0.5, intensity: 0.3, rotationDeg: 0, sourceDetectionId: nil
        ))
        let metrics = try parity(store: store, photo: photo)
        // RENDER_MATH.md: Blur Region ≥ 42 dB (the full parity suite is Milestone 5/6).
        XCTAssertGreaterThanOrEqual(metrics.psnrDb, 42, "PSNR \(metrics.psnrDb) dB, mean ΔE \(metrics.meanDeltaE)")
    }

    func testStraightenedCropPreviewMatchesPhotoCoreRender() throws {
        let (store, photos) = try makeShoot(count: 1, gradient: true)
        let photo = photos[0]
        let controller = try store.requireController()
        _ = try controller.updateCropAndStraighten(photoId: photo.id, geometry: CropAndStraightenDto(
            crop: NormalizedRectDto(x: 0.05, y: 0.1, width: 0.8, height: 0.75), straightenDeg: -7.5, quarterTurns: 1, aspectRatioLock: nil
        ))
        let metrics = try parity(store: store, photo: photo)
        // RENDER_MATH.md: Crop & Straighten (rotated resampling) ≥ 40 dB / mean ΔE ≤ 0.75.
        XCTAssertGreaterThanOrEqual(metrics.psnrDb, 40, "PSNR \(metrics.psnrDb) dB, mean ΔE \(metrics.meanDeltaE)")
        XCTAssertLessThanOrEqual(metrics.meanDeltaE, 0.75)
    }

    func testFullCompositePreviewMatchesPhotoCoreRender() throws {
        let (store, photos) = try makeShoot(count: 1, gradient: true)
        let photo = photos[0]
        let controller = try store.requireController()
        _ = try controller.updateSourceAdjustments(photoId: photo.id, adjustments: PhotoAdjustmentsDto(
            geometry: CropAndStraightenDto(crop: NormalizedRectDto(x: 0.1, y: 0.05, width: 0.85, height: 0.9), straightenDeg: 4, quarterTurns: 0, aspectRatioLock: nil),
            lightAndColor: LightAndColorDto(exposureEv: -0.4, contrast: -0.3, highlights: 0.6, shadows: -0.5, temperature: -0.45, tint: 0.35)
        ))
        _ = try controller.addBlurRegion(photoId: photo.id, name: nil, blur: BlurRegionLayerDto(
            shape: .rectangle,
            bounds: NormalizedRectDto(x: 0.2, y: 0.4, width: 0.3, height: 0.3), borderRadius: 1, intensity: 0.25, rotationDeg: 15, sourceDetectionId: nil
        ))
        let metrics = try parity(store: store, photo: photo)
        // RENDER_MATH.md: Full composite ≥ 40 dB / mean ΔE ≤ 0.80.
        XCTAssertGreaterThanOrEqual(metrics.psnrDb, 40, "PSNR \(metrics.psnrDb) dB, mean ΔE \(metrics.meanDeltaE)")
        XCTAssertLessThanOrEqual(metrics.meanDeltaE, 0.8)
    }

    // MARK: - Tabs

    func testEightTabsKeepOrderViewStateAndEditsAcrossSwitching() throws {
        let (store, photos) = try makeShoot(count: 9)
        let tabs = try photos.prefix(8).map { try store.openTab(photoId: $0.id) }
        XCTAssertEqual(store.listTabs().map(\.photoId), photos.prefix(8).map(\.id))

        // Per-tab zoom/pan survives switching through every tab.
        let zoomed = CanvasViewport(zoom: 3, pan: CGPoint(x: 0.1, y: -0.2))
        try store.updateTabViewState(id: tabs[2].id, viewState: zoomed.applied(to: tabs[2].viewState))
        _ = try store.requireController().updateLightAndColor(photoId: photos[2].id, lightAndColor: LightAndColorDto(
            exposureEv: 0.5, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0
        ))
        for tab in tabs.reversed() { try store.activateTab(id: tab.id) }
        try store.activateTab(id: tabs[2].id)
        XCTAssertEqual(store.activeTabId(), tabs[2].id)
        let restored = try XCTUnwrap(store.listTabs().first { $0.id == tabs[2].id })
        let restoredViewport = CanvasViewport(restored.viewState)
        XCTAssertEqual(restoredViewport.zoom, zoomed.zoom, accuracy: 1e-5)
        XCTAssertEqual(restoredViewport.pan.x, zoomed.pan.x, accuracy: 1e-5)
        XCTAssertEqual(restoredViewport.pan.y, zoomed.pan.y, accuracy: 1e-5)
        XCTAssertTrue(restored.isDirty, "Edited photos are marked in their tab")
        XCTAssertEqual(try store.editGraph(photoId: photos[2].id).sourceAdjustments?.lightAndColor.exposureEv, 0.5)

        // Reorder, then close the active tab: photo-core picks the next active tab.
        try store.reorderTab(id: tabs[7].id, to: 0)
        XCTAssertEqual(store.listTabs().first?.id, tabs[7].id)
        let next = try store.closeTab(id: tabs[2].id)
        XCTAssertNotNil(next)
        XCTAssertEqual(store.listTabs().count, 7)
        try store.closeOtherTabs(keeping: tabs[0].id)
        XCTAssertEqual(store.listTabs().map(\.id), [tabs[0].id])
        XCTAssertEqual(store.activeTabId(), tabs[0].id)
    }

    func testUndoRedoStepThroughHistoryAndNotify() throws {
        let (store, photos) = try makeShoot(count: 1)
        let id = photos[0].id
        XCTAssertEqual(store.historyState(photoId: id)?.canUndo, false)
        _ = try store.requireController().updateLightAndColor(photoId: id, lightAndColor: LightAndColorDto(exposureEv: 1, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0))
        XCTAssertEqual(store.historyState(photoId: id)?.canUndo, true)

        let notified = expectation(forNotification: PhotoStore.editsDidChange, object: store) { note in
            note.userInfo?[PhotoStore.photoIdUserInfoKey] as? String == id
        }
        let undone = try XCTUnwrap(try store.undo(photoId: id))
        wait(for: [notified], timeout: 1)
        XCTAssertEqual(undone.sourceAdjustments?.lightAndColor.exposureEv, 0)
        XCTAssertEqual(store.historyState(photoId: id)?.canRedo, true)
        let redone = try XCTUnwrap(try store.redo(photoId: id))
        XCTAssertEqual(redone.sourceAdjustments?.lightAndColor.exposureEv, 1)
        XCTAssertNil(try store.redo(photoId: id), "Nothing left to redo")
    }

    // MARK: - Workspace

    func testWorkspaceSwitchesTabsInstantlyAndRestoresViewports() throws {
        let (store, photos) = try makeShoot(count: 8)
        let tabs = try photos.map { try store.openTab(photoId: $0.id) }
        let zoomed = CanvasViewport(zoom: 2.5, pan: CGPoint(x: -0.15, y: 0.1))
        try store.updateTabViewState(id: tabs[1].id, viewState: zoomed.applied(to: tabs[1].viewState))
        try store.activateTab(id: tabs[0].id)

        // Warm every proxy, as the workspace does when it opens.
        let warmed = expectation(description: "proxies")
        warmed.expectedFulfillmentCount = photos.count
        for photo in photos {
            store.editImages.loadProxy(for: photo) { image in
                XCTAssertNotNil(image)
                warmed.fulfill()
            }
        }
        wait(for: [warmed], timeout: 20)

        let workspace = EditWorkspaceViewController(store: store)
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 1024, height: 768)
        window.rootViewController = UINavigationController(rootViewController: workspace)
        window.makeKeyAndVisible()
        workspace.view.layoutIfNeeded()
        XCTAssertEqual(workspace.activeTabId, tabs[0].id)
        XCTAssertNotNil(workspace.canvas.content, "Cached proxy is shown immediately")

        let start = CACurrentMediaTime()
        for tab in tabs + tabs.reversed() {
            workspace.activate(tabId: tab.id)
            XCTAssertNotNil(workspace.canvas.content)
        }
        let perSwitch = (CACurrentMediaTime() - start) / Double(tabs.count * 2)
        XCTAssertLessThan(perSwitch, 0.05, "Tab switches must not hitch (\(perSwitch * 1000) ms each)")

        workspace.activate(tabId: tabs[1].id)
        let viewport = workspace.canvas.viewport
        XCTAssertEqual(viewport.zoom, zoomed.zoom, accuracy: 0.01)
        XCTAssertEqual(viewport.pan.x, zoomed.pan.x, accuracy: 0.01)
        XCTAssertEqual(viewport.pan.y, zoomed.pan.y, accuracy: 0.01)
        XCTAssertEqual(store.activeTabId(), tabs[1].id)

        // Closing the active tab moves to the tab photo-core picks.
        workspace.closeTab(tabs[1].id)
        XCTAssertEqual(store.listTabs().count, 7)
        XCTAssertEqual(workspace.activeTabId, store.activeTabId())
        window.isHidden = true
    }
}

extension EditWorkspaceTests {
    /// iPhone: the toolbar actions live in the ⋯ menu and Info opens as a native sheet.
    func testCompactMoreMenuAndInfoSheet() throws {
        let root = TestSupport.makeTempDirectory("edit-compact")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = PhotoStore(dataDirectory: root.appendingPathComponent("data"))
        let project = try store.createProject(name: "Compact")
        _ = try store.openProject(id: project.id)
        let file = try TestSupport.writeJPEG(to: root.appendingPathComponent("card/IMG_0001.JPG"), seed: 1)
        _ = try store.requireController().importPhotos(paths: [file.path], mode: .copyToProject)
        let photo = try XCTUnwrap(try store.listPhotos().first)
        _ = try store.openTab(photoId: photo.id)
        _ = try store.requireController().updateLightAndColor(photoId: photo.id, lightAndColor: LightAndColorDto(exposureEv: 0.5, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0))

        let workspace = EditWorkspaceViewController(store: store)
        let navigation = UINavigationController(rootViewController: workspace)
        workspace.traitOverrides.horizontalSizeClass = .compact
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.rootViewController = navigation
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        workspace.view.layoutIfNeeded()

        func titles(_ elements: [UIMenuElement]) -> [String] {
            elements.flatMap { element -> [String] in
                if let menu = element as? UIMenu { return (menu.title.isEmpty ? [] : [menu.title]) + titles(menu.children) }
                if let action = element as? UIAction { return [action.title] }
                return []
            }
        }
        let elements = workspace.moreMenuElements()
        XCTAssertEqual(titles(elements), ["Redo", "Show Before", "Zoom to 100%", "Info", "Mark Completed", "Export"])
        XCTAssertEqual(titles(try XCTUnwrap(workspace.blurButton.menu).children),
                       ["Rectangle", "Circle", "Ellipse", "Brush", "Detect Faces & Plates"])
        XCTAssertFalse(workspace.toolDock.isHidden)
        XCTAssertEqual(workspace.toolDock.frame.midX, workspace.view.bounds.midX, accuracy: 1)
        XCTAssertFalse(workspace.filmstrip.isUserInteractionEnabled)
        // The pill opens the strip in the header's place; the tools stay.
        workspace.tabPill.onTap?()
        XCTAssertTrue(workspace.filmstrip.isUserInteractionEnabled)
        XCTAssertFalse(workspace.filmstrip.isHidden)
        XCTAssertTrue(workspace.toolDock.isUserInteractionEnabled)
        XCTAssertLessThan(workspace.filmstrip.frame.minY, workspace.view.bounds.midY, "The strip sits at the top on iPhone")
        // Picking a photo keeps it open for switching and zooming.
        workspace.filmstrip.onSelect?(photo)
        XCTAssertTrue(workspace.filmstrip.isUserInteractionEnabled)
        // Reaching for a tool closes it.
        workspace.blurButton.sendActions(for: .menuActionTriggered)
        XCTAssertFalse(workspace.filmstrip.isUserInteractionEnabled)
        XCTAssertFalse(workspace.toolDock.isHidden)
        XCTAssertTrue(workspace.undoButton.isEnabled, "An edit exists, so Undo is enabled")
        XCTAssertFalse(workspace.undoButton.isHidden)
        workspace.showInfo()
        let sheet = try XCTUnwrap(workspace.presentedViewController as? UINavigationController)
        XCTAssertTrue(sheet.topViewController is EditInfoViewController)
        XCTAssertEqual(sheet.sheetPresentationController?.detents.count, 2)
    }
}

private extension CropAndStraightenDto {
    static let full = CropAndStraightenDto(crop: NormalizedRectDto(x: 0, y: 0, width: 1, height: 1), straightenDeg: 0, quarterTurns: 0, aspectRatioLock: nil)
}

private extension LightAndColorDto {
    static let neutral = LightAndColorDto(exposureEv: 0, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0)
}
