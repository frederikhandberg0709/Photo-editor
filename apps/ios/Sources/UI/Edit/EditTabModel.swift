import UIKit

/// Display model for one Edit tab (`photo-core` `TabItem` + its catalog photo).
struct EditTabModel: Hashable {
    let id: String
    let photoId: String
    let title: String
    let isFlagged: Bool
    /// The photo carries edits (non-destructive; always saved in the project).
    let isEdited: Bool
    let photo: PhotoItemDto?

    init(tab: TabItemDto, photo: PhotoItemDto?) {
        id = tab.id
        photoId = tab.photoId
        title = tab.title
        isFlagged = photo?.isFlagged ?? tab.isFlagged
        isEdited = tab.isDirty || photo?.hasEdits == true
        self.photo = photo
    }

    static func == (lhs: EditTabModel, rhs: EditTabModel) -> Bool {
        lhs.id == rhs.id && lhs.title == rhs.title && lhs.isFlagged == rhs.isFlagged && lhs.isEdited == rhs.isEdited && lhs.photoId == rhs.photoId
    }

    func hash(into hasher: inout Hasher) {
        hasher.combine(id)
    }

    var accessibilityLabel: String {
        [title, isFlagged ? "Select" : nil, isEdited ? "Edited" : nil].compactMap { $0 }.joined(separator: ", ")
    }
}

enum EditChrome {
    static let barHeight: CGFloat = 44
    static let filmstripHeight: CGFloat = 72

    /// Tab title with the file extension faded (`IMG_0412` + muted `.CR3`).
    static func tabTitle(_ title: String, font: UIFont = AppTheme.Font.control, color: UIColor = AppTheme.textPrimary) -> NSAttributedString {
        let ns = title as NSString
        let ext = ns.pathExtension
        let result = NSMutableAttributedString(string: ext.isEmpty ? title : ns.deletingPathExtension, attributes: [.font: font, .foregroundColor: color])
        if !ext.isEmpty {
            result.append(NSAttributedString(string: "." + ext, attributes: [.font: font, .foregroundColor: AppTheme.textMuted]))
        }
        return result
    }

    static func toolButton(_ title: String, symbol: String) -> UIButton {
        var config = UIButton.Configuration.plain()
        config.cornerStyle = .capsule
        config.image = UIImage(systemName: symbol)
        config.preferredSymbolConfigurationForImage = .init(pointSize: 17, weight: .medium)
        config.imagePlacement = .top
        config.imagePadding = 3
        config.contentInsets = .zero
        config.baseForegroundColor = AppTheme.textPrimary
        config.attributedTitle = AttributedString(title, attributes: AttributeContainer([
            .font: UIFont.systemFont(ofSize: 12, weight: .medium)
        ]))
        let button = UIButton(configuration: config)
        button.accessibilityLabel = title
        // Pressed: a soft capsule behind the tool and a quick spring, inside the glass bar.
        button.configurationUpdateHandler = { button in
            let pressed = button.isHighlighted
            button.configuration?.background.backgroundColor = pressed ? AppTheme.borderHover : .clear
            let scale: CGFloat = pressed ? 0.92 : 1
            UIView.animate(withDuration: UIAccessibility.isReduceMotionEnabled ? 0 : 0.28, delay: 0,
                           usingSpringWithDamping: 0.62, initialSpringVelocity: 0,
                           options: [.beginFromCurrentState, .allowUserInteraction]) {
                button.transform = CGAffineTransform(scaleX: scale, y: scale)
            }
        }
        return button
    }

    /// Icon-only toolbar button for use inside a glass capsule (44 × 44 pt touch target).
    static func iconButton(systemImage: String, accessibilityLabel: String) -> UIButton {
        var config = UIButton.Configuration.plain()
        config.image = UIImage(systemName: systemImage)
        config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 16, weight: .medium)
        config.baseForegroundColor = AppTheme.textPrimary
        config.contentInsets = .zero
        let button = UIButton(configuration: config)
        button.accessibilityLabel = accessibilityLabel
        button.translatesAutoresizingMaskIntoConstraints = false
        // A compact stack can collapse individual actions to zero width.
        let width = button.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget)
        width.priority = .required - 1
        NSLayoutConstraint.activate([
            width,
            button.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
        ])
        return button
    }

    /// Updates an `iconButton`'s symbol and colour (active toggles use the accent / flag tint).
    static func setIcon(_ button: UIButton, systemImage: String, color: UIColor = AppTheme.textPrimary) {
        var config = button.configuration ?? .plain()
        config.image = UIImage(systemName: systemImage)
        config.baseForegroundColor = color
        button.configuration = config
    }

    /// Small coloured status dot (flagged amber, edited grey).
    static func dot(color: UIColor, size: CGFloat = 6) -> UIView {
        let view = UIView()
        view.backgroundColor = color
        view.layer.cornerRadius = size / 2
        view.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            view.widthAnchor.constraint(equalToConstant: size),
            view.heightAnchor.constraint(equalToConstant: size),
        ])
        return view
    }
}

