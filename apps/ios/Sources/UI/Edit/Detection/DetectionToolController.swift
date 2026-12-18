import UIKit

/// Drives **Detect Faces & Plates** on the canvas.
///
/// - Runs `AppleNeuralDetector` for the active photo off the main thread (`photo-core`'s
///   detection cache makes revisiting a photo or tab instant) while the canvas keeps panning
///   and zooming.
/// - Draws every detection inside the crop with `DetectionOverlayView`, projected by
///   `photo-core` through the current crop / straighten.
/// - Taps toggle a detection's selection (`photo-core` keeps the multi-selection per photo);
///   **All Faces** / **All Plates** add every visible one, **Clear** empties it.
/// - While detections are selected, **Border Radius** / **Blur Intensity** preview live on the
///   GPU (a preview graph: the real graph plus the blur regions the selection would create) and
///   **Apply Blur (N)** turns them into editable, linked blur layers in one undo step.
final class DetectionToolController {
    enum Phase: Equatable {
        case detecting
        case ready
        case failed(String)
    }

    /// Fractional padding around a detected box when it becomes a blur layer (Vision's face boxes
    /// are tight around the features).
    static let padding: Float = 0.15

    private let store: PhotoStore
    private weak var canvas: PhotoCanvasView?
    private let overlay: DetectionOverlayView
    /// The photo's in-memory editing proxy (`nil` → `photo-core` decodes its own).
    private let imageProvider: (String) -> CGImage?

    private(set) var photoId: String
    private(set) var graph: PhotoEditGraphDto
    private(set) var detections: [ProjectedDetectionDto] = []
    private(set) var phase: Phase = .detecting
    /// The last finished run (timing and cache use), for diagnostics and tests.
    private(set) var lastRun: PhotoStore.DetectionRun?
    private var runToken = 0

    /// Blur settings the next Apply uses (shared with Draw Blur's "last chosen" settings).
    private(set) var borderRadius: Float = LayerToolController.defaultBorderRadius
    private(set) var intensity: Float = LayerToolController.defaultIntensity

    /// Off while Before is shown or chrome is hidden: nothing drawn, no preview, taps ignored.
    var isEnabled = true {
        didSet {
            guard isEnabled != oldValue else { return }
            render()
            onPreviewChange?()
        }
    }

    /// Detections, selection or phase changed (update the bar).
    var onChange: (() -> Void)?
    /// The preview graph changed (re-render the canvas).
    var onPreviewChange: (() -> Void)?
    /// Apply finished: `photo-core`'s new graph and what it did.
    var onApplied: ((PhotoEditGraphDto, BatchBlurResultDto) -> Void)?
    var onError: ((Error) -> Void)?

    init(store: PhotoStore, canvas: PhotoCanvasView, overlay: DetectionOverlayView, photoId: String, graph: PhotoEditGraphDto, imageProvider: @escaping (String) -> CGImage?) {
        self.store = store
        self.canvas = canvas
        self.overlay = overlay
        self.photoId = photoId
        self.graph = graph
        self.imageProvider = imageProvider
        overlay.isHidden = false
        overlay.onActivate = { [weak self] id in self?.toggle(id) }
        // Cached results (and any selection) show immediately; inference only runs on a miss.
        detections = (try? store.projectedDetections(photoId: photoId)) ?? []
        render()
        detect()
    }

    /// Ends the tool (any selection stays in `photo-core` for when it is reopened).
    func finish() {
        runToken += 1
        overlay.onActivate = nil
        overlay.clear()
        overlay.isHidden = true
    }

    /// Follows the active photo and its graph (undo/redo, crop changes, new blur layers).
    func sync(photoId: String, graph: PhotoEditGraphDto) {
        if photoId != self.photoId {
            self.photoId = photoId
            self.graph = graph
            detections = (try? store.projectedDetections(photoId: photoId)) ?? []
            render()
            onChange?()
            onPreviewChange?()
            detect()
            return
        }
        guard graph != self.graph else {
            render()
            return
        }
        self.graph = graph
        reload()
    }

    // MARK: - Detection

