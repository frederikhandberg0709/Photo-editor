import UIKit

/// The interactive crop frame drawn over the canvas: dimmed surroundings, a rule-of-thirds grid
/// (a finer grid while straightening), corner and edge handles.
///
/// Touches: drag a corner or edge handle to resize, drag anywhere else to move the photo under
/// the frame. It only reports drags (`onBegin(handle)`, `onChange(translation)`, `onEnd`);
/// `CropToolController` owns the geometry.
final class CropOverlayView: UIView {
    var onBegin: ((CropHandle) -> Void)?
    var onChange: ((CGVector) -> Void)?
    var onEnd: (() -> Void)?

    private(set) var frameRect: CGRect = .zero
    private var activeHandle: CropHandle?

    private let dimLayer = CAShapeLayer()
    private let gridLayer = CAShapeLayer()
    private let borderLayer = CAShapeLayer()
    private let handleLayer = CAShapeLayer()

    private static let cornerLength: CGFloat = 20
    private static let handleThickness: CGFloat = 3
    private static let hitRadius: CGFloat = 26

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        dimLayer.fillRule = .evenOdd
        dimLayer.fillColor = UIColor.black.withAlphaComponent(0.55).cgColor
        gridLayer.strokeColor = UIColor.white.withAlphaComponent(0.45).cgColor
        gridLayer.lineWidth = 0.5
        gridLayer.fillColor = nil
        borderLayer.strokeColor = UIColor.white.withAlphaComponent(0.9).cgColor
        borderLayer.lineWidth = 1
        borderLayer.fillColor = nil
        handleLayer.fillColor = UIColor.white.cgColor
        [dimLayer, gridLayer, borderLayer, handleLayer].forEach(layer.addSublayer)

        let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        pan.maximumNumberOfTouches = 1
        addGestureRecognizer(pan)

        isAccessibilityElement = true
        accessibilityLabel = "Crop frame"
        accessibilityHint = "Drag corners or edges to crop, drag inside to move the photo"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Places the frame (canvas coordinates). `fineGrid` while straightening; `interacting`
    /// lightens the dim so more of the surrounding photo is visible while dragging.
    func apply(frameRect: CGRect, fineGrid: Bool, interacting: Bool, pixelSize: CGSize?) {
        self.frameRect = frameRect
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let dim = UIBezierPath(rect: bounds.insetBy(dx: -2, dy: -2))
        dim.append(UIBezierPath(rect: frameRect))
        dimLayer.path = dim.cgPath
        dimLayer.fillColor = UIColor.black.withAlphaComponent(interacting ? 0.4 : 0.6).cgColor
        borderLayer.path = UIBezierPath(rect: frameRect).cgPath

        let grid = UIBezierPath()
        let divisions = fineGrid ? 9 : 3
        for index in 1..<divisions {
            let t = CGFloat(index) / CGFloat(divisions)
            let x = frameRect.minX + frameRect.width * t
            let y = frameRect.minY + frameRect.height * t
            grid.move(to: CGPoint(x: x, y: frameRect.minY))
            grid.addLine(to: CGPoint(x: x, y: frameRect.maxY))
            grid.move(to: CGPoint(x: frameRect.minX, y: y))
            grid.addLine(to: CGPoint(x: frameRect.maxX, y: y))
        }
        gridLayer.path = grid.cgPath
        gridLayer.opacity = fineGrid || interacting ? 1 : 0.7
        handleLayer.path = Self.handlesPath(frameRect).cgPath
        CATransaction.commit()
        if let pixelSize {
            accessibilityValue = "\(Int(pixelSize.width.rounded())) by \(Int(pixelSize.height.rounded())) pixels"
        }
    }

    private static func handlesPath(_ rect: CGRect) -> UIBezierPath {
        let path = UIBezierPath()
        let t = handleThickness
        let length = min(cornerLength, rect.width / 3, rect.height / 3)
        // Corners: L shapes sitting just outside the frame line.
        for (x, y, sx, sy) in [(rect.minX, rect.minY, 1.0, 1.0), (rect.maxX, rect.minY, -1.0, 1.0), (rect.minX, rect.maxY, 1.0, -1.0), (rect.maxX, rect.maxY, -1.0, -1.0)] as [(CGFloat, CGFloat, CGFloat, CGFloat)] {
            let ox = x - sx * t
            let oy = y - sy * t
            path.append(UIBezierPath(rect: CGRect(x: min(ox, ox + sx * (length + t)), y: min(oy, oy + sy * t), width: length + t, height: t)))
            path.append(UIBezierPath(rect: CGRect(x: min(ox, ox + sx * t), y: min(oy, oy + sy * (length + t)), width: t, height: length + t)))
        }
        // Edge midpoints: short bars.
        let bar = min(cornerLength, rect.width / 4, rect.height / 4)
        path.append(UIBezierPath(rect: CGRect(x: rect.midX - bar / 2, y: rect.minY - t, width: bar, height: t)))
        path.append(UIBezierPath(rect: CGRect(x: rect.midX - bar / 2, y: rect.maxY, width: bar, height: t)))
        path.append(UIBezierPath(rect: CGRect(x: rect.minX - t, y: rect.midY - bar / 2, width: t, height: bar)))
        path.append(UIBezierPath(rect: CGRect(x: rect.maxX, y: rect.midY - bar / 2, width: t, height: bar)))
        return path
    }

    /// The handle under `point` (corners win over edges; elsewhere moves the photo).
    func handle(at point: CGPoint) -> CropHandle {
        let rect = frameRect
        let r = Self.hitRadius
        let nearLeft = abs(point.x - rect.minX) <= r
        let nearRight = abs(point.x - rect.maxX) <= r
        let nearTop = abs(point.y - rect.minY) <= r
        let nearBottom = abs(point.y - rect.maxY) <= r
        let withinX = point.x >= rect.minX - r && point.x <= rect.maxX + r
        let withinY = point.y >= rect.minY - r && point.y <= rect.maxY + r
        // Prefer the closer side when the frame is small.
        let left = nearLeft && (!nearRight || abs(point.x - rect.minX) <= abs(point.x - rect.maxX))
        let right = nearRight && !left
        let top = nearTop && (!nearBottom || abs(point.y - rect.minY) <= abs(point.y - rect.maxY))
        let bottom = nearBottom && !top
        if (left || right) && (top || bottom) { return CropHandle(left: left, right: right, top: top, bottom: bottom) }
        if (left || right) && withinY { return CropHandle(left: left, right: right) }
        if (top || bottom) && withinX { return CropHandle(top: top, bottom: bottom) }
        return .move
    }

    @objc private func handlePan(_ pan: UIPanGestureRecognizer) {
        switch pan.state {
        case .began:
            let translation = pan.translation(in: self)
            let location = pan.location(in: self)
            let start = CGPoint(x: location.x - translation.x, y: location.y - translation.y)
            let handle = handle(at: start)
            activeHandle = handle
            onBegin?(handle)
            onChange?(CGVector(dx: translation.x, dy: translation.y))
        case .changed:
            guard activeHandle != nil else { return }
            let translation = pan.translation(in: self)
            onChange?(CGVector(dx: translation.x, dy: translation.y))
        case .ended, .cancelled, .failed:
            guard activeHandle != nil else { return }
            activeHandle = nil
            onEnd?()
        default:
            break
        }
    }
}