/// Slide a finger along a glass tool bar, like the system tab bar: a lifted highlight follows
/// the finger between tools (with a selection tick on each new tool), and lifting the finger
/// runs the tool under it. A plain tap is left to the buttons themselves.
final class ToolBarScrubber: NSObject, UIGestureRecognizerDelegate {
    private weak var host: UIView?
    private let buttons: [UIButton]
    private let lens = UIView()
    private let feedback = UISelectionFeedbackGenerator()
    private var current: UIButton?
    /// The finger has left the bar: nothing is selected and lifting does nothing.
    private var isOutside = false
    /// How far beyond the bar (sideways / above or below) the finger may drift and still select.
    private let horizontalSlop: CGFloat = 20
    private let verticalSlop: CGFloat = 36

    /// `host` holds the buttons (the bar's `contentView`); the highlight sits beneath them.
    init(host: UIView, buttons: [UIButton]) {
        self.host = host
        self.buttons = buttons
        super.init()
        lens.isUserInteractionEnabled = false
        lens.backgroundColor = AppTheme.borderHover
        lens.layer.cornerCurve = .continuous
        lens.alpha = 0
        host.insertSubview(lens, at: 0)
        let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        pan.maximumNumberOfTouches = 1
        pan.delegate = self
        host.addGestureRecognizer(pan)
    }

    private var visibleButtons: [UIButton] {
        buttons.filter { !$0.isHidden && $0.isEnabled && $0.window != nil }
    }

    private func frame(of button: UIButton) -> CGRect {
        guard let host else { return .zero }
        return button.convert(button.bounds, to: host)
    }

    private func button(nearestTo x: CGFloat) -> UIButton? {
        visibleButtons.min { abs(frame(of: $0).midX - x) < abs(frame(of: $1).midX - x) }
    }

    private func isInside(_ point: CGPoint) -> Bool {
        guard let host else { return false }
        return host.bounds.insetBy(dx: -horizontalSlop, dy: -verticalSlop).contains(point)
    }

    @objc private func handlePan(_ pan: UIPanGestureRecognizer) {
        guard let host else { return }
        let point = pan.location(in: host)
        switch pan.state {
        case .began:
            guard let start = button(nearestTo: point.x) else { return }
            feedback.prepare()
            current = start
            isOutside = false
            let rect = frame(of: start)
            lens.bounds = CGRect(origin: .zero, size: rect.size)
            lens.center = CGPoint(x: rect.midX, y: rect.midY)
            lens.layer.cornerRadius = rect.height / 2
            showLens(true)
            follow(point)
        case .changed:
            follow(point)
        case .ended:
            finish(select: isInside(point) ? current : nil)
        default:
            finish(select: nil)
        }
    }

    /// The highlight tracks the finger (clamped to the bar) and ticks as it reaches a new tool.
    /// Dragging off the bar drops the selection, so lifting there cancels; coming back picks it up again.
    private func follow(_ point: CGPoint) {
        guard let host, let first = visibleButtons.first, let last = visibleButtons.last else { return }
        guard isInside(point) else {
            if !isOutside {
                isOutside = true
                current = nil
                showLens(false)
            }
            return
        }
        if isOutside {
            isOutside = false
            showLens(true)
        }
        let half = lens.bounds.width / 2
        let x = min(max(point.x, frame(of: first).minX + half), frame(of: last).maxX - half)
        lens.center.x = x
        lens.center.y = host.bounds.midY
        if let nearest = button(nearestTo: x), nearest !== current {
            current = nearest
            feedback.selectionChanged()
            feedback.prepare()
        }
    }

    /// Lifted highlight in, or shrunk away when the finger leaves the bar.
    private func showLens(_ visible: Bool) {
        animate {
            self.lens.alpha = visible ? 1 : 0
            self.lens.transform = visible ? CGAffineTransform(scaleX: 1.08, y: 1.08) : CGAffineTransform(scaleX: 0.85, y: 0.85)
        }
    }

    private func finish(select button: UIButton?) {
        current = nil
        let wasOutside = isOutside
        isOutside = false
        let target = button.map(frame(of:))
        if wasOutside {
            // Already faded away; just reset it for next time.
            lens.layer.removeAllAnimations()
            lens.alpha = 0
            lens.transform = .identity
            return
        }
        animate {
            if let target { self.lens.center = CGPoint(x: target.midX, y: target.midY) }
            self.lens.transform = .identity
        } completion: {
            UIView.animate(withDuration: 0.18, delay: 0, options: [.beginFromCurrentState, .allowUserInteraction]) {
                self.lens.alpha = 0
            }
        }
        // Buttons whose primary action is a menu present it from here as well.
        button?.performPrimaryAction()
    }

    private func animate(_ changes: @escaping () -> Void, completion: (() -> Void)? = nil) {
        let reduceMotion = UIAccessibility.isReduceMotionEnabled
        UIView.animate(withDuration: reduceMotion ? 0.1 : 0.32, delay: 0,
                       usingSpringWithDamping: reduceMotion ? 1 : 0.72, initialSpringVelocity: 0,
                       options: [.beginFromCurrentState, .allowUserInteraction], animations: changes) { _ in
            completion?()
        }
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        visibleButtons.count > 1
    }
}
