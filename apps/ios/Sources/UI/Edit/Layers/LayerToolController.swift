import UIKit

/// A blur / placed-image parameter edited from the Layers panel.
enum LayerParameter: Equatable {
    case borderRadius, intensity, opacity, rotation

    var title: String {
        switch self {
        case .borderRadius: return "Corner Radius"
        case .intensity: return "Blur Intensity"
        case .opacity: return "Opacity"
        case .rotation: return "Rotation"
        }
    }
}

/// Drives layer manipulation and full-canvas blur selection.
///
/// - **Select**: tap a layer on the photo (repeated taps cycle through overlapping layers), or
///   pick it in the Layers panel. Tapping empty canvas clears the selection.
/// - **Draw Blur** (armed from the panel or `B`): drag on the photo to draw a new blur region —
///   it is created at touch-down and follows the finger live on the GPU — or tap for a default
///   one. One undo step ("Draw Blur").
/// - **Selected layer**: drag the body to move, corner/edge handles to resize (placed images
///   keep their aspect ratio while locked), the knob above a placed image to rotate (snaps to
///   quarter turns), or pinch / twist with both fingers on it. Each continuous manipulation is
///   one `photo-core` gesture, i.e. one undo step.
///
/// The overlay claims only layer manipulation. Selection runs on the canvas scroll view so
/// a second contact can cancel drawing and navigate the photo.
///
/// Geometry is always written to and read back from `photo-core` (which clamps it); the
/// controller keeps only transient touch state and the selection.
final class LayerToolController: NSObject {
    private let store: PhotoStore
    private weak var canvas: PhotoCanvasView?
    private let overlay: LayerOverlayView

    private(set) var photoId: String
    private(set) var graph: PhotoEditGraphDto
    private(set) var selectedLayerId: String?
    private(set) var isDrawArmed = false
    /// Off while Before is shown or chrome is hidden: nothing is drawn or claimed.
    var isEnabled = true {
        didSet {
            guard isEnabled != oldValue else { return }
            if !isEnabled { finishInteraction() }
            render()
        }
    }

    /// A new graph from `photo-core`; `committed` = a finished undo step (not a live update).
    var onGraphChange: ((PhotoEditGraphDto, Bool) -> Void)?
    var onSelectionChange: ((String?) -> Void)?
    /// A canvas manipulation started (`true`) or ended — chrome steps back meanwhile.
    var onInteraction: ((Bool) -> Void)?
    var onError: ((Error) -> Void)?

    /// Phase of a continuous input (a recognizer, or a test driving the tool directly).
    enum Phase {
        case began, changed, ended
    }

    /// A move / pinch / twist of the selected layer. The live values of each input are kept with
    /// their values at the last re-base; re-basing whenever an input joins or leaves means the
    /// hand-over between one-finger drag and two-finger pinch/twist never jumps.
    private struct Manipulation {
        let layerId: String
        /// The box at the last re-base.
        var start: LayerBox
        /// The box last written to `photo-core`.
        var current: LayerBox
        var pan: CGVector?
        var panOrigin: CGVector = .zero
        var pinch: (centroid: CGPoint, scale: CGFloat)?
        var pinchOrigin: (centroid: CGPoint, scale: CGFloat) = (.zero, 1)
        var twist: CGFloat?
        var twistOrigin: CGFloat = 0

        var isActive: Bool { pan != nil || pinch != nil || twist != nil }

        mutating func rebase() {
            start = current
            panOrigin = pan ?? .zero
            pinchOrigin = pinch ?? (.zero, 1)
            twistOrigin = twist ?? 0
        }

        func box(in space: LayerSpace) -> LayerBox {
            var translation = CGVector.zero
            var scale: CGFloat = 1
            if let pinch {
                // Two fingers: the centroid moves the layer.
                translation = CGVector(dx: pinch.centroid.x - pinchOrigin.centroid.x, dy: pinch.centroid.y - pinchOrigin.centroid.y)
                scale = pinch.scale / max(pinchOrigin.scale, 1e-3)
            } else if let pan {
                translation = CGVector(dx: pan.dx - panOrigin.dx, dy: pan.dy - panOrigin.dy)
            }
            let rotation = twist.map { $0 - twistOrigin } ?? 0
            return space.transformed(start, translation: translation, scale: scale, rotation: rotation)
        }
    }

