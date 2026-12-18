import CoreImage
import MetalKit
import UIKit
import UIKit.UIGestureRecognizerSubclass

/// A second contact hands the entire sequence to UIScrollView, even mid-stroke.
private final class SelectionGesture: UIGestureRecognizer {
    weak var tool: LayerToolController?
    private var start: CGPoint?
    private var drawing: Bool { state == .began || state == .changed }

    override func canPrevent(_ other: UIGestureRecognizer) -> Bool { false }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        guard start == nil, touches.count == 1, let touch = touches.first,
              let canvas = view?.superview, tool?.isEnabled == true else {
            cancelDrawing()
            return
        }
        let point = touch.location(in: canvas)
        guard (canvas as? PhotoCanvasView)?.imageFrame.contains(point) == true else {
            state = .failed
            return
        }
        start = point
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        guard let start, let touch = touches.first, let canvas = view?.superview else { return }
        let point = touch.location(in: canvas)
        let translation = CGVector(dx: point.x - start.x, dy: point.y - start.y)
        if !drawing {
            guard hypot(translation.dx, translation.dy) >= 3 else { return }
            state = .began
            tool?.dragBegan(at: start, translation: translation, location: point)
        } else {
            state = .changed
            tool?.dragChanged(translation: translation, location: point)
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        guard let start else { return }
        if drawing {
            if let point = touches.first?.location(in: view?.superview) {
                tool?.dragChanged(translation: CGVector(dx: point.x - start.x, dy: point.y - start.y), location: point)
            }
            tool?.dragEnded()
        } else {
            _ = tool?.handleTap(at: start)
        }
        self.start = nil
        state = .ended
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { cancelDrawing() }

    private func cancelDrawing() {
        let active = drawing
        start = nil
        if active { tool?.cancelDrawing() }
        state = active ? .cancelled : .failed
    }

    override func reset() {
        if start != nil { tool?.cancelDrawing() }
        start = nil
        super.reset()
    }
}

/// What the canvas shows for one photo.
struct CanvasContent {
    /// The edited photo (CI y-up, extent at the origin).
    var after: CIImage
    /// "Before": same framing, unedited tone, overlays hidden.
    var before: CIImage
    /// Canvas size in pixels of the current source (thumbnail, proxy or full resolution).
    var pixelSize: CGSize
    /// Canvas size in pixels at the photo's full captured resolution (defines true 100%).
    var fullResolutionPixelSize: CGSize
    /// `true` once the full-resolution source is in use (no sharper tier left to load).
    var isFullResolution: Bool
}

/// The Crop tool's view of the canvas: the whole photo placed by an explicit transform instead
/// of the scroll view's zoom/pan.
struct CanvasCropPresentation {
    /// Source image (CI y-up, extent at the origin) with Light & Color applied.
    var image: CIImage
    /// Source pixels → canvas points (top-left origin, y down).
    var sourceToView: CGAffineTransform
}

/// The Edit workspace's 120 Hz GPU viewport.
///
/// An `MTKView` drawn on demand by the app's shared Metal-backed `CIContext`, under a
/// transparent `UIScrollView` that supplies native pinch/pan/deceleration/bounce physics. Each
/// scroll or zoom step only re-maps the lazy Core Image graph into the drawable (Core Image
/// evaluates just the visible region), so gestures stay locked to the display refresh rate.
///
/// - Double-tap (or `toggleFocusZoom`) springs between Fit and true 100% (one photo pixel per
///   screen pixel at full resolution) centred on the tap.
/// - Press-and-hold shows **Before** for as long as the finger stays down; `showsBefore` is the
///   sticky toolbar toggle. Switching is a pure redraw: 0 ms.
final class PhotoCanvasView: UIView {
    var onViewportChange: (() -> Void)?
    /// True during a pinch, false on release or a discrete focus zoom.
    var onZoomActivity: ((Bool) -> Void)?
    /// A single tap at a point in canvas coordinates.
    var onSingleTap: ((CGPoint) -> Void)?
    /// Called when press-and-hold starts (`true`) or ends (`false`).
    var onBeforePress: ((Bool) -> Void)?
    /// The view now shows the photo denser than the current source's pixels.
    var onNeedsSharperSource: (() -> Void)?

