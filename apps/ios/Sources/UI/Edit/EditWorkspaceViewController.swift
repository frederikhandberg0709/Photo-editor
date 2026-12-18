import UIKit

/// Entry point of the Edit workspace for a photo whose tab `photo-core` has opened or focused.
///
/// Milestone 3 only needs Review's **Edit** action to land here with the right tab active and
/// the shared last-viewed photo updated; the multi-tab strip, Metal/Core Image canvas and tools
/// replace this view in Milestone 4.
final class EditWorkspaceViewController: UIViewController {
    private let store: PhotoStore
    private let photo: PhotoItemDto
    private let imageView = UIImageView()
    private var loadOperation: Operation?

    init(store: PhotoStore, photo: PhotoItemDto) {
        self.store = store
        self.photo = photo
        super.init(nibName: nil, bundle: nil)
        title = photo.fileName
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.canvasBackdrop
        navigationItem.largeTitleDisplayMode = .never

        imageView.contentMode = .scaleAspectFit
        imageView.accessibilityIgnoresInvertColors = true
        imageView.isAccessibilityElement = true
        imageView.accessibilityLabel = photo.fileName
        imageView.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(imageView)

        let chip = Glass.makeSurface(style: .clear, cornerRadius: 18)
        let label = UILabel()
        label.text = "Editing tools arrive with the Edit workspace (Milestone 4)"
        label.font = AppTheme.Font.readoutMedium
        label.textColor = AppTheme.textSecondary
        label.numberOfLines = 0
        label.textAlignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        chip.contentView.addSubview(label)
        chip.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(chip)

        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            imageView.topAnchor.constraint(equalTo: safe.topAnchor, constant: AppTheme.Spacing.l),
            imageView.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            imageView.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            imageView.bottomAnchor.constraint(equalTo: chip.topAnchor, constant: -AppTheme.Spacing.l),
            chip.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            chip.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.l),
            chip.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            chip.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            label.topAnchor.constraint(equalTo: chip.contentView.topAnchor, constant: AppTheme.Spacing.s + 2),
            label.bottomAnchor.constraint(equalTo: chip.contentView.bottomAnchor, constant: -AppTheme.Spacing.s - 2),
            label.leadingAnchor.constraint(equalTo: chip.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            label.trailingAnchor.constraint(equalTo: chip.contentView.trailingAnchor, constant: -AppTheme.Spacing.l),
        ])
    }

    override func viewIsAppearing(_ animated: Bool) {
        super.viewIsAppearing(animated)
        guard imageView.image == nil, loadOperation == nil else { return }
        let screen = view.window?.screen.bounds.size ?? view.bounds.size
        let size = (max(screen.width, screen.height) * traitCollection.displayScale / 128).rounded(.up) * 128
        loadOperation = store.loupeImages.loadDisplayImage(for: photo, maxPixelSize: size) { [weak self] image in
            self?.imageView.image = image
        }
    }

    deinit {
        loadOperation?.cancel()
    }
}
