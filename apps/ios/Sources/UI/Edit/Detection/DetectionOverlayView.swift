import UIKit

/// Draws AI detections on the canvas: crisp, minimal rounded outlines around every detected face
/// and license plate — dashed `aiDetected` green when unselected, solid accent blue when
/// selected, and a faint dashed outline once a detection already has its blur layer. No labels.
///
/// Purely visual (it never takes touches): taps reach the canvas, which forwards them to the
/// detection tool, so pinch-zoom and pan work anywhere — including on top of a face.
/// VoiceOver gets one element per detection that toggles its selection.
final class DetectionOverlayView: UIView {
    struct Item: Equatable {
        enum State: Equatable { case unselected, selected, blurred }
        var id: String
        var box: LayerBox
        var state: State
        /// Spoken name, e.g. "Face 2".
        var name: String
    }

    /// VoiceOver activated an item.
    var onActivate: ((String) -> Void)?

    private(set) var items: [Item] = []

    private let shadowLayer = CAShapeLayer()
    private let unselectedLayer = CAShapeLayer()
    private let blurredLayer = CAShapeLayer()
    private let selectedLayer = CAShapeLayer()

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        isUserInteractionEnabled = false
        shadowLayer.fillColor = nil
        shadowLayer.strokeColor = UIColor.black.withAlphaComponent(0.35).cgColor
        shadowLayer.lineWidth = 3.5
        unselectedLayer.fillColor = nil
        unselectedLayer.lineWidth = 1.5
        unselectedLayer.lineDashPattern = [6, 4]
        blurredLayer.fillColor = nil
        blurredLayer.strokeColor = UIColor.white.withAlphaComponent(0.55).cgColor
        blurredLayer.lineWidth = 1
        blurredLayer.lineDashPattern = [2, 4]
        selectedLayer.lineWidth = 2
        [shadowLayer, blurredLayer, unselectedLayer, selectedLayer].forEach(layer.addSublayer)
        updateColors()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: DetectionOverlayView, _: UITraitCollection) in
            view.updateColors()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private func updateColors() {
        unselectedLayer.strokeColor = AppTheme.aiDetected.resolvedColor(with: traitCollection).cgColor
        let selected = AppTheme.aiDetectedSelected.resolvedColor(with: traitCollection)
        selectedLayer.strokeColor = selected.cgColor
        selectedLayer.fillColor = selected.withAlphaComponent(0.12).cgColor
    }

    /// Corner radius of an outline: rounded, but never a pill (boxes stay readable as boxes).
    static func outlinePath(for box: LayerBox) -> UIBezierPath {
        let radius = min(box.size.width, box.size.height) * 0.18
        let rect = CGRect(x: -box.size.width / 2, y: -box.size.height / 2, width: box.size.width, height: box.size.height)
        let path = UIBezierPath(roundedRect: rect, cornerRadius: min(radius, 14))
        path.apply(CGAffineTransform(rotationAngle: box.rotation).concatenating(CGAffineTransform(translationX: box.center.x, y: box.center.y)))
        return path
    }

    func apply(_ items: [Item]) {
        guard items != self.items else { return }
        self.items = items
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let all = UIBezierPath()
        let unselected = UIBezierPath()
        let blurred = UIBezierPath()
        let selected = UIBezierPath()
        for item in items {
            let path = Self.outlinePath(for: item.box)
            all.append(path)
            switch item.state {
            case .unselected: unselected.append(path)
            case .blurred: blurred.append(path)
            case .selected: selected.append(path)
            }
        }
        shadowLayer.path = all.cgPath
        unselectedLayer.path = unselected.cgPath
        blurredLayer.path = blurred.cgPath
        selectedLayer.path = selected.cgPath
        CATransaction.commit()
        updateAccessibilityElements()
    }

    func clear() {
        apply([])
    }

    // MARK: - Accessibility

    private func updateAccessibilityElements() {
        accessibilityElements = items.map { item in
            let element = DetectionAccessibilityElement(accessibilityContainer: self)
            element.accessibilityLabel = item.name
            element.accessibilityFrameInContainerSpace = Self.outlinePath(for: item.box).bounds
            element.accessibilityTraits = item.state == .selected ? [.button, .selected] : .button
            element.accessibilityValue = item.state == .blurred ? "Blurred" : nil
            element.accessibilityHint = item.state == .selected ? "Removes it from the blur selection" : "Adds it to the blur selection"
            element.onActivate = { [weak self] in self?.onActivate?(item.id) }
            return element
        }
    }
}

private final class DetectionAccessibilityElement: UIAccessibilityElement {
    var onActivate: (() -> Void)?

    override func accessibilityActivate() -> Bool {
        onActivate?()
        return onActivate != nil
    }
}