    private enum Interaction {
        case draw(start: CGPoint, layerId: String)
        case resize(LayerHandle, layerId: String, start: LayerBox)
        case rotate(layerId: String, start: LayerBox, snapped: Bool)
        case manipulate(Manipulation)
        /// A Layers-panel slider drag.
        case parameter(layerId: String)
    }

    private var interaction: Interaction?
    private var recognizers: [UIGestureRecognizer] = []
    private let snapFeedback = UIImpactFeedbackGenerator(style: .light)

    /// Blur settings for newly drawn regions (the last ones the photographer chose).
    static let shapes: [BlurShapeDto] = [.rectangle, .circle, .ellipse, .brush(points: [], diameter: 1)]
    static var brushWidth: CGFloat {
        get { CGFloat(UserDefaults.standard.object(forKey: "layers.brushWidth") as? Double ?? 32) }
        set { UserDefaults.standard.set(Double(newValue), forKey: "layers.brushWidth") }
    }
    private var stroke: [CGPoint] = []
    private var previousSelection: String?
    private var latestBlurId: String?
    var hasDrawingSelection: Bool {
        isDrawArmed && latestBlurId != nil && selectedLayerId == latestBlurId
    }
    private var canManipulateSelection: Bool {
        !isDrawArmed || hasDrawingSelection
    }

    static var defaultPixelated: Bool {
        get { UserDefaults.standard.bool(forKey: "layers.pixelated") }
        set { UserDefaults.standard.set(newValue, forKey: "layers.pixelated") }
    }

    var usesPixelation: Bool {
        if canManipulateSelection, let blur = selectedLayer?.blur { return blur.pixelated }
        return Self.defaultPixelated
    }

    func choosePixelation(_ enabled: Bool) {
        finishInteraction()
        Self.defaultPixelated = enabled
        guard canManipulateSelection, let layer = selectedLayer, var blur = layer.blur,
              blur.pixelated != enabled, beginGesture("Change Blur Style") else { return }
        blur.pixelated = enabled
        write(.blurRegion(layerId: layer.id, blur: blur))
        commitInteraction()
    }

    static var defaultShape: BlurShapeDto {
        get {
            let index = UserDefaults.standard.integer(forKey: "layers.blurShape")
            return shapes.indices.contains(index) ? shapes[index] : .rectangle
        }
        set { UserDefaults.standard.set(shapes.firstIndex(of: newValue), forKey: "layers.blurShape") }
    }

    private static func sizeKey(_ shape: BlurShapeDto) -> String { "layers.blurSize.\(shape)" }

    private func rememberSize() {
        guard let space = currentSpace, let layer = selectedLayer, let blur = layer.blur,
              let box = space.box(for: layer) else { return }
        if blur.shape.isBrush { return }
        let edge = min(space.imageRect.width, space.imageRect.height)
        UserDefaults.standard.set([Double(box.size.width / edge), Double(box.size.height / edge)],
                                  forKey: Self.sizeKey(blur.shape))
    }

    private static func lastSize(_ shape: BlurShapeDto) -> CGSize? {
        guard let size = UserDefaults.standard.array(forKey: sizeKey(shape)) as? [Double],
              size.count == 2 else { return nil }
        return CGSize(width: size[0], height: size[1])
    }

    static var defaultBorderRadius: Float {
        get { UserDefaults.standard.object(forKey: "layers.blurBorderRadius") as? Float ?? 0.35 }
        set { UserDefaults.standard.set(newValue, forKey: "layers.blurBorderRadius") }
    }

    static var defaultIntensity: Float {
        get { UserDefaults.standard.object(forKey: "layers.blurIntensity") as? Float ?? 0.75 }
        set { UserDefaults.standard.set(newValue, forKey: "layers.blurIntensity") }
    }

    init(store: PhotoStore, canvas: PhotoCanvasView, overlay: LayerOverlayView, photoId: String, graph: PhotoEditGraphDto, selectedLayerId: String?) {
        self.store = store
        self.canvas = canvas
        self.overlay = overlay
        self.photoId = photoId
        self.graph = graph
        super.init()
        self.selectedLayerId = selectedLayerId.flatMap { graph.layer(id: $0)?.isSourcePhoto == false ? $0 : nil }
        overlay.isHidden = false
        installRecognizers()
        render()
    }

    var isInteracting: Bool { interaction != nil }

    var selectedLayer: LayerDto? {
        selectedLayerId.flatMap { graph.layer(id: $0) }
    }