    /// Chrome-covered margins; Fit places the photo inside the remaining area.
    var fitInsets: UIEdgeInsets = .zero {
        didSet {
            guard fitInsets != oldValue else { return }
            relayout(keeping: viewport)
        }
    }

    /// Changes `fitInsets`, optionally gliding the photo (and its zoom and pan) to the new area
    /// instead of jumping, e.g. while chrome slides in over the canvas. Setting the target of a
    /// glide in progress again leaves it running; any other value ends it.
    func setFitInsets(_ insets: UIEdgeInsets, animated: Bool) {
        if let insetAnimation {
            if insetAnimation.to == insets { return }
            stopInsetAnimation()
        }
        guard animated, insets != fitInsets, window != nil, fittedSize.width > 0, cropPresentation == nil,
              !UIAccessibility.isReduceMotionEnabled
        else {
            fitInsets = insets
            return
        }
        stopZoomAnimation()
        insetAnimation = InsetAnimation(from: fitInsets, to: insets)
        let link = CADisplayLink(target: CanvasDisplayLinkProxy(self), selector: #selector(CanvasDisplayLinkProxy.insetTick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        insetLink = link
    }

    var showsBefore = false {
        didSet {
            guard showsBefore != oldValue else { return }
            requestDraw()
            updateAccessibility()
        }
    }

    private(set) var content: CanvasContent?

    /// Set while the Crop tool is active: draws its presentation and suspends zoom/pan/Before.
    var cropPresentation: CanvasCropPresentation? {
        didSet {
            let cropping = cropPresentation != nil
            if scrollView.isHidden != cropping {
                stopZoomAnimation()
                isPressingBefore = false
                scrollView.isHidden = cropping
                updateAccessibility()
            }
            requestDraw()
        }
    }
    private var pendingViewport: CanvasViewport?
    private var isPressingBefore = false
    private let metalView: MTKView
    private let scrollView = UIScrollView()
    private let selectionGesture = SelectionGesture(target: nil, action: nil)
    private var browsingGestures: [UIGestureRecognizer] = []

    func setSelectionTool(_ tool: LayerToolController?) {
        selectionGesture.isEnabled = false
        selectionGesture.tool = tool
        scrollView.panGestureRecognizer.minimumNumberOfTouches = tool == nil ? 1 : 2
        browsingGestures.forEach { $0.isEnabled = tool == nil }
        selectionGesture.isEnabled = tool != nil
    }

    private let zoomView = UIView()
    private var fittedSize: CGSize = .zero
    private var lastBoundsSize: CGSize = .zero
    private var isApplyingLayout = false
    private var backdrop = CIImage.empty()
    private var zoomLink: CADisplayLink?
    private var insetLink: CADisplayLink?
    private var insetAnimation: InsetAnimation?
    private var zoomAnimation: ZoomAnimation?

    override init(frame: CGRect) {
        let context = RenderContext.shared
        metalView = MTKView(frame: .zero, device: context.device)
        super.init(frame: frame)
        backgroundColor = AppTheme.canvasBackdrop

        metalView.colorPixelFormat = .bgra8Unorm
        metalView.framebufferOnly = false // Core Image may write with compute.
        metalView.enableSetNeedsDisplay = true
        metalView.isPaused = true
        metalView.autoResizeDrawable = true
        metalView.preferredFramesPerSecond = 120
        metalView.isOpaque = true
        metalView.delegate = self
        metalView.isUserInteractionEnabled = false
        metalView.accessibilityIgnoresInvertColors = true
        (metalView.layer as? CAMetalLayer)?.colorspace = context.sRGB
        metalView.frame = bounds
        metalView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(metalView)

        scrollView.frame = bounds
        scrollView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        scrollView.backgroundColor = .clear
        scrollView.delegate = self
        scrollView.showsVerticalScrollIndicator = false
        scrollView.showsHorizontalScrollIndicator = false
        scrollView.contentInsetAdjustmentBehavior = .never
        scrollView.decelerationRate = .fast
        scrollView.bouncesZoom = true
        scrollView.alwaysBounceVertical = false
        scrollView.alwaysBounceHorizontal = false
        scrollView.minimumZoomScale = 1
        scrollView.maximumZoomScale = 4
        zoomView.backgroundColor = .clear
        zoomView.isUserInteractionEnabled = false
        scrollView.addSubview(zoomView)
        addSubview(scrollView)

        let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap(_:)))
        doubleTap.numberOfTapsRequired = 2
        scrollView.addGestureRecognizer(doubleTap)
        let singleTap = UITapGestureRecognizer(target: self, action: #selector(handleSingleTap(_:)))
        singleTap.require(toFail: doubleTap)
        scrollView.addGestureRecognizer(singleTap)
        let press = UILongPressGestureRecognizer(target: self, action: #selector(handleBeforePress(_:)))
        press.minimumPressDuration = 0.3
        press.allowableMovement = 12
        scrollView.addGestureRecognizer(press)
        browsingGestures = [singleTap, doubleTap, press]
        selectionGesture.isEnabled = false
        scrollView.addGestureRecognizer(selectionGesture)

        isAccessibilityElement = true
        accessibilityTraits = [.image, .allowsDirectInteraction]
        updateBackdrop()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: PhotoCanvasView, _: UITraitCollection) in
            view.updateBackdrop()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    deinit {
        zoomLink?.invalidate()
    }

    // MARK: - Content

    /// Shows a different photo (tab switch), restoring its saved viewport.
    func setContent(_ content: CanvasContent?, viewport: CanvasViewport) {
        stopZoomAnimation()
        isPressingBefore = false
        self.content = content
        // With nothing to show yet, remember the tab's viewport for the first image.
        pendingViewport = content == nil ? viewport : nil
        relayout(keeping: viewport)
        updateAccessibility()
    }

    /// Replaces the image for the same photo (sharper source arrived, or the edit graph
    /// changed). The viewport is kept; the layout only changes if the aspect ratio did.
    func updateContent(_ content: CanvasContent) {
        let previous = self.content
        self.content = content
        let oldAspect = previous.map { $0.pixelSize.width / max($0.pixelSize.height, 1) }
        let newAspect = content.pixelSize.width / max(content.pixelSize.height, 1)
        if let oldAspect, abs(oldAspect - newAspect) / newAspect < 0.002 {
            updateZoomLimits()
            requestDraw()
            checkSourceDensity()
        } else {
            let target = pendingViewport ?? viewport
            pendingViewport = nil
            relayout(keeping: target)
        }
    }

    /// The tab's current zoom & pan.
    var viewport: CanvasViewport {
        CanvasViewportMath.viewport(
            zoom: scrollView.zoomScale,
            contentOffset: scrollView.contentOffset,
            contentSize: scrollView.contentSize,
            bounds: scrollView.bounds.size,
            fitInsets: fitInsets
        )
    }

    /// The photo is at Fit (not zoomed in), so a vertical swipe has nothing to pan.
    var isAtFitZoom: Bool { scrollView.zoomScale <= scrollView.minimumZoomScale + 0.01 }

    var isShowingBefore: Bool { cropPresentation == nil && (showsBefore || isPressingBefore) }

    // MARK: - Zoom readout

    /// Zoom at which one full-resolution photo pixel maps to one screen pixel.
    var oneToOneZoom: CGFloat {
        guard let content else { return 1 }
        return LoupeZoomMath.oneToOneScale(imagePixelSize: content.fullResolutionPixelSize, fittedSize: fittedSize, screenScale: screenScale)
    }

    /// `Fit` or the percentage of true 1:1.
    var zoomReadout: String {
        LoupeZoomMath.readout(zoomScale: scrollView.zoomScale, oneToOne: oneToOneZoom)
    }

    private var screenScale: CGFloat {
        window?.screen.scale ?? traitCollection.displayScale
    }

    // MARK: - Layout

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != lastBoundsSize {
            let keep = lastBoundsSize == .zero ? nil : viewport
            lastBoundsSize = bounds.size
            relayout(keeping: keep ?? viewport)
        }
    }

