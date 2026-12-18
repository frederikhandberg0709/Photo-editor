import CoreImage
import UIKit

/// Drives the **Crop & Straighten** tool while it is active.
///
/// The canvas shows the whole photo (Light & Color applied) turned so the crop frame is an
/// upright rectangle (`CropSpace`), with `CropOverlayView` on top:
///
/// - **Handles**: the photo stays still and the frame follows the finger (aspect lock, minimum
///   size and photo bounds enforced); on release the frame glides back to fill the canvas.
/// - **Inside the frame**: the photo moves under a fixed frame.
/// - **Straighten**: the photo turns under a fixed frame and zooms so no empty corner ever shows
///   — the frame is `photo-core`'s safe-clamped crop (`compute_safe_crop_transform`).
///
/// Every continuous drag is one `photo-core` gesture (one undo step); rotate, aspect presets
/// and resets are single transactions. `photo-core` stays the owner of the geometry.
final class CropToolController {
    private let store: PhotoStore
    private weak var canvas: PhotoCanvasView?
    private let overlay: CropOverlayView

    private(set) var photoId: String
    private var fullSize: CGSize
    private var sourceImage: CGImage
    private var source: CIImage
    private var tonedSource: CIImage
    private var light: LightAndColorDto?
    private(set) var geometry: CropAndStraightenDto
    private var space: CropSpace
    private(set) var frame: CGRect = .zero
    private(set) var display: CropDisplay = .identity
    private var lastGraph: PhotoEditGraphDto?

    private enum Interaction {
        case resize(CropHandle, start: CGRect, display: CropDisplay)
        case move(start: CGRect)
        case straighten(baseCrop: NormalizedRectDto)
    }

    private var interaction: Interaction?
    private var animation: (from: CropDisplay, to: CropDisplay, start: CFTimeInterval?)?
    private var displayLink: CADisplayLink?

    /// Canvas area (points) the frame is fitted into.
    var fitArea: CGRect = .zero {
        didSet {
            guard fitArea != oldValue else { return }
            if interaction == nil {
                stopAnimation()
                display = CropDisplay.fit(frame, in: fitArea)
            }
            render()
        }
    }

    /// A new graph from `photo-core`; `committed` = a finished undo step (not a live update).
    var onGraphChange: ((PhotoEditGraphDto, Bool) -> Void)?
    /// A handle/photo drag or straighten started (`true`) or ended.
    var onInteraction: ((Bool) -> Void)?
    var onError: ((Error) -> Void)?

    init(store: PhotoStore, canvas: PhotoCanvasView, overlay: CropOverlayView, photoId: String, fullSize: CGSize, source: CGImage, graph: PhotoEditGraphDto) {
        self.store = store
        self.canvas = canvas
        self.overlay = overlay
        self.photoId = photoId
        let image = CIImage(cgImage: source)
        sourceImage = source
        self.source = image
        self.fullSize = Self.resolvedSize(fullSize, image: image)
        tonedSource = image
        geometry = graph.sourceAdjustments?.geometry ?? .identity
        space = CropSpace(sourceSize: self.fullSize, geometry: geometry)
        lastGraph = graph
        apply(graph: graph, animated: false)

        overlay.onBegin = { [weak self] handle in self?.beginDrag(handle) }
        overlay.onChange = { [weak self] translation in self?.changeDrag(translation) }
        overlay.onEnd = { [weak self] in self?.endDrag() }
    }

    deinit {
        displayLink?.invalidate()
    }

    var isInteracting: Bool { interaction != nil }
    var frameIsPortrait: Bool { frame.height > frame.width }

    /// Shows another photo, a sharper source or an externally changed graph (undo, tab switch).
    func sync(photoId: String, fullSize: CGSize, source: CGImage, graph: PhotoEditGraphDto) {
        if photoId != self.photoId { finishInteraction() }
        self.photoId = photoId
        if source !== sourceImage {
            sourceImage = source
            self.source = CIImage(cgImage: source)
            light = nil
        }
        self.fullSize = Self.resolvedSize(fullSize, image: self.source)
        guard interaction == nil else { return }
        apply(graph: graph, animated: false)
    }