    /// Shows another photo or an externally changed graph (undo/redo, panel actions).
    func sync(photoId: String, graph: PhotoEditGraphDto, selectedLayerId: String?) {
        if photoId != self.photoId {
            finishInteraction()
            self.photoId = photoId
            self.graph = graph
            setDrawArmed(false)
            select(selectedLayerId, notify: false)
        } else {
            guard interaction == nil else { return }
            self.graph = graph
            if let selected = self.selectedLayerId, graph.layer(id: selected) == nil {
                select(nil)
            }
        }
        render()
    }

    /// Ends the tool: commits an unfinished manipulation and releases the canvas.
    func finish() {
        finishInteraction()
        setDrawArmed(false)
        removeRecognizers()
        overlay.clear()
        overlay.isHidden = true
    }

    // MARK: - Selection & draw mode

    func select(_ layerId: String?, notify: Bool = true) {
        let id = layerId.flatMap { graph.layer(id: $0)?.isSourcePhoto == false ? $0 : nil }
        guard id != selectedLayerId else {
            render()
            return
        }
        if case .parameter = interaction { finishInteraction() }
        selectedLayerId = id
        render()
        if notify { onSelectionChange?(id) }
    }

    func setDrawArmed(_ armed: Bool) {
        guard armed != isDrawArmed else { return }
        finishInteraction()
        latestBlurId = nil
        isDrawArmed = armed
        canvas?.setSelectionTool(armed ? self : nil)
        render()
    }

    func chooseShape(_ shape: BlurShapeDto) {
        finishInteraction()
        guard !isDrawArmed, !shape.isBrush else { return }
        guard let layer = selectedLayer, var blur = layer.blur, blur.shape != shape,
              let space = currentSpace, let box = space.box(for: layer),
              beginGesture("Change Blur Shape") else { return }
        if shape == .circle {
            // Cover the long axis of the old selection when fitting a circle.
            blur.bounds = space.bounds(for: space.circle(at: box.center, diameter: max(box.size.width, box.size.height)))
            blur.rotationDeg = 0
        }
        blur.shape = shape
        write(.blurRegion(layerId: layer.id, blur: blur))
        commitInteraction()
    }

    func selectDrawingRegion(_ id: String) {
        guard isDrawArmed, graph.layer(id: id)?.blur != nil else { return }
        let wasSelected = selectedLayerId == id
        latestBlurId = id
        select(id)
        if wasSelected { onSelectionChange?(id) }
    }

    /// Handles a single tap on the canvas; `false` when the tap means nothing to the tool.
    func handleTap(at point: CGPoint) -> Bool {
        guard isEnabled, let space = currentSpace else { return false }
        if isDrawArmed, space.imageRect.contains(point) {
            if let hit = Self.visibleLayers(at: point, in: graph, space: space).first(where: { $0.blur != nil }) {
                selectDrawingRegion(hit.id)
                return true
            }
            let shape = Self.defaultShape
            if case .brush = shape {
                stroke = [point]
                addBlur(box: brushBox(in: space), space: space)
                stroke.removeAll()
            } else {
                addBlur(box: space.defaultBox(at: point, shape: shape, relativeSize: Self.lastSize(shape)), space: space)
            }
            return true
        }
        // Topmost first; tapping the selected layer again reaches the one beneath it.
        let hits = Self.visibleLayers(at: point, in: graph, space: space)
        if !hits.isEmpty {
            let next: LayerDto
            if let index = hits.firstIndex(where: { $0.id == selectedLayerId }) {
                next = hits[(index + 1) % hits.count]
            } else {
                next = hits[0]
            }
            if next.id != selectedLayerId { UISelectionFeedbackGenerator().selectionChanged() }
            select(next.id)
            return true
        }
        if selectedLayerId != nil {
            select(nil)
            return true
        }
        return false
    }

    /// Visible overlays under `point`, topmost first.
    static func visibleLayers(at point: CGPoint, in graph: PhotoEditGraphDto, space: LayerSpace) -> [LayerDto] {
        graph.overlays.reversed().filter { layer in
            guard layer.visible, let box = space.box(for: layer) else { return false }
            if let path = layer.blur?.shape.brushPath(in: box) { return path.contains(point) }
            if let blur = layer.blur, blur.shape != .rectangle {
                return box.roundedPath(borderRadius: 0, oval: true).contains(point)
            }
            return box.contains(point, slop: 4)
        }
    }

    // MARK: - Rendering