    private func relayout(keeping target: CanvasViewport) {
        guard bounds.width > 0, bounds.height > 0 else { return }
        stopZoomAnimation()
        isApplyingLayout = true
        defer { isApplyingLayout = false }

        scrollView.minimumZoomScale = 1
        scrollView.zoomScale = 1
        let area = bounds.inset(by: fitInsets).size
        fittedSize = content.map { CanvasViewportMath.fittedSize(imageSize: $0.pixelSize, in: area) } ?? .zero
        zoomView.frame = CGRect(origin: .zero, size: fittedSize)
        scrollView.contentSize = fittedSize
        updateZoomLimits()

        let zoom = min(max(target.zoom, scrollView.minimumZoomScale), scrollView.maximumZoomScale)
        scrollView.zoomScale = zoom
        updateInsets()
        let offset = CanvasViewportMath.contentOffset(
            for: CanvasViewport(zoom: zoom, pan: target.pan),
            fittedSize: fittedSize,
            bounds: scrollView.bounds.size,
            fitInsets: fitInsets
        )
        scrollView.contentOffset = CanvasViewportMath.clampedOffset(offset, contentSize: scrollView.contentSize, bounds: scrollView.bounds.size, insets: scrollView.contentInset)
        requestDraw()
        onViewportChange?()
        checkSourceDensity()
    }

