import UIKit

/// A precision Light & Color slider: title, tabular readout, a centre-origin track and a thumb.
///
/// - Dragging is **relative** (the thumb never jumps to the touch), and only horizontal pans
///   start a drag, so the inspector keeps scrolling vertically.
/// - The default value is a soft detent with a light haptic; double-tap resets to it.
/// - `onBegin` / `onChange` / `onEnd` bracket one continuous drag (one `photo-core` gesture,
///   one undo step). `onReset` is a discrete change.
final class AdjustmentSlider: UIView, UIGestureRecognizerDelegate {
    struct Spec {
        var title: String
        var range: ClosedRange<Float>
        var defaultValue: Float = 0
        /// Visible readout (`+0.35 EV`, `−12`).
        var format: (Float) -> String
        /// VoiceOver value (`plus 0.35 EV`).
        var spokenFormat: (Float) -> String
        /// VoiceOver increment.
        var step: Float
        /// Optional track gradient (low → high), e.g. blue → amber for temperature.
        var trackColors: [UIColor]? = nil
        /// Where the accent fill starts (default: `defaultValue`), e.g. `0` for opacity.
        var fillOrigin: Float? = nil
    }

    let spec: Spec
    private(set) var value: Float
    private(set) var isDragging = false

    var onBegin: (() -> Void)?
    var onChange: ((Float) -> Void)?
    var onEnd: (() -> Void)?
    var onReset: (() -> Void)?

    private let titleLabel = UILabel()
    private let readoutLabel = UILabel()
    private let trackArea = UIView()
    private let trackLayer = CALayer()
    private let gradientLayer = CAGradientLayer()
    private let fillLayer = CALayer()
    private let originTick = CALayer()
    private let thumb = UIView()
    private var dragStartValue: Float = 0
    private var rawValue: Float = 0
    private let detentFeedback = UIImpactFeedbackGenerator(style: .light)

    private static let trackHeight: CGFloat = 4
    private static let thumbSize: CGFloat = 22