    private var currentSpace: LayerSpace? {
        guard let canvas else { return nil }
        let frame = canvas.imageFrame
        guard !frame.isNull, frame.width > 0, frame.height > 0 else { return nil }
        return LayerSpace(imageRect: frame)
    }

    /// Redraws outlines and handles for the current viewport (call on zoom/pan too).
    func render() {
        guard isEnabled, let space = currentSpace else {
            overlay.clear()
            return
        }
        // Show only the live stroke or the most recently completed blur while drawing.
        if !canManipulateSelection {
            if case .draw = interaction, let tip = stroke.last {
                let width = min(Self.brushWidth, space.imageRect.width, space.imageRect.height)
                let cursor = LayerBox(center: tip, size: CGSize(width: width, height: width), rotation: 0)
                overlay.apply(items: [.init(box: cursor, borderRadius: nil, oval: true, isHidden: false)], selection: nil)
            } else if case .draw = interaction, let layer = selectedLayer, let blur = layer.blur,
               let box = space.box(for: layer), !blur.shape.isBrush {
                overlay.apply(items: [.init(box: box, borderRadius: CGFloat(blur.borderRadius),
                                            oval: blur.shape != .rectangle, isHidden: false)], selection: nil)
            } else {
                overlay.clear()
            }
            return
        }
        var items: [LayerOverlayView.Item] = []
        var selection: LayerOverlayView.Selection?
        for layer in graph.overlays {
            if isDrawArmed && layer.id != selectedLayerId { continue }
            guard let box = space.box(for: layer) else { continue }
            let item = LayerOverlayView.Item(
                box: box,
                borderRadius: layer.blur.map { CGFloat($0.borderRadius) },
                oval: layer.blur.map { $0.shape != .rectangle } ?? false,
                brush: layer.blur.flatMap { $0.shape.isBrush ? $0.shape : nil },
                isHidden: !layer.visible
            )
            if layer.id == selectedLayerId {
                let handles = LayerHandleSet(layer: layer)
                let points = (LayerHandle.corners + (handles.edges ? LayerHandle.edges : [])).map { space.handlePoint($0, of: box) }
                let knob = handles.rotate
                    ? (point: space.handlePoint(.rotate, of: box), stem: box.toView(CGPoint(x: 0, y: -box.size.height / 2)))
                    : nil
                selection = LayerOverlayView.Selection(item: item, handles: points, knob: knob)
            } else {
                items.append(item)
            }
        }
        overlay.apply(items: items, selection: selection)
    }

    // MARK: - Panel parameters (sliders, aspect lock)

    /// Starts a slider drag on the selected layer (one undo step labelled with the slider).
    func beginParameter(_ parameter: LayerParameter, label: String? = nil) {
        finishInteraction()
        guard let layer = selectedLayer else { return }
        do {
            try store.beginGesture(photoId: photoId, label: label ?? parameter.title)
            interaction = .parameter(layerId: layer.id)
        } catch {
            onError?(error)
        }
    }

    func changeParameter(_ parameter: LayerParameter, value: Float) {
        guard case .parameter(let layerId) = interaction, let layer = graph.layer(id: layerId),
              let update = Self.update(layer, parameter: parameter, value: value)
        else { return }
        write(update)
    }

    func endParameter() {
        guard case .parameter = interaction else { return }
        commitInteraction()
    }

    /// A discrete change (double-tap reset) as its own labelled undo step.
    func setParameter(_ parameter: LayerParameter, value: Float, label: String) {
        beginParameter(parameter, label: label)
        guard case .parameter = interaction else { return }
        changeParameter(parameter, value: value)
        commitInteraction()
    }

    func toggleAspectLock() {
        finishInteraction()
        guard let layer = selectedLayer, var placed = layer.placed else { return }
        placed.aspectLocked.toggle()
        do {
            try store.updatePlacedImage(photoId: photoId, layerId: layer.id, placed)
            reloadCommitted()
        } catch {
            onError?(error)
        }
    }

    private static func update(_ layer: LayerDto, parameter: LayerParameter, value: Float) -> GestureUpdateDto? {
        switch layer.kind {
        case .blurRegion(var blur):
            switch parameter {
            case .borderRadius:
                blur.borderRadius = value
                defaultBorderRadius = value
            case .intensity:
                blur.intensity = value
                defaultIntensity = value
            case .rotation: blur.rotationDeg = value
            case .opacity: return nil
            }
            return .blurRegion(layerId: layer.id, blur: blur)
        case .placedImage(var placed):
            switch parameter {
            case .opacity: placed.opacity = value
            case .rotation: placed.rotationDeg = value
            case .borderRadius, .intensity: return nil
            }
            return .placedImage(layerId: layer.id, placed: placed)
        case .sourcePhoto:
            return nil
        }
    }