    private func updateZoomLimits() {
        scrollView.maximumZoomScale = max(scrollView.zoomScale, LoupeZoomMath.maximumScale(oneToOne: oneToOneZoom))
    }

    private func updateInsets() {
        let insets = CanvasViewportMath.centeringInsets(contentSize: scrollView.contentSize, bounds: scrollView.bounds.size, fitInsets: fitInsets)
        if scrollView.contentInset != insets {
            scrollView.contentInset = insets
        }
    }

    // MARK: - Drawing

    func requestDraw() {
        metalView.setNeedsDisplay()
    }

    private func updateBackdrop() {
        let color = AppTheme.canvasBackdrop.resolvedColor(with: traitCollection)
        backgroundColor = color
        backdrop = CIImage(color: CIColor(color: color))
        requestDraw()
    }

    /// Requests the full-resolution source once the photo is shown denser than its pixels.
    private func checkSourceDensity() {
        guard let content, !content.isFullResolution, content.pixelSize.width > 0, fittedSize.width > 0 else { return }
        let screenPixelsPerSourcePixel = scrollView.zoomScale * fittedSize.width * screenScale / content.pixelSize.width
        if screenPixelsPerSourcePixel > 1.05 {
            onNeedsSharperSource?()
        }
    }

    private func updateAccessibility() {
        accessibilityValue = [isShowingBefore ? "Before" : nil, "Zoom \(zoomReadout)"].compactMap { $0 }.joined(separator: ", ")
    }

    // MARK: - Focus zoom (Fit ↔ 100%)