    /// Ends the tool: commits an unfinished drag and hands the canvas back.
    func finish() {
        finishInteraction()
        stopAnimation()
        canvas?.cropPresentation = nil
    }

    // MARK: - Discrete actions

    func rotate(clockwise: Bool) {
        perform { try $0.store.rotateQuarterTurn(photoId: $0.photoId, clockwise: clockwise) }
    }

    func setAspect(_ preset: CropAspectPreset, portrait: Bool) {
        perform { try $0.store.setCropAspectRatioLock(photoId: $0.photoId, preset.lock(portrait: portrait)) }
    }

    func reset() {
        perform { try $0.store.updateCropAndStraighten(photoId: $0.photoId, .identity) }
    }

    func resetStraighten() {
        var next = geometry
        next.straightenDeg = 0
        perform { try $0.store.updateCropAndStraighten(photoId: $0.photoId, next) }
    }

    private func perform(_ change: (CropToolController) throws -> PhotoEditGraphDto) {
        finishInteraction()
        do {
            let graph = try change(self)
            apply(graph: graph, animated: true)
            onGraphChange?(graph, true)
        } catch {
            onError?(error)
        }
    }

    // MARK: - Straighten (dial)

    func beginStraighten() {
        guard interaction == nil else { return }
        stopAnimation()
        do {
            try store.beginGesture(photoId: photoId, label: "Straighten")
        } catch {
            onError?(error)
            return
        }
        interaction = .straighten(baseCrop: geometry.crop)
        onInteraction?(true)
        render()
    }

    func changeStraighten(_ degrees: Float) {
        guard case .straighten(let baseCrop) = interaction else { return }
        var next = geometry
        next.crop = baseCrop
        next.straightenDeg = degrees
        guard let graph = writeGesture(next) else { return }
        geometry = graph.sourceAdjustments?.geometry ?? next
        space = CropSpace(sourceSize: fullSize, geometry: geometry)
        frame = space.frame(for: geometry)
        // The frame holds still on screen; the photo turns and zooms under it.
        display = CropDisplay.fit(frame, in: fitArea)
        render()
    }

    func endStraighten() {
        guard case .straighten = interaction else { return }
        commitInteraction(animateToFit: false)
    }

    // MARK: - Frame drags (overlay)

    private func beginDrag(_ handle: CropHandle) {
        guard interaction == nil else { return }
        stopAnimation()
        do {
            try store.beginGesture(photoId: photoId, label: "Crop")
        } catch {
            onError?(error)
            return
        }
        interaction = handle.isMove ? .move(start: frame) : .resize(handle, start: frame, display: display)
        UIImpactFeedbackGenerator(style: .light).impactOccurred(intensity: 0.6)
        onInteraction?(true)
        render()
    }

    private func changeDrag(_ translation: CGVector) {
        switch interaction {
        case .resize(let handle, let start, let frozen):
            let delta = CGVector(dx: translation.dx / frozen.scale, dy: translation.dy / frozen.scale)
            let ratio = geometry.aspectRatioLock?.pixelRatio(orientedAspect: space.turnedAspect)
            let minimum = space.minimumSide(displayScale: frozen.scale)
            frame = space.resized(start, handle: handle, delta: delta, ratio: ratio, minimumSide: minimum)
        case .move(let start):
            // The photo follows the finger, so the frame moves the other way over it.
            let delta = CGVector(dx: -translation.dx / display.scale, dy: -translation.dy / display.scale)
            frame = space.moved(start, by: delta)
            display = CropDisplay.fit(frame, in: fitArea)
        default:
            return
        }
        var next = geometry
        next.crop = space.requestedCrop(for: frame)
        if let graph = writeGesture(next) {
            geometry = graph.sourceAdjustments?.geometry ?? next
        }
        render()
    }

    private func endDrag() {
        switch interaction {
        case .resize, .move:
            commitInteraction(animateToFit: true)
        default:
            break
        }
    }

    // MARK: - Gesture plumbing