    // MARK: - Adding layers

    private func brushBox(in space: LayerSpace) -> LayerBox {
        let rect = space.imageRect
        let width = min(Self.brushWidth, rect.width, rect.height)
        let radius = width / 2
        var bounds = CGRect.null
        for point in stroke {
            bounds = bounds.union(CGRect(x: point.x - radius, y: point.y - radius, width: width, height: width))
        }
        bounds = bounds.intersection(rect)
        let size = CGSize(width: min(rect.width, max(width, bounds.width, space.minimumSize.width)),
                          height: min(rect.height, max(width, bounds.height, space.minimumSize.height)))
        return space.moved(LayerBox(center: CGPoint(x: bounds.midX, y: bounds.midY), size: size, rotation: 0), by: .zero)
    }

    private func brushShape(in box: LayerBox) -> BlurShapeDto {
        let points = stroke.map { point in
            BrushPointDto(x: Float((point.x - box.center.x) / box.size.width + 0.5),
                          y: Float((point.y - box.center.y) / box.size.height + 0.5))
        }
        return .brush(points: points, diameter: Float(min(1, Self.brushWidth / min(box.size.width, box.size.height))))
    }

    private func appendSample(_ point: CGPoint, in space: LayerSpace) {
        let rect = space.imageRect
        let p = CGPoint(x: point.x.clamped(rect.minX, rect.maxX), y: point.y.clamped(rect.minY, rect.maxY))
        if let last = stroke.last, hypot(last.x - p.x, last.y - p.y) < 1 { return }
        stroke.append(p)
    }

    func cancelDrawing() {
        guard isDrawArmed else { return }
        let restoreId: String?
        switch interaction {
        case .draw: restoreId = previousSelection
        case .resize, .manipulate: restoreId = selectedLayerId
        default: return
        }
        interaction = nil
        stroke.removeAll()
        do {
            if let restored = try store.cancelGesture(photoId: photoId) { graph = restored }
        } catch { onError?(error) }
        select(restoreId)
        onInteraction?(false)
        reloadCommitted()
    }

    private func newBlur(box: LayerBox, space: LayerSpace) -> BlurRegionLayerDto {
        BlurRegionLayerDto(
            shape: stroke.isEmpty ? Self.defaultShape : brushShape(in: box), bounds: space.bounds(for: box),
            borderRadius: Self.defaultBorderRadius, intensity: Self.defaultIntensity,
            rotationDeg: 0, sourceDetectionId: nil, pixelated: Self.defaultPixelated
        )
    }

    private func addBlur(box: LayerBox, space: LayerSpace) {
        finishInteraction()
        let blur = newBlur(box: box, space: space)
        do {
            let layer = try store.addBlurRegion(photoId: photoId, blur)
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            latestBlurId = layer.id
            reloadCommitted()
            select(layer.id)
        } catch {
            onError?(error)
        }
    }

    /// Normalized bounds for a newly placed asset: centred, fitting 30 % of the photo on both
    /// axes with the asset's own aspect ratio (normalized boxes are relative to the canvas, so
    /// the canvas aspect is folded in). `nil` when either size is unknown.
    static func placedImageBounds(assetSize: CGSize, canvasSize: CGSize) -> NormalizedRectDto? {
        guard assetSize.width > 0, assetSize.height > 0, canvasSize.width > 0, canvasSize.height > 0 else { return nil }
        let scale = min(0.3 * canvasSize.width / assetSize.width, 0.3 * canvasSize.height / assetSize.height)
        let width = Float(assetSize.width * scale / canvasSize.width)
        let height = Float(assetSize.height * scale / canvasSize.height)
        return NormalizedRectDto(x: 0.5 - width / 2, y: 0.5 - height / 2, width: width, height: height)
    }

    // MARK: - Gesture plumbing

    private func write(_ update: GestureUpdateDto) {
        do {
            graph = try store.updateGesture(photoId: photoId, update: update)
            onGraphChange?(graph, false)
            render()
        } catch {
            onError?(error)
        }
    }