    /// Springs between Fit and true 100% around `point` (canvas coordinates) or the centre.
    func toggleFocusZoom(at point: CGPoint? = nil) {
        guard fittedSize.width > 0 else { return }
        stopZoomAnimation()
        scrollView.setContentOffset(scrollView.contentOffset, animated: false)

        onZoomActivity?(false)
        let fromScale = scrollView.zoomScale
        let isZoomedIn = fromScale > scrollView.minimumZoomScale + 0.01
        let toScale = isZoomedIn
            ? scrollView.minimumZoomScale
            : min(scrollView.maximumZoomScale, LoupeZoomMath.focusScale(oneToOne: oneToOneZoom))
        // Anchor in unscaled content (zoom view) coordinates.
        let viewPoint = point ?? CanvasViewportMath.fitAreaCenter(bounds: bounds.size, fitInsets: fitInsets)
        var anchor = CGPoint(
            x: (scrollView.contentOffset.x + viewPoint.x) / fromScale,
            y: (scrollView.contentOffset.y + viewPoint.y) / fromScale
        )
        anchor.x = anchor.x.clamped(0, fittedSize.width)
        anchor.y = anchor.y.clamped(0, fittedSize.height)
        let fromScreen = CGPoint(x: anchor.x * fromScale - scrollView.contentOffset.x, y: anchor.y * fromScale - scrollView.contentOffset.y)
        // The anchor glides to the centre of the fit area, clamped so no gap opens at the edges.
        let toContent = CGSize(width: fittedSize.width * toScale, height: fittedSize.height * toScale)
        let toInsets = CanvasViewportMath.centeringInsets(contentSize: toContent, bounds: bounds.size, fitInsets: fitInsets)
        let center = CanvasViewportMath.fitAreaCenter(bounds: bounds.size, fitInsets: fitInsets)
        let endOffset = CanvasViewportMath.clampedOffset(
            CGPoint(x: anchor.x * toScale - center.x, y: anchor.y * toScale - center.y),
            contentSize: toContent,
            bounds: bounds.size,
            insets: toInsets
        )
        let toScreen = CGPoint(x: anchor.x * toScale - endOffset.x, y: anchor.y * toScale - endOffset.y)
        let animation = ZoomAnimation(anchor: anchor, fromScale: fromScale, toScale: toScale, fromScreen: fromScreen, toScreen: toScreen)

        if UIAccessibility.isReduceMotionEnabled {
            apply(animation, progress: 1)
            return
        }
        zoomAnimation = animation
        let link = CADisplayLink(target: CanvasDisplayLinkProxy(self), selector: #selector(CanvasDisplayLinkProxy.tick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        zoomLink = link
    }

    /// Animates back to Fit (tab switches keep zoom; this is for explicit resets).
    func zoomToFit() {
        guard scrollView.zoomScale > scrollView.minimumZoomScale + 0.01 else { return }
        toggleFocusZoom()
    }

    private struct ZoomAnimation {
        let anchor: CGPoint
        let fromScale: CGFloat
        let toScale: CGFloat
        let fromScreen: CGPoint
        let toScreen: CGPoint
        var startTime: CFTimeInterval?
    }

    fileprivate func zoomAnimationTick(_ link: CADisplayLink) {
        guard var animation = zoomAnimation else {
            stopZoomAnimation()
            return
        }
        let start = animation.startTime ?? link.timestamp
        animation.startTime = start
        zoomAnimation = animation
        let elapsed = link.targetTimestamp - start
        if elapsed >= LoupeZoomMath.zoomAnimationDuration {
            apply(animation, progress: 1)
            stopZoomAnimation()
        } else {
            apply(animation, progress: LoupeZoomMath.springProgress(elapsed: elapsed))
        }
    }

    private func apply(_ animation: ZoomAnimation, progress: CGFloat) {
        // Geometric interpolation keeps the perceived zoom speed uniform.
        let scale = exp(log(animation.fromScale) + (log(animation.toScale) - log(animation.fromScale)) * progress)
        scrollView.zoomScale = scale
        let screen = CGPoint(
            x: animation.fromScreen.x + (animation.toScreen.x - animation.fromScreen.x) * progress,
            y: animation.fromScreen.y + (animation.toScreen.y - animation.fromScreen.y) * progress
        )
        scrollView.contentOffset = CanvasViewportMath.clampedOffset(
            CGPoint(x: animation.anchor.x * scale - screen.x, y: animation.anchor.y * scale - screen.y),
            contentSize: scrollView.contentSize,
            bounds: scrollView.bounds.size,
            insets: scrollView.contentInset
        )
    }

    private struct InsetAnimation {
        let from: UIEdgeInsets
        let to: UIEdgeInsets
        var startTime: CFTimeInterval?
        /// Matches the glass chrome's spring so photo and chrome move together.
        static let duration: CFTimeInterval = 0.45
    }

    fileprivate func insetAnimationTick(_ link: CADisplayLink) {
        guard var animation = insetAnimation else {
            stopInsetAnimation()
            return
        }
        let start = animation.startTime ?? link.timestamp
        animation.startTime = start
        insetAnimation = animation
        let t = min(1, (link.targetTimestamp - start) / InsetAnimation.duration)
        // Ease out (cubic): quick to respond, soft to land.
        let p = 1 - pow(1 - t, 3)
        func mix(_ a: CGFloat, _ b: CGFloat) -> CGFloat { a + (b - a) * p }
        let from = animation.from, to = animation.to
        fitInsets = UIEdgeInsets(top: mix(from.top, to.top), left: mix(from.left, to.left),
                                 bottom: mix(from.bottom, to.bottom), right: mix(from.right, to.right))
        if t >= 1 {
            fitInsets = to
            stopInsetAnimation()
        }
    }

    /// Lands a glide in progress on its target at once.
    private func finishInsetAnimation() {
        guard let target = insetAnimation?.to else { return }
        stopInsetAnimation()
        fitInsets = target
    }

    private func stopInsetAnimation() {
        insetLink?.invalidate()
        insetLink = nil
        insetAnimation = nil
    }

    private func stopZoomAnimation() {
        zoomLink?.invalidate()
        zoomLink = nil
        zoomAnimation = nil
    }

    // MARK: - Gestures

    @objc private func handleDoubleTap(_ gesture: UITapGestureRecognizer) {
        toggleFocusZoom(at: gesture.location(in: self))
    }

    @objc private func handleSingleTap(_ gesture: UITapGestureRecognizer) {
        onSingleTap?(gesture.location(in: self))
    }

    @objc private func handleBeforePress(_ gesture: UILongPressGestureRecognizer) {
        switch gesture.state {
        case .began:
            guard !isPressingBefore else { return }
            isPressingBefore = true
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            requestDraw()
            onBeforePress?(true)
        case .ended, .cancelled, .failed:
            guard isPressingBefore else { return }
            isPressingBefore = false
            requestDraw()
            onBeforePress?(false)
        default:
            break
        }
        updateAccessibility()
    }

    override func accessibilityActivate() -> Bool {
        toggleFocusZoom()
        return true
    }

    /// Where the rendered canvas (`content.pixelSize`) currently sits, in this view's points.
    var imageFrame: CGRect {
        guard content != nil, cropPresentation == nil else { return .null }
        return CGRect(origin: CGPoint(x: -scrollView.contentOffset.x, y: -scrollView.contentOffset.y), size: scrollView.contentSize)
    }
}

// MARK: - MTKViewDelegate

extension PhotoCanvasView: MTKViewDelegate {
    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        requestDraw()
    }