    /// Runs the detectors (cache first unless `force`).
    func detect(force: Bool = false) {
        runToken += 1
        let token = runToken
        let photoId = self.photoId
        let image = imageProvider(photoId)
        phase = .detecting
        onChange?()
        Task { @MainActor [weak self, store] in
            do {
                let run = try await store.detectObjects(photoId: photoId, image: image, force: force)
                guard let self, self.runToken == token, self.photoId == photoId else { return }
                self.lastRun = run
                self.detections = run.detections
                self.phase = .ready
                self.render()
                self.onChange?()
                self.onPreviewChange?()
                self.announceResults()
            } catch {
                guard let self, self.runToken == token else { return }
                self.phase = .failed(error.localizedDescription)
                self.onChange?()
            }
        }
    }

    /// Re-reads projections, selection and links from `photo-core`.
    func reload() {
        detections = (try? store.projectedDetections(photoId: photoId)) ?? detections
        render()
        onChange?()
        onPreviewChange?()
    }

    // MARK: - Counts

    var visibleDetections: [ProjectedDetectionDto] {
        detections.filter { $0.isVisibleInCrop && $0.orientedBounds != nil }
    }

    var faceCount: Int { visibleDetections.filter(\.isFace).count }
    var plateCount: Int { visibleDetections.filter(\.isPlate).count }

    /// Selected detections inside the crop (what Apply blurs).
    var selectedDetections: [ProjectedDetectionDto] {
        visibleDetections.filter(\.isSelected)
    }

    var selectedCount: Int { selectedDetections.count }

    /// "3 faces · 1 plate".
    static func summary(faces: Int, plates: Int) -> String {
        guard faces + plates > 0 else { return "No faces or plates found" }
        var parts: [String] = []
        if faces > 0 { parts.append(faces == 1 ? "1 face" : "\(faces) faces") }
        if plates > 0 { parts.append(plates == 1 ? "1 plate" : "\(plates) plates") }
        return parts.joined(separator: " · ")
    }

    private func announceResults() {
        UIAccessibility.post(notification: .announcement, argument: Self.summary(faces: faceCount, plates: plateCount))
    }

    // MARK: - Selection

    /// Handles a canvas tap; `false` when it was not on a detection.
    func handleTap(at point: CGPoint) -> Bool {
        guard isEnabled, let space = currentSpace, let hit = detection(at: point, space: space) else { return false }
        toggle(hit.id)
        return true
    }

    /// The smallest visible detection under `point` (nested boxes stay reachable).
    func detection(at point: CGPoint, space: LayerSpace) -> ProjectedDetectionDto? {
        visibleDetections
            .compactMap { detection -> (ProjectedDetectionDto, LayerBox)? in
                guard let box = Self.box(for: detection, in: space), box.contains(point, slop: 6) else { return nil }
                return (detection, box)
            }
            .min { $0.1.size.width * $0.1.size.height < $1.1.size.width * $1.1.size.height }?
            .0
    }

    func toggle(_ detectionId: String) {
        do {
            let selected = try store.toggleDetectionSelection(photoId: photoId, detectionId: detectionId)
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            reload()
            if let detection = detections.first(where: { $0.id == detectionId }) {
                UIAccessibility.post(notification: .announcement, argument: "\(name(of: detection)) \(selected ? "selected" : "deselected")")
            }
        } catch {
            onError?(error)
        }
    }

    func selectAll(_ kind: DetectedObjectKindDto) {
        do {
            try store.selectAllDetections(photoId: photoId, kind: kind)
            UISelectionFeedbackGenerator().selectionChanged()
            reload()
        } catch {
            onError?(error)
        }
    }

    func clearSelection() {
        do {
            try store.clearDetectionSelection(photoId: photoId)
            UISelectionFeedbackGenerator().selectionChanged()
            reload()
        } catch {
            onError?(error)
        }
    }

    // MARK: - Blur settings & preview

    /// Live slider change: preview only (nothing reaches `photo-core` until Apply).
    func setBorderRadius(_ value: Float) {
        borderRadius = min(max(value, 0), 1)
        LayerToolController.defaultBorderRadius = borderRadius
        onPreviewChange?()
    }

    func setIntensity(_ value: Float) {
        intensity = min(max(value, 0), 1)
        LayerToolController.defaultIntensity = intensity
        onPreviewChange?()
    }

