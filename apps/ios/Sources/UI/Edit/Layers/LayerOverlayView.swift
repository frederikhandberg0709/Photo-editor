import UIKit

/// Draws the Layers tool's canvas indicators: a faint dashed outline around every visible
/// overlay, and the selected layer's accent outline with its corner/edge handles and (placed
/// images) rotation knob. It is interactive only where `claimsTouch` says so (the Layers tool's
/// selected layer); every other touch passes through to the canvas, so pinch-zoom and pan keep
/// working everywhere else.
final class LayerOverlayView: UIView {
    /// Which points belong to the Layers tool (`nil` = none: fully transparent to touches).
    var claimsTouch: ((CGPoint) -> Bool)?

    override func point(inside point: CGPoint, with event: UIEvent?) -> Bool {
        claimsTouch?(point) ?? false
    }

    struct Item: Equatable {
        var box: LayerBox
        /// Blur regions outline their rounded mask shape.
        var borderRadius: CGFloat?
        var oval = false
        var brush: BlurShapeDto?
        var isHidden: Bool

        var path: UIBezierPath {
            if let path = brush?.brushPath(in: box) { return UIBezierPath(cgPath: path) }
            return box.roundedPath(borderRadius: borderRadius ?? 0, oval: oval)
        }
    }

    struct Selection: Equatable {
        var item: Item
        var handles: [CGPoint]
        /// Rotation knob and where its stem meets the box.
        var knob: (point: CGPoint, stem: CGPoint)?

        static func == (lhs: Selection, rhs: Selection) -> Bool {
            lhs.item == rhs.item && lhs.handles == rhs.handles && lhs.knob?.point == rhs.knob?.point && lhs.knob?.stem == rhs.knob?.stem
        }
    }

    private(set) var items: [Item] = []
    private(set) var selection: Selection?

    private let outlineShadow = CAShapeLayer()
    private let outlines = CAShapeLayer()
    private let selectionShadow = CAShapeLayer()
    private let selectionOutline = CAShapeLayer()
    private let shapeOutline = CAShapeLayer()
    private let stemLayer = CAShapeLayer()
    private let handlesLayer = CAShapeLayer()

    private static let handleRadius: CGFloat = 6.5
    private static let knobRadius: CGFloat = 8

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        accessibilityElementsHidden = true

        for layer in [outlineShadow, selectionShadow] {
            layer.fillColor = nil
            layer.strokeColor = UIColor.black.withAlphaComponent(0.35).cgColor
            layer.lineWidth = 3
        }
        outlines.fillColor = nil
        outlines.strokeColor = UIColor.white.withAlphaComponent(0.75).cgColor
        outlines.lineWidth = 1
        outlines.lineDashPattern = [5, 4]
        outlineShadow.lineDashPattern = [5, 4]
        selectionOutline.fillColor = nil
        selectionOutline.lineWidth = 1.5
        shapeOutline.fillColor = nil
        shapeOutline.strokeColor = UIColor.white.withAlphaComponent(0.6).cgColor
        shapeOutline.lineWidth = 1
        shapeOutline.lineDashPattern = [3, 3]
        stemLayer.fillColor = nil
        stemLayer.lineWidth = 1.5
        handlesLayer.fillColor = UIColor.white.cgColor
        handlesLayer.lineWidth = 1.5
        handlesLayer.shadowColor = UIColor.black.cgColor
        handlesLayer.shadowOpacity = 0.3
        handlesLayer.shadowRadius = 2
        handlesLayer.shadowOffset = .zero
        [outlineShadow, outlines, selectionShadow, shapeOutline, selectionOutline, stemLayer, handlesLayer].forEach(layer.addSublayer)
        updateColors()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: LayerOverlayView, _: UITraitCollection) in
            view.updateColors()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private func updateColors() {
        let accent = AppTheme.accentPrimary.resolvedColor(with: traitCollection).cgColor
        selectionOutline.strokeColor = accent
        stemLayer.strokeColor = accent
        handlesLayer.strokeColor = accent
    }

    func apply(items: [Item], selection: Selection?) {
        guard items != self.items || selection != self.selection else { return }
        self.items = items
        self.selection = selection
        CATransaction.begin()
        CATransaction.setDisableActions(true)

        let outlinePath = UIBezierPath()
        for item in items where !item.isHidden {
            outlinePath.append(item.path)
        }
        outlines.path = outlinePath.cgPath
        outlineShadow.path = outlinePath.cgPath

        if let selection {
            let box = selection.item.box
            let path = box.path
            selectionOutline.path = path.cgPath
            selectionOutline.lineDashPattern = selection.item.isHidden ? [6, 4] : nil
            selectionShadow.path = path.cgPath
            if selection.item.oval || (selection.item.borderRadius ?? 0) > 0.01 {
                shapeOutline.path = selection.item.path.cgPath
            } else {
                shapeOutline.path = nil
            }
            let handles = UIBezierPath()
            for point in selection.handles {
                handles.append(UIBezierPath(ovalIn: CGRect(x: point.x - Self.handleRadius, y: point.y - Self.handleRadius, width: Self.handleRadius * 2, height: Self.handleRadius * 2)))
            }
            if let knob = selection.knob {
                let stem = UIBezierPath()
                stem.move(to: knob.stem)
                stem.addLine(to: knob.point)
                stemLayer.path = stem.cgPath
                handles.append(UIBezierPath(ovalIn: CGRect(x: knob.point.x - Self.knobRadius, y: knob.point.y - Self.knobRadius, width: Self.knobRadius * 2, height: Self.knobRadius * 2)))
            } else {
                stemLayer.path = nil
            }
            handlesLayer.path = handles.cgPath
        } else {
            selectionOutline.path = nil
            selectionShadow.path = nil
            shapeOutline.path = nil
            stemLayer.path = nil
            handlesLayer.path = nil
        }
        CATransaction.commit()
    }

    func clear() {
        apply(items: [], selection: nil)
    }
}