    private func beginGesture(_ label: String) -> Bool {
        do {
            try store.beginGesture(photoId: photoId, label: label)
            return true
        } catch {
            onError?(error)
            return false
        }
    }

    private func commitInteraction() {
        if case .draw(_, let id) = interaction { latestBlurId = id }
        let wasCanvas: Bool
        if case .parameter = interaction { wasCanvas = false } else { wasCanvas = interaction != nil }
        interaction = nil
        stroke.removeAll(keepingCapacity: true)
        do {
            try store.commitGesture(photoId: photoId)
        } catch {
            onError?(error)
        }
        if wasCanvas { onInteraction?(false) }
        reloadCommitted()
    }

    private func reloadCommitted() {
        if let fresh = try? store.editGraph(photoId: photoId) { graph = fresh }
        onGraphChange?(graph, true)
        render()
    }

    private func finishInteraction() {
        guard interaction != nil else { return }
        commitInteraction()
    }

    private func beginCanvasInteraction(_ next: Interaction, label: String) -> Bool {
        guard beginGesture(label) else { return false }
        interaction = next
        onInteraction?(true)
        return true
    }

    private func kindName(_ layer: LayerDto) -> String {
        layer.placed != nil ? "Image" : "Blur"
    }
}

// MARK: - Touch routing (LayerOverlayView)

extension LayerToolController: UIGestureRecognizerDelegate {
    /// Only the selected layer's body and handles intercept canvas touches outside selection.
    func claimsTouch(at point: CGPoint) -> Bool {
        guard isEnabled, !isDrawArmed, let space = currentSpace else { return false }
        switch interaction {
        case nil, .manipulate:
            break
        default:
            return false
        }
        return selectionHit(at: point, in: space) != nil
    }

    private func selectionHit(at point: CGPoint, in space: LayerSpace) -> (LayerDto, LayerBox, LayerHandle)? {
        guard canManipulateSelection, let layer = selectedLayer, let box = space.box(for: layer),
              let handle = space.handle(at: point, of: box, handles: LayerHandleSet(layer: layer))
        else { return nil }
        if handle == .move, let path = layer.blur?.shape.brushPath(in: box), !path.contains(point) { return nil }
        return (layer, box, handle)
    }