    func draw(in view: MTKView) {
        let context = RenderContext.shared
        let drawableSize = view.drawableSize
        guard drawableSize.width > 0, drawableSize.height > 0,
              let queue = context.commandQueue,
              let commandBuffer = queue.makeCommandBuffer(),
              let drawable = view.currentDrawable
        else { return }

        let target = CGRect(origin: .zero, size: drawableSize)
        var frame = backdrop.cropped(to: target)
        if let crop = cropPresentation {
            let scale = drawableSize.width / max(view.bounds.width, 1)
            // Canvas points (y down) → drawable pixels (CI y-up).
            let toDrawable = CGAffineTransform(a: scale, b: 0, c: 0, d: -scale, tx: 0, ty: drawableSize.height)
            frame = crop.image.samplingLinear()
                .transformed(by: crop.sourceToView.concatenating(toDrawable))
                .composited(over: frame)
                .cropped(to: target)
        } else if let content {
            let image = isShowingBefore ? content.before : content.after
            // Points → drawable pixels (the drawable may not match the screen scale exactly).
            let scale = drawableSize.width / max(view.bounds.width, 1)
            let transform = CanvasViewportMath.drawTransform(
                imageSize: content.pixelSize,
                contentSize: scrollView.contentSize,
                contentOffset: scrollView.contentOffset,
                screenScale: scale,
                drawableHeight: drawableSize.height
            )
            // Crisp pixels when inspecting beyond 2:1, smooth filtering otherwise.
            let sampled = transform.a >= 2 ? image.samplingNearest() : image.samplingLinear()
            frame = sampled.transformed(by: transform).composited(over: frame).cropped(to: target)
        }

        let destination = Self.makeDestination(
            size: drawableSize,
            pixelFormat: view.colorPixelFormat,
            commandBuffer: commandBuffer
        ) { drawable.texture }
        _ = try? context.ciContext.startTask(toRender: frame, to: destination)
        commandBuffer.present(drawable)
        commandBuffer.commit()
    }

