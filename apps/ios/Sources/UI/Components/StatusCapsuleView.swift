import UIKit

/// Floating Liquid Glass capsule for background work: spinner, determinate progress with Cancel,
/// or a short result message.
final class StatusCapsuleView: UIView {
    enum State: Equatable {
        case hidden
        case activity(String)
        case progress(String, fraction: Float, cancellable: Bool)
        case message(String, isError: Bool)
    }

    var onCancel: (() -> Void)?

    private let surface = Glass.makeSurface(cornerRadius: 26)
    private let spinner = UIActivityIndicatorView(style: .medium)
    private let icon = UIImageView()
    private let label = UILabel()
    private let progressView = UIProgressView(progressViewStyle: .default)
    private let cancelButton = UIButton(type: .system)
    private(set) var state: State = .hidden

    override init(frame: CGRect) {
        super.init(frame: frame)
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)

        spinner.color = AppTheme.textSecondary
        spinner.hidesWhenStopped = true
        icon.contentMode = .scaleAspectFit
        icon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 15, weight: .semibold)
        icon.setContentHuggingPriority(.required, for: .horizontal)

        label.font = AppTheme.Font.readoutMedium
        label.adjustsFontForContentSizeCategory = true
        label.textColor = AppTheme.textPrimary
        label.numberOfLines = 2

        progressView.progressTintColor = AppTheme.accentPrimary
        progressView.trackTintColor = AppTheme.borderHairline

        var cancelConfig = UIButton.Configuration.plain()
        cancelConfig.image = UIImage(systemName: "xmark.circle.fill")
        cancelConfig.baseForegroundColor = AppTheme.textSecondary
        cancelConfig.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 20, weight: .regular)
        cancelButton.configuration = cancelConfig
        cancelButton.accessibilityLabel = "Cancel"
        cancelButton.addAction(UIAction { [weak self] _ in self?.onCancel?() }, for: .primaryActionTriggered)
        cancelButton.setContentHuggingPriority(.required, for: .horizontal)
        NSLayoutConstraint.activate([
            cancelButton.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            cancelButton.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
        ])

        let textStack = UIStackView(arrangedSubviews: [label, progressView])
        textStack.axis = .vertical
        textStack.spacing = 6

        let row = UIStackView(arrangedSubviews: [spinner, icon, textStack, cancelButton])
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = AppTheme.Spacing.m
        row.translatesAutoresizingMaskIntoConstraints = false
        surface.contentView.addSubview(row)

        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.heightAnchor.constraint(greaterThanOrEqualToConstant: 52),
            row.topAnchor.constraint(equalTo: surface.contentView.topAnchor, constant: 4),
            row.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor, constant: -4),
            row.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: AppTheme.Spacing.xl),
            row.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -AppTheme.Spacing.s),
            row.centerYAnchor.constraint(equalTo: surface.contentView.centerYAnchor),
            textStack.widthAnchor.constraint(greaterThanOrEqualToConstant: 160),
        ])

        isAccessibilityElement = true
        accessibilityTraits = .updatesFrequently
        apply(.hidden, animated: false)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func apply(_ newState: State, animated: Bool = true) {
        let wasHidden = state == .hidden
        state = newState
        switch newState {
        case .hidden:
            break
        case .activity(let text):
            spinner.startAnimating()
            icon.isHidden = true
            label.text = text
            progressView.isHidden = true
            cancelButton.isHidden = true
        case .progress(let text, let fraction, let cancellable):
            spinner.stopAnimating()
            icon.isHidden = true
            label.text = text
            progressView.isHidden = false
            progressView.setProgress(fraction, animated: animated && !wasHidden)
            cancelButton.isHidden = !cancellable
        case .message(let text, let isError):
            spinner.stopAnimating()
            icon.isHidden = false
            icon.image = UIImage(systemName: isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
            icon.tintColor = isError ? AppTheme.flagSelect : AppTheme.accentPrimary
            label.text = text
            progressView.isHidden = true
            cancelButton.isHidden = true
        }
        accessibilityLabel = label.text

        if newState == .hidden {
            guard !wasHidden else {
                isHidden = true
                return
            }
            let hide = {
                self.alpha = 0
                self.transform = CGAffineTransform(translationX: 0, y: 12)
            }
            guard animated else {
                hide()
                isHidden = true
                return
            }
            UIView.animate(withDuration: 0.2, animations: hide) { _ in
                if self.state == .hidden { self.isHidden = true }
            }
        } else if wasHidden {
            isHidden = false
            transform = CGAffineTransform(translationX: 0, y: 12)
            alpha = 0
            let show = {
                self.alpha = 1
                self.transform = .identity
            }
            if animated {
                UIView.animate(withDuration: 0.25, delay: 0, usingSpringWithDamping: 0.85, initialSpringVelocity: 0, animations: show)
            } else {
                show()
            }
            UIAccessibility.post(notification: .announcement, argument: label.text)
        }
    }
}

/// Centered empty-state message with an optional action.
final class EmptyStateView: UIView {
    init(systemImage: String, title: String, message: String? = nil, action: UIButton? = nil) {
        super.init(frame: .zero)
        let imageView = UIImageView(image: UIImage(systemName: systemImage))
        imageView.tintColor = AppTheme.textMuted
        imageView.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 40, weight: .light)
        imageView.contentMode = .scaleAspectFit

        let titleLabel = UILabel()
        titleLabel.text = title
        titleLabel.font = AppTheme.Font.sectionTitle
        titleLabel.adjustsFontForContentSizeCategory = true
        titleLabel.textColor = AppTheme.textPrimary
        titleLabel.textAlignment = .center
        titleLabel.numberOfLines = 0

        let messageLabel = UILabel()
        messageLabel.text = message
        messageLabel.font = AppTheme.Font.control
        messageLabel.adjustsFontForContentSizeCategory = true
        messageLabel.textColor = AppTheme.textSecondary
        messageLabel.textAlignment = .center
        messageLabel.numberOfLines = 0

        var views: [UIView] = [imageView, titleLabel]
        if message != nil { views.append(messageLabel) }
        if let action { views.append(action) }
        let stack = UIStackView(arrangedSubviews: views)
        stack.axis = .vertical
        stack.alignment = .center
        stack.spacing = AppTheme.Spacing.s
        stack.setCustomSpacing(AppTheme.Spacing.l, after: imageView)
        stack.setCustomSpacing(AppTheme.Spacing.xl, after: views.last!)
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: safeAreaLayoutGuide.centerYAnchor),
            stack.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 32),
            stack.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -32),
            stack.widthAnchor.constraint(lessThanOrEqualToConstant: 420),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }
}

extension UIViewController {
    func presentError(_ error: Error, title: String = "Something went wrong") {
        let alert = UIAlertController(title: title, message: error.localizedDescription, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        present(alert, animated: true)
    }

    /// Text-field alert used for New Project / Rename.
    func presentNameAlert(title: String, message: String? = nil, initialText: String, actionTitle: String, onSubmit: @escaping (String) -> Void) {
        let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
        alert.addTextField { field in
            field.text = initialText
            field.placeholder = "Project name"
            field.autocapitalizationType = .words
            field.clearButtonMode = .whileEditing
            field.returnKeyType = .done
        }
        let submit = UIAlertAction(title: actionTitle, style: .default) { [weak alert] _ in
            let text = alert?.textFields?.first?.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            onSubmit(text)
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(submit)
        alert.preferredAction = submit
        present(alert, animated: true) {
            alert.textFields?.first?.selectAll(nil)
        }
    }
}