    fileprivate func installRecognizers() {
        let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        pan.maximumNumberOfTouches = 1
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(handlePinch(_:)))
        let twist = UIRotationGestureRecognizer(target: self, action: #selector(handleTwist(_:)))
        let tap = UITapGestureRecognizer(target: self, action: #selector(handleTap(_:)))
        for recognizer in [pan, pinch, twist, tap] as [UIGestureRecognizer] {
            recognizer.delegate = self
            overlay.addGestureRecognizer(recognizer)
        }
        recognizers = [pan, pinch, twist, tap]
        overlay.claimsTouch = { [weak self] point in self?.claimsTouch(at: point) ?? false }
    }

    fileprivate func removeRecognizers() {
        recognizers.forEach { overlay.removeGestureRecognizer($0) }
        recognizers = []
        overlay.claimsTouch = nil
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        // Drag, pinch and twist combine; the tap stays on its own.
        !(gestureRecognizer is UITapGestureRecognizer) && !(other is UITapGestureRecognizer)
            && recognizers.contains(gestureRecognizer) && recognizers.contains(other)
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        if isDrawArmed { return false }
        if gestureRecognizer is UIRotationGestureRecognizer { return selectedLayer?.placed != nil }
        return true
    }

    @objc private func handlePan(_ pan: UIPanGestureRecognizer) {
        let t = pan.translation(in: overlay)
        let translation = CGVector(dx: t.x, dy: t.y)
        let location = pan.location(in: overlay)
        switch pan.state {
        case .began:
            dragBegan(at: CGPoint(x: location.x - t.x, y: location.y - t.y), translation: translation, location: location)
        case .changed:
            dragChanged(translation: translation, location: location)
        case .ended, .cancelled, .failed:
            dragEnded()
        default:
            break
        }
    }

    @objc private func handlePinch(_ pinch: UIPinchGestureRecognizer) {
        guard let phase = Self.phase(pinch) else { return }
        // A pinch reports its centroid only while both fingers are down.
        let centroid = pinch.numberOfTouches >= 2 ? pinch.location(in: overlay) : nil
        pinchChanged(phase, centroid: centroid, scale: pinch.scale)
    }

    @objc private func handleTwist(_ rotation: UIRotationGestureRecognizer) {
        guard let phase = Self.phase(rotation) else { return }
        twistChanged(phase, rotation: rotation.rotation)
    }

    @objc private func handleTap(_ tap: UITapGestureRecognizer) {
        _ = handleTap(at: tap.location(in: overlay))
    }

    private static func phase(_ recognizer: UIGestureRecognizer) -> Phase? {
        switch recognizer.state {
        case .began: return .began
        case .changed: return .changed
        case .ended, .cancelled, .failed: return .ended
        default: return nil
        }
    }

    // MARK: One-finger drags

    /// A one-finger drag that started at `start` (canvas points) and has moved by `translation`
    /// to `location`: handle resize / knob rotate / body move of the selected layer, or draws a
    /// new blur region while Draw Blur is armed.
    func dragBegan(at start: CGPoint, translation: CGVector, location: CGPoint) {
        if case .manipulate(var manipulation) = interaction {
            // A finger lands while a pinch is running.
            manipulation.pan = translation
            manipulation.rebase()
            interaction = .manipulate(manipulation)
            return
        }
        guard interaction == nil, let space = currentSpace else { return }
        if let (layer, box, handle) = selectionHit(at: start, in: space) {
            snapFeedback.prepare()
            switch handle {
            case .rotate:
                guard beginCanvasInteraction(.rotate(layerId: layer.id, start: box, snapped: false), label: "Rotate \(kindName(layer))") else { return }
            case .resize:
                guard beginCanvasInteraction(.resize(handle, layerId: layer.id, start: box), label: "Resize \(kindName(layer))") else { return }
            case .move:
                // The origin stays at zero so the movement that recognized the drag counts.
                var manipulation = Manipulation(layerId: layer.id, start: box, current: box)
                manipulation.pan = .zero
                guard beginCanvasInteraction(.manipulate(manipulation), label: "Move \(kindName(layer))") else { return }
            }
            UIImpactFeedbackGenerator(style: .light).impactOccurred(intensity: 0.5)
            dragChanged(translation: translation, location: location)
            return
        }

        guard isDrawArmed else { return }
        // Draw: the region exists from touch-down and follows the finger (one undo step).
        previousSelection = selectedLayerId
        stroke.removeAll(keepingCapacity: true)
        let shape = Self.defaultShape
        if shape.isBrush {
            appendSample(start, in: space)
            appendSample(location, in: space)
        }
        let box = shape.isBrush ? brushBox(in: space) : space.drawnBox(from: start, to: location, shape: shape)
        guard beginGesture(shape.isBrush ? "Paint Blur" : "Draw Blur") else { return }
        do {
            let blur = newBlur(box: box, space: space)
            let layer = try store.addBlurRegion(photoId: photoId, blur)
            interaction = .draw(start: start, layerId: layer.id)
            onInteraction?(true)
            if let fresh = try? store.editGraph(photoId: photoId) { graph = fresh }
            onGraphChange?(graph, false)
            select(layer.id)
        } catch {
            _ = try? store.cancelGesture(photoId: photoId)
            onError?(error)
        }
    }

    func dragChanged(translation: CGVector, location: CGPoint) {
        guard let space = currentSpace, let interaction else { return }
        switch interaction {
        case .draw(let start, let layerId):
            guard let layer = graph.layer(id: layerId), var blur = layer.blur else { return }
            if blur.shape.isBrush {
                let count = stroke.count
                appendSample(location, in: space)
                guard stroke.count != count else { return }
                let box = brushBox(in: space)
                blur.bounds = space.bounds(for: box)
                blur.shape = brushShape(in: box)
            } else {
                blur.bounds = space.bounds(for: space.drawnBox(from: start, to: location, shape: blur.shape))
            }
            write(.blurRegion(layerId: layerId, blur: blur))
        case .resize(let handle, let layerId, let start):
            guard let layer = graph.layer(id: layerId) else { return }
            let locked = layer.placed?.aspectLocked == true || layer.blur?.shape == .circle || layer.blur?.shape.isBrush == true
            let box = space.resized(start, handle: handle, translation: translation, aspectLocked: locked)
            write(Self.geometryUpdate(layer, bounds: space.bounds(for: box), rotation: box.rotation))
        case .rotate(let layerId, let start, let wasSnapped):
            guard let layer = graph.layer(id: layerId) else { return }
            let (angle, snapped) = LayerSpace.rotation(pointingAt: location, center: start.center)
            if snapped, !wasSnapped { snapFeedback.impactOccurred() }
            self.interaction = .rotate(layerId: layerId, start: start, snapped: snapped)
            write(Self.geometryUpdate(layer, bounds: space.bounds(for: start), rotation: angle))
        case .manipulate(var manipulation):
            guard manipulation.pan != nil else { return }
            manipulation.pan = translation
            apply(manipulation, space: space)
        case .parameter:
            break
        }
    }

    func dragEnded() {
        guard let interaction else { return }
        switch interaction {
        case .manipulate(var manipulation):
            manipulation.pan = nil
            endInput(manipulation)
        case .draw, .resize:
            rememberSize()
            commitInteraction()
        case .rotate:
            commitInteraction()
        case .parameter:
            break
        }
    }

    // MARK: Two-finger pinch & twist

    /// Pinch on the selected layer: scales about its centre while the centroid moves it.
    func pinchChanged(_ phase: Phase, centroid: CGPoint?, scale: CGFloat) {
        switch phase {
        case .began:
            guard let centroid, var manipulation = manipulationForTwoFingers(label: "Resize") else { return }
            manipulation.pinch = (centroid, scale)
            manipulation.rebase()
            interaction = .manipulate(manipulation)
        case .changed:
            guard case .manipulate(var manipulation) = interaction, manipulation.pinch != nil, let centroid, let space = currentSpace else { return }
            manipulation.pinch = (centroid, scale)
            apply(manipulation, space: space)
        case .ended:
            guard case .manipulate(var manipulation) = interaction, manipulation.pinch != nil else { return }
            rememberSize()
            manipulation.pinch = nil
            endInput(manipulation)
        }
    }

    /// Two-finger twist on a selected placed image.
    func twistChanged(_ phase: Phase, rotation: CGFloat) {
        switch phase {
        case .began:
            guard selectedLayer?.placed != nil, var manipulation = manipulationForTwoFingers(label: "Rotate") else { return }
            manipulation.twist = rotation
            manipulation.rebase()
            interaction = .manipulate(manipulation)
        case .changed:
            guard case .manipulate(var manipulation) = interaction, manipulation.twist != nil, let space = currentSpace else { return }
            manipulation.twist = rotation
            apply(manipulation, space: space)
        case .ended:
            guard case .manipulate(var manipulation) = interaction, manipulation.twist != nil else { return }
            manipulation.twist = nil
            endInput(manipulation)
        }
    }

    /// The running manipulation, or a new one on the selected layer (opening its gesture).
    private func manipulationForTwoFingers(label: String) -> Manipulation? {
        if case .manipulate(let manipulation) = interaction { return manipulation }
        guard interaction == nil, let space = currentSpace, let layer = selectedLayer, let box = space.box(for: layer) else { return nil }
        let manipulation = Manipulation(layerId: layer.id, start: box, current: box)
        guard beginCanvasInteraction(.manipulate(manipulation), label: "\(label) \(kindName(layer))") else { return nil }
        return manipulation
    }

    private func apply(_ manipulation: Manipulation, space: LayerSpace) {
        guard let layer = graph.layer(id: manipulation.layerId) else { return }
        var manipulation = manipulation
        manipulation.current = manipulation.box(in: space)
        interaction = .manipulate(manipulation)
        let box = manipulation.current
        write(Self.geometryUpdate(layer, bounds: space.bounds(for: box), rotation: box.rotation))
    }

    /// An input left the manipulation: keep going with the others, or commit when none is left.
    private func endInput(_ manipulation: Manipulation) {
        var manipulation = manipulation
        manipulation.rebase()
        interaction = .manipulate(manipulation)
        if !manipulation.isActive { commitInteraction() }
    }

    private static func geometryUpdate(_ layer: LayerDto, bounds: NormalizedRectDto, rotation: CGFloat) -> GestureUpdateDto {
        switch layer.kind {
        case .placedImage(var placed):
            placed.bounds = bounds
            placed.rotationDeg = LayerSpace.degrees(rotation)
            return .placedImage(layerId: layer.id, placed: placed)
        case .blurRegion(var blur):
            blur.bounds = bounds
            blur.rotationDeg = LayerSpace.degrees(rotation)
            return .blurRegion(layerId: layer.id, blur: blur)
        case .sourcePhoto:
            return .moveLayer(layerId: layer.id, deltaX: 0, deltaY: 0)
        }
    }
}