    init(spec: Spec) {
        self.spec = spec
        value = spec.defaultValue
        super.init(frame: .zero)

        titleLabel.font = AppTheme.Font.control
        titleLabel.textColor = AppTheme.textSecondary
        titleLabel.text = spec.title
        titleLabel.adjustsFontForContentSizeCategory = true
        readoutLabel.font = AppTheme.Font.readoutMedium
        readoutLabel.textColor = AppTheme.textPrimary
        readoutLabel.textAlignment = .right
        readoutLabel.adjustsFontForContentSizeCategory = true
        readoutLabel.setContentCompressionResistancePriority(.required, for: .horizontal)

        let header = UIStackView(arrangedSubviews: [titleLabel, readoutLabel])
        header.axis = .horizontal
        header.spacing = AppTheme.Spacing.s
        header.translatesAutoresizingMaskIntoConstraints = false
        trackArea.translatesAutoresizingMaskIntoConstraints = false
        addSubview(header)
        addSubview(trackArea)

        trackLayer.cornerRadius = Self.trackHeight / 2
        trackLayer.masksToBounds = true
        trackArea.layer.addSublayer(trackLayer)
        if let colors = spec.trackColors {
            gradientLayer.colors = colors.map(\.cgColor)
            gradientLayer.startPoint = CGPoint(x: 0, y: 0.5)
            gradientLayer.endPoint = CGPoint(x: 1, y: 0.5)
            gradientLayer.opacity = 0.85
            trackLayer.addSublayer(gradientLayer)
        }
        trackLayer.addSublayer(fillLayer)
        trackArea.layer.addSublayer(originTick)

        thumb.isUserInteractionEnabled = false
        thumb.layer.cornerRadius = Self.thumbSize / 2
        thumb.layer.shadowColor = UIColor.black.cgColor
        thumb.layer.shadowOpacity = 0.25
        thumb.layer.shadowRadius = 3
        thumb.layer.shadowOffset = CGSize(width: 0, height: 1)
        thumb.backgroundColor = .white
        trackArea.addSubview(thumb)

        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            trackArea.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 2),
            trackArea.leadingAnchor.constraint(equalTo: leadingAnchor),
            trackArea.trailingAnchor.constraint(equalTo: trailingAnchor),
            trackArea.bottomAnchor.constraint(equalTo: bottomAnchor),
            trackArea.heightAnchor.constraint(equalToConstant: 30),
        ])

        let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        pan.delegate = self
        pan.maximumNumberOfTouches = 1
        addGestureRecognizer(pan)
        let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap))
        doubleTap.numberOfTapsRequired = 2
        addGestureRecognizer(doubleTap)

        isAccessibilityElement = true
        accessibilityTraits = .adjustable
        accessibilityLabel = spec.title
        accessibilityCustomActions = [UIAccessibilityCustomAction(name: "Reset \(spec.title)") { [weak self] _ in
            self?.onReset?()
            return true
        }]
        updateColors()
        updateReadout()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: AdjustmentSlider, _: UITraitCollection) in
            view.updateColors()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Shows a value from `photo-core` (ignored mid-drag so the thumb never fights the finger).
    func setValue(_ newValue: Float) {
        guard !isDragging else { return }
        let clamped = newValue.clamped(spec.range.lowerBound, spec.range.upperBound)
        guard clamped != value else { return }
        value = clamped
        updateReadout()
        setNeedsLayout()
    }

    // MARK: Layout

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let inset = Self.thumbSize / 2
        let width = max(trackArea.bounds.width - inset * 2, 1)
        let midY = trackArea.bounds.midY
        trackLayer.frame = CGRect(x: inset, y: midY - Self.trackHeight / 2, width: width, height: Self.trackHeight)
        gradientLayer.frame = trackLayer.bounds
        let originX = position(of: spec.fillOrigin ?? spec.defaultValue, width: width)
        let valueX = position(of: value, width: width)
        fillLayer.frame = CGRect(x: min(originX, valueX), y: 0, width: abs(valueX - originX), height: Self.trackHeight)
        originTick.frame = CGRect(x: inset + originX - 0.75, y: midY - 7, width: 1.5, height: 14)
        thumb.frame = CGRect(x: inset + valueX - Self.thumbSize / 2, y: midY - Self.thumbSize / 2, width: Self.thumbSize, height: Self.thumbSize)
        CATransaction.commit()
    }

    private func position(of value: Float, width: CGFloat) -> CGFloat {
        let span = spec.range.upperBound - spec.range.lowerBound
        return CGFloat((value - spec.range.lowerBound) / span) * width
    }

    private func updateColors() {
        let traits = traitCollection
        trackLayer.backgroundColor = AppTheme.borderHover.resolvedColor(with: traits).cgColor
        fillLayer.backgroundColor = (spec.trackColors == nil ? AppTheme.accentPrimary : UIColor.clear).resolvedColor(with: traits).cgColor
        originTick.backgroundColor = AppTheme.textMuted.resolvedColor(with: traits).cgColor
        thumb.layer.borderColor = AppTheme.borderHairline.resolvedColor(with: traits).cgColor
        thumb.layer.borderWidth = 0.5
    }

    private func updateReadout() {
        readoutLabel.text = spec.format(value)
        readoutLabel.textColor = value == spec.defaultValue ? AppTheme.textSecondary : AppTheme.textPrimary
        accessibilityValue = spec.spokenFormat(value)
    }

    // MARK: Interaction

    override func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard let pan = gestureRecognizer as? UIPanGestureRecognizer else { return true }
        let velocity = pan.velocity(in: self)
        return abs(velocity.x) > abs(velocity.y)
    }

    @objc private func handlePan(_ pan: UIPanGestureRecognizer) {
        let span = spec.range.upperBound - spec.range.lowerBound
        switch pan.state {
        case .began:
            isDragging = true
            dragStartValue = value
            rawValue = value
            detentFeedback.prepare()
            onBegin?()
        case .changed:
            let width = max(trackArea.bounds.width - Self.thumbSize, 1)
            rawValue = (dragStartValue + Float(pan.translation(in: self).x / width) * span)
                .clamped(spec.range.lowerBound, spec.range.upperBound)
            // Soft detent: the default value holds for ~1.2 % of the range.
            let snapped = abs(rawValue - spec.defaultValue) < span * 0.012 ? spec.defaultValue : rawValue
            if snapped == spec.defaultValue, value != spec.defaultValue {
                detentFeedback.impactOccurred()
            }
            guard snapped != value else { return }
            value = snapped
            updateReadout()
            setNeedsLayout()
            layoutIfNeeded()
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
        guard value != spec.defaultValue else { return }
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
        onReset?()
    }

    override func accessibilityIncrement() {
        step(by: spec.step)
    }

    override func accessibilityDecrement() {
        step(by: -spec.step)
    }

    private func step(by delta: Float) {
        let next = (value + delta).clamped(spec.range.lowerBound, spec.range.upperBound)
        guard next != value else { return }
        onBegin?()
        value = next
        updateReadout()
        setNeedsLayout()
        onChange?(value)
        onEnd?()
    }
}

// MARK: - Readout formatting

enum AdjustmentFormat {
    /// `+0.35 EV`, `0.00 EV`, `−1.20 EV` (true minus sign, tabular digits via the font).
    static func ev(_ value: Float) -> String {
        signed(value, digits: 2) + " EV"
    }

    /// `−1` … `+100` for a normalized `-1…1` parameter.
    static func percent(_ value: Float) -> String {
        signed(value * 100, digits: 0)
    }

    /// `+1.4°`.
    static func degrees(_ value: Float) -> String {
        signed(value, digits: 1) + "°"
    }

    static func spoken(_ value: Float, digits: Int, suffix: String = "") -> String {
        let text = String(format: "%.\(digits)f", abs(rounded(value, digits: digits)))
        let sign = rounded(value, digits: digits) > 0 ? "plus " : rounded(value, digits: digits) < 0 ? "minus " : ""
        return sign + text + suffix
    }

    static func signed(_ value: Float, digits: Int) -> String {
        let r = rounded(value, digits: digits)
        let body = String(format: "%.\(digits)f", abs(r))
        if r > 0 { return "+" + body }
        if r < 0 { return "\u{2212}" + body }
        return body
    }

    private static func rounded(_ value: Float, digits: Int) -> Float {
        let scale = powf(10, Float(digits))
        let r = (value * scale).rounded() / scale
        return r == 0 ? 0 : r
    }
}
