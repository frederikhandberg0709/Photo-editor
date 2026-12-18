import UIKit

/// Tactile tick-wheel for **Straighten** (`-45°…+45°`).
///
/// A ruler of 1° ticks (long ticks every 5°, labels every 15°) slides under a fixed centre
/// needle as the finger drags. Each whole degree ticks the selection haptic; `0.0°` is a detent
/// with a light impact. Double-tap resets to level. `onBegin` / `onChange` / `onEnd` bracket one
/// drag (one undo step).
final class StraightenDialView: UIView, UIGestureRecognizerDelegate {
    static let range: ClosedRange<Float> = -45...45
    private static let pointsPerDegree: CGFloat = 9

    private(set) var value: Float = 0
    private(set) var isDragging = false

    var onBegin: (() -> Void)?
    var onChange: ((Float) -> Void)?
    var onEnd: (() -> Void)?
    var onReset: (() -> Void)?

    private let readout = UILabel()
    private let ruler = StraightenRulerView()
    private let needle = UIView()
    private let fade = CAGradientLayer()
    private var dragStart: Float = 0
    private let detentFeedback = UIImpactFeedbackGenerator(style: .light)
    private let tickFeedback = UISelectionFeedbackGenerator()

    override init(frame: CGRect) {
        super.init(frame: frame)
        readout.font = UIFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold)
        readout.textAlignment = .center
        readout.translatesAutoresizingMaskIntoConstraints = false
        ruler.translatesAutoresizingMaskIntoConstraints = false
        ruler.isUserInteractionEnabled = false
        needle.translatesAutoresizingMaskIntoConstraints = false
        needle.backgroundColor = AppTheme.accentPrimary
        needle.layer.cornerRadius = 1
        needle.isUserInteractionEnabled = false
        addSubview(readout)
        addSubview(ruler)
        addSubview(needle)

        NSLayoutConstraint.activate([
            readout.topAnchor.constraint(equalTo: topAnchor),
            readout.centerXAnchor.constraint(equalTo: centerXAnchor),
            ruler.topAnchor.constraint(equalTo: readout.bottomAnchor, constant: 4),
            ruler.leadingAnchor.constraint(equalTo: leadingAnchor),
            ruler.trailingAnchor.constraint(equalTo: trailingAnchor),
            ruler.bottomAnchor.constraint(equalTo: bottomAnchor),
            ruler.heightAnchor.constraint(equalToConstant: 34),
            needle.centerXAnchor.constraint(equalTo: centerXAnchor),
            needle.topAnchor.constraint(equalTo: ruler.topAnchor, constant: -2),
            needle.widthAnchor.constraint(equalToConstant: 2),
            needle.heightAnchor.constraint(equalToConstant: 22),
        ])

        // Ticks fade out towards both ends, like a wheel turning away.
        fade.startPoint = CGPoint(x: 0, y: 0.5)
        fade.endPoint = CGPoint(x: 1, y: 0.5)
        fade.colors = [UIColor.clear.cgColor, UIColor.black.cgColor, UIColor.black.cgColor, UIColor.clear.cgColor]
        fade.locations = [0, 0.22, 0.78, 1]
        ruler.layer.mask = fade