    /// Render destination for a drawable texture. Metal textures store their **top** row first,
    /// while Core Image's (and `CanvasViewportMath.drawTransform`'s) space is y-up, so the
    /// destination must be flipped or the photo shows upside down (mirrored vertically).
    static func makeDestination(
        size: CGSize,
        pixelFormat: MTLPixelFormat,
        commandBuffer: MTLCommandBuffer,
        texture: @escaping () -> MTLTexture
    ) -> CIRenderDestination {
        let destination = CIRenderDestination(
            width: Int(size.width),
            height: Int(size.height),
            pixelFormat: pixelFormat,
            commandBuffer: commandBuffer,
            mtlTextureProvider: texture
        )
        destination.colorSpace = RenderContext.shared.sRGB
        destination.isFlipped = true
        return destination
    }
}

// MARK: - UIScrollViewDelegate

extension PhotoCanvasView: UIScrollViewDelegate {
    func viewForZooming(in scrollView: UIScrollView) -> UIView? {
        zoomView
    }

    func scrollViewDidEndZooming(_ scrollView: UIScrollView, with view: UIView?, atScale scale: CGFloat) {
        onZoomActivity?(false)
    }

    func scrollViewWillBeginZooming(_ scrollView: UIScrollView, with view: UIView?) {
        onZoomActivity?(true)
        selectionGesture.tool?.cancelDrawing()
        finishInsetAnimation()
        stopZoomAnimation()
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        selectionGesture.tool?.cancelDrawing()
        // A touch interrupts the focus-zoom spring, like Photos.
        finishInsetAnimation()
        stopZoomAnimation()
    }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        updateInsets()
        requestDraw()
        guard !isApplyingLayout else { return }
        updateAccessibility()
        onViewportChange?()
        checkSourceDensity()
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        requestDraw()
        guard !isApplyingLayout else { return }
        onViewportChange?()
    }
}

/// Breaks the CADisplayLink → target retain cycle.
private final class CanvasDisplayLinkProxy {
    weak var canvas: PhotoCanvasView?

    init(_ canvas: PhotoCanvasView) {
        self.canvas = canvas
    }

    @objc func tick(_ link: CADisplayLink) {
        guard let canvas else {
            link.invalidate()
            return
        }
        canvas.zoomAnimationTick(link)
    }

    @objc func insetTick(_ link: CADisplayLink) {
        guard let canvas else {
            link.invalidate()
            return
        }
        canvas.insetAnimationTick(link)
    }
}
