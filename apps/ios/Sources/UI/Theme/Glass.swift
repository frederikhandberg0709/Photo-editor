import UIKit

/// Liquid Glass chrome factory (docs/DESIGN.md §2).
///
/// iOS 26+: `UIGlassEffect` / `UIGlassContainerEffect` / `UIButton.Configuration.glass()`.
/// iOS 17–25: crisp `UIBlurEffect` materials with a 0.5 pt hairline.
/// Reduce Transparency: opaque high-contrast neutral surfaces with a 1 pt border.
enum Glass {
    enum Style {
        /// Toolbars, action capsules, floating panels.
        case regular
        /// Subtle HUD chips over imagery.
        case clear
    }

    static var prefersOpaqueChrome: Bool { UIAccessibility.isReduceTransparencyEnabled }

    /// A floating glass surface. Put content in `contentView`.
    static func makeSurface(style: Style = .regular, cornerRadius: CGFloat, interactive: Bool = false) -> UIVisualEffectView {
        let view: UIVisualEffectView
        if prefersOpaqueChrome {
            view = UIVisualEffectView(effect: nil)
            view.backgroundColor = AppTheme.surfaceSolidChrome
            view.layer.borderWidth = 1
            view.layer.borderColor = AppTheme.borderHover.cgColor
        } else if #available(iOS 26.0, *) {
            let effect = UIGlassEffect(style: style == .clear ? .clear : .regular)
            effect.isInteractive = interactive
            view = UIVisualEffectView(effect: effect)
        } else {
            let blur: UIBlurEffect.Style = style == .clear ? .systemUltraThinMaterial : .systemChromeMaterial
            view = UIVisualEffectView(effect: UIBlurEffect(style: blur))
            view.layer.borderWidth = 0.5
            view.layer.borderColor = AppTheme.borderHairline.cgColor
        }
        view.layer.cornerRadius = cornerRadius
        view.layer.cornerCurve = .continuous
        view.clipsToBounds = true
        return view
    }

    /// Groups neighbouring glass surfaces so they share refraction and morph together on iOS 26.
    /// Falls back to a transparent plain container.
    static func makeContainer(spacing: CGFloat = AppTheme.Spacing.s) -> UIVisualEffectView {
        if #available(iOS 26.0, *), !prefersOpaqueChrome {
            let effect = UIGlassContainerEffect()
            effect.spacing = spacing
            return UIVisualEffectView(effect: effect)
        }
        return UIVisualEffectView(effect: nil)
    }

    /// Glass capsule button. Use `prominent` for the single primary action on a screen.
    static func makeButton(title: String?, systemImage: String?, prominent: Bool = false) -> UIButton {
        var config: UIButton.Configuration
        if prefersOpaqueChrome {
            config = prominent ? .filled() : .plain()
            config.baseBackgroundColor = prominent ? AppTheme.accentPrimary : nil
            config.background.backgroundColor = prominent ? AppTheme.accentPrimary : AppTheme.surfaceSolidChrome
            config.background.strokeColor = AppTheme.borderHover
            config.background.strokeWidth = 1
        } else if #available(iOS 26.0, *) {
            config = prominent ? .prominentGlass() : .glass()
        } else if prominent {
            config = .filled()
            config.baseBackgroundColor = AppTheme.accentPrimary
        } else {
            config = .plain()
            config.background.visualEffect = UIBlurEffect(style: .systemChromeMaterial)
            config.background.strokeColor = AppTheme.borderHairline
            config.background.strokeWidth = 0.5
        }
        config.cornerStyle = .capsule
        config.title = title
        if let systemImage {
            config.image = UIImage(systemName: systemImage)
            config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 14, weight: .medium)
            config.imagePadding = title == nil ? 0 : 6
        }
        config.baseForegroundColor = prominent ? .white : AppTheme.textPrimary
        config.contentInsets = NSDirectionalEdgeInsets(top: 11, leading: title == nil ? 11 : 18, bottom: 11, trailing: title == nil ? 11 : 18)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = UIFont.systemFont(ofSize: 15, weight: .semibold)
            return attrs
        }

        let button = UIButton(configuration: config)
        if #unavailable(iOS 26.0) {
            // Tactile press scale for the material fallback (glass has its own press response).
            button.configurationUpdateHandler = { button in
                let scale: CGFloat = button.isHighlighted ? 0.94 : 1
                UIView.animate(withDuration: 0.12, delay: 0, options: [.beginFromCurrentState, .allowUserInteraction]) {
                    button.transform = CGAffineTransform(scaleX: scale, y: scale)
                }
            }
        }
        button.accessibilityLabel = title
        return button
    }

    /// Navigation bar item styled as the screen's prominent action on iOS 26.
    static func prominentBarItem(title: String, image: UIImage? = nil, primaryAction: UIAction? = nil, menu: UIMenu? = nil) -> UIBarButtonItem {
        let item = UIBarButtonItem(title: title, image: image, primaryAction: primaryAction, menu: menu)
        if #available(iOS 26.0, *) {
            item.style = .prominent
            item.tintColor = AppTheme.accentPrimary
        } else {
            item.style = .done
        }
        return item
    }
}

/// A shadowless `RAW` / `JPG` format pill drawn over thumbnails.
final class FormatBadgeView: UIView {
    private let label = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = UIColor.black.withAlphaComponent(0.55)
        layer.cornerRadius = 4
        layer.cornerCurve = .continuous
        label.translatesAutoresizingMaskIntoConstraints = false
        addSubview(label)
        NSLayoutConstraint.activate([
            label.topAnchor.constraint(equalTo: topAnchor, constant: 2),
            label.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -2),
            label.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 5),
            label.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -5),
        ])
        isAccessibilityElement = false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func configure(format: PhotoFormatDto) {
        label.attributedText = AppTheme.microText(format.badgeTitle, color: UIColor.white.withAlphaComponent(0.94))
    }
}

extension PhotoFormatDto {
    var badgeTitle: String {
        switch self {
        case .raw: return "RAW"
        case .jpeg: return "JPG"
        }
    }
}