    private func writeGesture(_ next: CropAndStraightenDto) -> PhotoEditGraphDto? {
        do {
            let graph = try store.updateGesture(photoId: photoId, update: .cropAndStraighten(geometry: next))
            lastGraph = graph
            onGraphChange?(graph, false)
            return graph
        } catch {
            onError?(error)
            return nil
        }
    }

    private func commitInteraction(animateToFit: Bool) {
        interaction = nil
        do {
            try store.commitGesture(photoId: photoId)
        } catch {
            onError?(error)
        }
        onInteraction?(false)
        if let graph = (try? store.editGraph(photoId: photoId)) ?? lastGraph {
            lastGraph = graph
            onGraphChange?(graph, true)
        }
        if animateToFit {
            animate(to: CropDisplay.fit(frame, in: fitArea))
        } else {
            render()
        }
    }

    private func finishInteraction() {
        guard interaction != nil else { return }
        commitInteraction(animateToFit: false)
    }

    // MARK: - State & rendering

    private func apply(graph: PhotoEditGraphDto, animated: Bool) {
        lastGraph = graph
        let previousTurns = geometry.quarterTurns
        geometry = graph.sourceAdjustments?.geometry ?? .identity
        let nextLight = graph.sourceAdjustments?.lightAndColor
        if nextLight != light || light == nil {
            light = nextLight
            tonedSource = nextLight.map { PreviewKernels.applyLightAndColor(source, $0) } ?? source
        }
        space = CropSpace(sourceSize: fullSize, geometry: geometry)
        frame = space.frame(for: geometry)
        let target = CropDisplay.fit(frame, in: fitArea)
        if animated, previousTurns == geometry.quarterTurns, display != .identity, !UIAccessibility.isReduceMotionEnabled {
            animate(to: target)
        } else {
            stopAnimation()
            display = target
            render()
        }
    }

    private func render() {
        guard let canvas, fitArea.width > 0 else { return }
        let transform = space.sourceToFrameSpace(imageSize: source.extent.size).concatenating(display.transform)
        canvas.cropPresentation = CanvasCropPresentation(image: tonedSource, sourceToView: transform)
        var fine = false
        if case .straighten = interaction { fine = true }
        overlay.apply(frameRect: display.toView(frame), fineGrid: fine, interacting: interaction != nil, pixelSize: frame.size)
    }

    private static func resolvedSize(_ size: CGSize, image: CIImage) -> CGSize {
        size.width > 0 && size.height > 0 ? size : image.extent.size
    }

    // MARK: - Glide back to fit

    private func animate(to target: CropDisplay) {
        stopAnimation()
        guard !UIAccessibility.isReduceMotionEnabled, display != target else {
            display = target
            render()
            return
        }
        animation = (display, target, nil)
        let link = CADisplayLink(target: CropDisplayLinkProxy(self), selector: #selector(CropDisplayLinkProxy.tick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        displayLink = link
    }

    fileprivate func tick(_ link: CADisplayLink) {
        guard var animation else {
            stopAnimation()
            return
        }
        let start = animation.start ?? link.timestamp
        animation.start = start
        self.animation = animation
        let elapsed = link.targetTimestamp - start
        if elapsed >= LoupeZoomMath.zoomAnimationDuration {
            display = animation.to
            stopAnimation()
        } else {
            display = CropDisplay.interpolate(animation.from, animation.to, frame: frame, progress: LoupeZoomMath.springProgress(elapsed: elapsed))
        }
        render()
    }

    private func stopAnimation() {
        displayLink?.invalidate()
        displayLink = nil
        animation = nil
    }
}

/// Breaks the CADisplayLink → target retain cycle.
private final class CropDisplayLinkProxy {
    weak var controller: CropToolController?

    init(_ controller: CropToolController) {
        self.controller = controller
    }

    @objc func tick(_ link: CADisplayLink) {
        guard let controller else {
            link.invalidate()
            return
        }
        controller.tick(link)
    }
}

extension CropAndStraightenDto {
    /// Full frame, level, unrotated, no aspect lock.
    static let identity = CropAndStraightenDto(crop: NormalizedRectDto(x: 0, y: 0, width: 1, height: 1), straightenDeg: 0, quarterTurns: 0, aspectRatioLock: nil)
}