        let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        pan.delegate = self
        pan.maximumNumberOfTouches = 1
        addGestureRecognizer(pan)
        let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap))
        doubleTap.numberOfTapsRequired = 2
        addGestureRecognizer(doubleTap)

        isAccessibilityElement = true
        accessibilityTraits = .adjustable
        accessibilityLabel = "Straighten"
        accessibilityCustomActions = [UIAccessibilityCustomAction(name: "Reset Straighten") { [weak self] _ in
            self?.onReset?()
            return true
        }]
        updateReadout()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        fade.frame = ruler.bounds
        CATransaction.commit()
    }

    /// Shows a value from `photo-core` (ignored mid-drag).
    func setValue(_ newValue: Float) {
        guard !isDragging else { return }
        let clamped = newValue.clamped(Self.range.lowerBound, Self.range.upperBound)
        guard clamped != value else { return }
        value = clamped
        updateReadout()
    }

    private func updateReadout() {
        readout.text = AdjustmentFormat.degrees(value)
        readout.textColor = abs(value) < 0.05 ? AppTheme.textSecondary : AppTheme.textPrimary
        ruler.value = CGFloat(value)
        ruler.pointsPerDegree = Self.pointsPerDegree
        accessibilityValue = AdjustmentFormat.spoken(value, digits: 1, suffix: " degrees")
    }

    override func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard let pan = gestureRecognizer as? UIPanGestureRecognizer else { return true }
        let velocity = pan.velocity(in: self)
        return abs(velocity.x) > abs(velocity.y)
    }

    @objc private func handlePan(_ pan: UIPanGestureRecognizer) {
        switch pan.state {
        case .began:
            isDragging = true
            dragStart = value
            detentFeedback.prepare()
            tickFeedback.prepare()
            onBegin?()
        case .changed:
            // The ruler follows the finger: dragging right brings lower angles to the needle.
            let raw = (dragStart - Float(pan.translation(in: self).x / Self.pointsPerDegree))
                .clamped(Self.range.lowerBound, Self.range.upperBound)
            let next = abs(raw) < 0.4 ? 0 : (raw * 10).rounded() / 10
            guard next != value else { return }
            let previous = value
            value = next
            if next == 0 {
                detentFeedback.impactOccurred()
            } else if Int(previous.rounded(.towardZero)) != Int(next.rounded(.towardZero)) {
                tickFeedback.selectionChanged()
            }
            updateReadout()
            onChange?(value)
        case .ended, .cancelled, .failed:
            guard isDragging else { return }
            isDragging = false
            onEnd?()
        default:
            break
        }
    }

    @objc private func handleDoubleTap() {
        guard value != 0 else { return }
        detentFeedback.impactOccurred()
        onReset?()
    }

    override func accessibilityIncrement() { step(by: 0.5) }
    override func accessibilityDecrement() { step(by: -0.5) }

    private func step(by delta: Float) {
        let next = (value + delta).clamped(Self.range.lowerBound, Self.range.upperBound)
        guard next != value else { return }
        onBegin?()
        value = next
        updateReadout()
        onChange?(value)
        onEnd?()
    }
}

/// The ruler drawn under the needle (redrawn per value change; cheap vector strokes).
private final class StraightenRulerView: UIView {
    var value: CGFloat = 0 { didSet { if value != oldValue { setNeedsDisplay() } } }
    var pointsPerDegree: CGFloat = 9

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        contentMode = .redraw
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: StraightenRulerView, _: UITraitCollection) in
            view.setNeedsDisplay()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        let midX = bounds.midX
        let minor = AppTheme.textMuted.resolvedColor(with: traitCollection)
        let major = AppTheme.textSecondary.resolvedColor(with: traitCollection)
        let labelFont = UIFont.monospacedDigitSystemFont(ofSize: 9, weight: .medium)
        let visible = Int(ceil(bounds.width / 2 / pointsPerDegree)) + 1
        let center = Int(value.rounded())
        for degree in max(-45, center - visible)...min(45, center + visible) {
            let x = midX + (CGFloat(degree) - value) * pointsPerDegree
            let isMajor = degree % 5 == 0
            let height: CGFloat = degree == 0 ? 16 : isMajor ? 12 : 7
            (isMajor ? major : minor).setFill()
            context.fill(CGRect(x: x - 0.5, y: 2, width: degree == 0 ? 1.5 : 1, height: height))
            if degree % 15 == 0 {
                let text = "\(degree)" as NSString
                let attributes: [NSAttributedString.Key: Any] = [.font: labelFont, .foregroundColor: major]
                let size = text.size(withAttributes: attributes)
                text.draw(at: CGPoint(x: x - size.width / 2, y: bounds.maxY - size.height), withAttributes: attributes)
            }
        }
    }
}
