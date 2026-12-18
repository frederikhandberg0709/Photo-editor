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
