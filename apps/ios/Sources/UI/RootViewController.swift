import UIKit

/// Minimal runnable UIKit shell proving Rust FFI connectivity and Liquid Glass chrome
/// over a neutral color-accurate canvas backdrop (see docs/DESIGN.md).
final class RootViewController: UIViewController {
    private let store: PhotoStore

    init(store: PhotoStore) {
        self.store = store
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override func viewDidLoad() {
        super.viewDidLoad()

        // Strictly neutral calibrated matte backdrop (never color-tinted).
        view.backgroundColor = UIColor(red: 0x12 / 255.0, green: 0x12 / 255.0, blue: 0x14 / 255.0, alpha: 1.0)

        let card = makeGlassCard()
        card.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(card)

        let titleLabel = UILabel()
        titleLabel.text = "Photo-editor"
        titleLabel.font = .systemFont(ofSize: 28, weight: .semibold)
        titleLabel.textColor = UIColor.white.withAlphaComponent(0.94)
        titleLabel.textAlignment = .center

        let subtitleLabel = UILabel()
        subtitleLabel.text = "iOS / iPadOS Shell (UIKit · Apple Neural Engine Ready)"
        subtitleLabel.font = .systemFont(ofSize: 13, weight: .regular)
        subtitleLabel.textColor = UIColor.white.withAlphaComponent(0.65)
        subtitleLabel.textAlignment = .center
        subtitleLabel.numberOfLines = 0

        let divider = UIView()
        divider.backgroundColor = UIColor.white.withAlphaComponent(0.10)
        divider.translatesAutoresizingMaskIntoConstraints = false
        divider.heightAnchor.constraint(equalToConstant: 1 / UIScreen.main.scale).isActive = true

        let summary = store.workspaceSummary()
        let presets = store.exportPresets()

        let statusLabel = UILabel()
        statusLabel.font = .monospacedDigitSystemFont(ofSize: 13, weight: .medium)
        statusLabel.textColor = UIColor.white.withAlphaComponent(0.84)
        statusLabel.textAlignment = .center
        statusLabel.numberOfLines = 0
        if let summary {
            statusLabel.text = "photo-core v\(summary.coreVersion)  ·  schema v\(summary.schemaVersion)  ·  \(presets.count) presets"
        } else {
            statusLabel.text = "photo-core v\(store.coreVersion)"
        }

        let stack = UIStackView(arrangedSubviews: [titleLabel, subtitleLabel, divider, statusLabel])
        stack.axis = .vertical
        stack.spacing = 12
        stack.setCustomSpacing(16, after: subtitleLabel)
        stack.setCustomSpacing(16, after: divider)
        stack.translatesAutoresizingMaskIntoConstraints = false

        card.contentView.addSubview(stack)

        NSLayoutConstraint.activate([
            card.centerXAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerXAnchor),
            card.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor),
            card.leadingAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 24),
            card.trailingAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -24),
            card.widthAnchor.constraint(lessThanOrEqualToConstant: 460),

            stack.topAnchor.constraint(equalTo: card.contentView.topAnchor, constant: 28),
            stack.leadingAnchor.constraint(equalTo: card.contentView.leadingAnchor, constant: 28),
            stack.trailingAnchor.constraint(equalTo: card.contentView.trailingAnchor, constant: -28),
            stack.bottomAnchor.constraint(equalTo: card.contentView.bottomAnchor, constant: -28),
        ])
    }

    private func makeGlassCard() -> UIVisualEffectView {
        let effectView: UIVisualEffectView
        if #available(iOS 26.0, *), !UIAccessibility.isReduceTransparencyEnabled {
            let glass = UIGlassEffect(style: .regular)
            effectView = UIVisualEffectView(effect: glass)
        } else {
            effectView = UIVisualEffectView(effect: UIBlurEffect(style: .systemChromeMaterialDark))
            effectView.layer.borderWidth = 1 / UIScreen.main.scale
            effectView.layer.borderColor = UIColor.white.withAlphaComponent(0.12).cgColor
        }
        effectView.layer.cornerRadius = 22
        effectView.layer.cornerCurve = .continuous
        effectView.clipsToBounds = true
        return effectView
    }
}