    /// `base` plus the blur regions Apply would create (already-blurred detections show their
    /// layer with the new settings instead). `nil` when nothing is selected.
    func previewGraph(over base: PhotoEditGraphDto) -> PhotoEditGraphDto? {
        guard isEnabled else { return nil }
        let selected = selectedDetections
        guard !selected.isEmpty else { return nil }
        var graph = base
        for detection in selected {
            guard let bounds = detection.orientedBounds else { continue }
            let blur = BlurRegionLayerDto(
                shape: .rectangle,
                bounds: Self.padded(bounds, by: Self.padding),
                borderRadius: borderRadius,
                intensity: intensity,
                rotationDeg: detection.rotationDeg,
                sourceDetectionId: detection.id
            )
            if let linked = detection.linkedBlurLayerId, let index = graph.layers.firstIndex(where: { $0.id == linked }) {
                graph.layers[index].kind = .blurRegion(blur: blur)
                graph.layers[index].visible = true
            } else {
                graph.layers.append(LayerDto(id: "preview-\(detection.id)", name: name(of: detection), visible: true, kind: .blurRegion(blur: blur)))
            }
        }
        return graph
    }

    /// A canvas-space box grown by `padding` of its size on each side (what `photo-core` does in
    /// source space; identical unless the padded box reaches the photo's edge), kept on the photo.
    static func padded(_ rect: NormalizedRectDto, by padding: Float) -> NormalizedRectDto {
        let x0 = max(0, rect.x - rect.width * padding)
        let y0 = max(0, rect.y - rect.height * padding)
        let x1 = min(1, rect.x + rect.width * (1 + padding))
        let y1 = min(1, rect.y + rect.height * (1 + padding))
        return NormalizedRectDto(x: x0, y: y0, width: max(x1 - x0, 1e-4), height: max(y1 - y0, 1e-4))
    }

    // MARK: - Apply

    /// Creates (or updates) one linked blur layer per selected detection — a single undo step.
    @discardableResult
    func applyBlur() -> BatchBlurResultDto? {
        guard selectedCount > 0 else { return nil }
        do {
            let result = try store.blurSelectedDetections(photoId: photoId, borderRadius: borderRadius, intensity: intensity, padding: Self.padding)
            graph = try store.editGraph(photoId: photoId)
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            reload()
            onApplied?(graph, result)
            let count = result.createdLayers.count + result.updatedLayers.count
            UIAccessibility.post(notification: .announcement, argument: count == 1 ? "Blurred 1 object" : "Blurred \(count) objects")
            return result
        } catch {
            onError?(error)
            return nil
        }
    }

    // MARK: - Rendering

    private var currentSpace: LayerSpace? {
        guard let canvas else { return nil }
        let frame = canvas.imageFrame
        guard !frame.isNull, frame.width > 0, frame.height > 0 else { return nil }
        return LayerSpace(imageRect: frame)
    }

    static func box(for detection: ProjectedDetectionDto, in space: LayerSpace) -> LayerBox? {
        detection.orientedBounds.map { space.box(bounds: $0, rotationDeg: detection.rotationDeg) }
    }

    /// "Face 2" / "Plate 1", numbered in `photo-core`'s stable order.
    func name(of detection: ProjectedDetectionDto) -> String {
        let peers = detections.filter { $0.detection.kind == detection.detection.kind }
        let number = (peers.firstIndex(where: { $0.id == detection.id }) ?? 0) + 1
        switch detection.detection.kind {
        case .face: return "Face \(number)"
        case .licensePlate: return "Plate \(number)"
        case .custom(let label): return "\(label) \(number)"
        }
    }

    /// Redraws the outlines for the current viewport (call on zoom/pan too).
    func render() {
        guard isEnabled, let space = currentSpace else {
            overlay.clear()
            return
        }
        overlay.apply(visibleDetections.compactMap { detection in
            guard let box = Self.box(for: detection, in: space) else { return nil }
            let state: DetectionOverlayView.Item.State = detection.isSelected ? .selected : (detection.linkedBlurLayerId != nil ? .blurred : .unselected)
            return DetectionOverlayView.Item(id: detection.id, box: box, state: state, name: name(of: detection))
        })
    }
}
