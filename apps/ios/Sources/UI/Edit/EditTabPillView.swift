import UIKit

/// iPhone / compact-width Liquid Glass tab pill: active photo thumbnail + title + tab count.
/// Swipe horizontally to switch to the adjacent tab; tap to open the Tab Overview.
final class EditTabPillView: UIView {
    /// `-1` = previous tab, `+1` = next tab.
    var onSwitch: ((Int) -> Void)?
    var onTap: (() -> Void)?

    private weak var pipeline: RenditionPipeline?
    private let surface = Glass.makeSurface(cornerRadius: EditChrome.barHeight / 2, interactive: true)
    private let content = UIStackView()
    private let thumbnail = UIImageView()
    private let titleLabel = UILabel()
    private let flagDot = EditChrome.dot(color: AppTheme.flagSelect)
    private let countLabel = UILabel()
    private let countBadge = UIView()
    private var ticket: RenditionTicket?
    private var photoId: String?
    private var tabCount = 0
    private var activeIndex = 0

    init(pipeline: RenditionPipeline) {
        self.pipeline = pipeline
        super.init(frame: .zero)
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)

        thumbnail.contentMode = .scaleAspectFill
        thumbnail.clipsToBounds = true
        thumbnail.layer.cornerRadius = 5
        thumbnail.layer.cornerCurve = .continuous
        thumbnail.backgroundColor = AppTheme.canvasBackdrop
        thumbnail.accessibilityIgnoresInvertColors = true

        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        titleLabel.setContentHuggingPriority(.defaultLow, for: .horizontal)
        countBadge.setContentHuggingPriority(.required, for: .horizontal)
        countLabel.setContentHuggingPriority(.required, for: .horizontal)

        countLabel.font = UIFont.monospacedDigitSystemFont(ofSize: 12, weight: .semibold)
        countLabel.textColor = AppTheme.textPrimary
        countLabel.textAlignment = .center
        countLabel.translatesAutoresizingMaskIntoConstraints = false
        countBadge.layer.cornerRadius = 6
        countBadge.layer.cornerCurve = .continuous
        countBadge.layer.borderWidth = 1.5
        countBadge.layer.borderColor = AppTheme.textPrimary.cgColor
        countBadge.addSubview(countLabel)
        countBadge.translatesAutoresizingMaskIntoConstraints = false

        [thumbnail, titleLabel, flagDot, countBadge].forEach { content.addArrangedSubview($0) }
        content.axis = .horizontal
        content.alignment = .center
        content.spacing = 8
        content.translatesAutoresizingMaskIntoConstraints = false
        surface.contentView.addSubview(content)

        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            surface.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),
            content.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: 10),
            content.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -10),
            content.centerYAnchor.constraint(equalTo: surface.contentView.centerYAnchor),
            thumbnail.widthAnchor.constraint(equalToConstant: 24),
            thumbnail.heightAnchor.constraint(equalToConstant: 24),
            countBadge.heightAnchor.constraint(equalToConstant: 22),
            countBadge.widthAnchor.constraint(greaterThanOrEqualToConstant: 22),
            countLabel.leadingAnchor.constraint(equalTo: countBadge.leadingAnchor, constant: 5),
            countLabel.trailingAnchor.constraint(equalTo: countBadge.trailingAnchor, constant: -5),
            countLabel.centerYAnchor.constraint(equalTo: countBadge.centerYAnchor),
        ])

        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(handleTap)))
        let swipe = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
        addGestureRecognizer(swipe)

        isAccessibilityElement = true
        accessibilityTraits = [.button, .adjustable]
        accessibilityHint = "Opens the tab overview. Swipe up or down to switch tabs."
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: EditTabPillView, _: UITraitCollection) in
            view.countBadge.layer.borderColor = AppTheme.textPrimary.resolvedColor(with: view.traitCollection).cgColor
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func configure(active: EditTabModel?, index: Int, count: Int) {
        tabCount = count
        activeIndex = index
        titleLabel.attributedText = active.map { EditChrome.tabTitle(($0.title as NSString).deletingPathExtension) }
        flagDot.isHidden = active?.isFlagged != true
        countLabel.text = "\(count)"
        accessibilityLabel = active.map { "\($0.accessibilityLabel), tab \(index + 1) of \(count)" } ?? "No tabs"

        guard let active, active.photoId != photoId || thumbnail.image == nil else { return }
        photoId = active.photoId
        ticket?.cancel()
        thumbnail.image = nil
        guard let photo = active.photo, !photo.isMissing, let pipeline else { return }
        let id = photo.id
        ticket = pipeline.request(photo, priority: .visible, maxPixelSize: 128) { [weak self] image in
            guard let self, self.photoId == id else { return }
            self.thumbnail.image = image
        }
    }

    // MARK: - Gestures

    @objc private func handleTap() {
        onTap?()
    }

    @objc private func handlePan(_ gesture: UIPanGestureRecognizer) {
        let translation = gesture.translation(in: self).x
        switch gesture.state {
        case .changed:
            // Rubber-band the label so the swipe feels attached to the finger.
            let canMove = translation < 0 ? activeIndex < tabCount - 1 : activeIndex > 0
            content.transform = CGAffineTransform(translationX: translation * (canMove ? 0.6 : 0.2), y: 0)
        case .ended, .cancelled:
            let velocity = gesture.velocity(in: self).x
            var direction = 0
            if gesture.state == .ended, translation < -36 || velocity < -400 {
                direction = 1
            } else if gesture.state == .ended, translation > 36 || velocity > 400 {
                direction = -1
            }
            let target = activeIndex + direction
            guard direction != 0, target >= 0, target < tabCount else {
                UIView.animate(withDuration: 0.25, delay: 0, usingSpringWithDamping: 0.8, initialSpringVelocity: 0) {
                    self.content.transform = .identity
                }
                return
            }
            // Slide out, switch, slide the new title in from the other side.
            let width = bounds.width
            UIView.animate(withDuration: 0.12, delay: 0, options: [.curveEaseIn]) {
                self.content.transform = CGAffineTransform(translationX: CGFloat(-direction) * width * 0.4, y: 0)
                self.content.alpha = 0
            } completion: { _ in
                self.onSwitch?(direction)
                UISelectionFeedbackGenerator().selectionChanged()
                self.content.transform = CGAffineTransform(translationX: CGFloat(direction) * width * 0.4, y: 0)
                UIView.animate(withDuration: 0.22, delay: 0, usingSpringWithDamping: 0.85, initialSpringVelocity: 0) {
                    self.content.transform = .identity
                    self.content.alpha = 1
                }
            }
        default:
            break
        }
    }

    override func accessibilityIncrement() {
        onSwitch?(1)
    }

    override func accessibilityDecrement() {
        onSwitch?(-1)
    }

    override func accessibilityActivate() -> Bool {
        onTap?()
        return true
    }
}
