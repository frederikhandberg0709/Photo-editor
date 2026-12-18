import UIKit

/// Import grid cell: thumbnail read straight from the card/drive (ImageIO, embedded RAW preview),
/// `RAW` / `JPG` pill, selection ring + checkmark, and the file name.
final class ImportCandidateCell: UICollectionViewCell {
    static let reuseIdentifier = "ImportCandidateCell"

    private let imageWell = UIView()
    private let imageView = UIImageView()
    private let badge = FormatBadgeView()
    private let checkmark = UIImageView()
    private let selectionRing = UIView()
    private let nameLabel = UILabel()
    private var path: String?
    private var request: Operation?

    var isPreviewFocused: Bool = false {
        didSet { updateAppearance() }
    }

    override var isSelected: Bool {
        didSet { updateAppearance() }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)

        imageWell.backgroundColor = AppTheme.canvasBackdrop
        imageWell.layer.cornerRadius = AppTheme.Radius.thumbnail
        imageWell.layer.cornerCurve = .continuous
        imageWell.clipsToBounds = true

        imageView.contentMode = .scaleAspectFill
        imageView.clipsToBounds = true
        imageView.accessibilityIgnoresInvertColors = true

        selectionRing.isUserInteractionEnabled = false
        selectionRing.layer.cornerRadius = AppTheme.Radius.thumbnail
        selectionRing.layer.cornerCurve = .continuous
        selectionRing.layer.borderWidth = 3

        checkmark.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 20, weight: .semibold)
        checkmark.layer.shadowColor = UIColor.black.cgColor
        checkmark.layer.shadowOpacity = 0.35
        checkmark.layer.shadowRadius = 2
        checkmark.layer.shadowOffset = .zero

        nameLabel.font = AppTheme.Font.readout
        nameLabel.adjustsFontForContentSizeCategory = true
        nameLabel.textColor = AppTheme.textSecondary
        nameLabel.lineBreakMode = .byTruncatingMiddle
        nameLabel.textAlignment = .center

        [imageWell, nameLabel].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        [imageView, badge, selectionRing, checkmark].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            imageWell.addSubview($0)
        }

        NSLayoutConstraint.activate([
            imageWell.topAnchor.constraint(equalTo: contentView.topAnchor),
            imageWell.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            imageWell.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            imageWell.heightAnchor.constraint(equalTo: imageWell.widthAnchor),

            imageView.topAnchor.constraint(equalTo: imageWell.topAnchor),
            imageView.leadingAnchor.constraint(equalTo: imageWell.leadingAnchor),
            imageView.trailingAnchor.constraint(equalTo: imageWell.trailingAnchor),
            imageView.bottomAnchor.constraint(equalTo: imageWell.bottomAnchor),

            selectionRing.topAnchor.constraint(equalTo: imageWell.topAnchor),
            selectionRing.leadingAnchor.constraint(equalTo: imageWell.leadingAnchor),
            selectionRing.trailingAnchor.constraint(equalTo: imageWell.trailingAnchor),
            selectionRing.bottomAnchor.constraint(equalTo: imageWell.bottomAnchor),

            badge.leadingAnchor.constraint(equalTo: imageWell.leadingAnchor, constant: 6),
            badge.bottomAnchor.constraint(equalTo: imageWell.bottomAnchor, constant: -6),

            checkmark.topAnchor.constraint(equalTo: imageWell.topAnchor, constant: 6),
            checkmark.trailingAnchor.constraint(equalTo: imageWell.trailingAnchor, constant: -6),

            nameLabel.topAnchor.constraint(equalTo: imageWell.bottomAnchor, constant: 4),
            nameLabel.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            nameLabel.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            nameLabel.bottomAnchor.constraint(lessThanOrEqualTo: contentView.bottomAnchor),
        ])

        isAccessibilityElement = true
        updateAppearance()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        request?.cancel()
        request = nil
        imageView.image = nil
        path = nil
        isPreviewFocused = false
    }

    func configure(with candidate: ImportCandidateDto, thumbnailPixelSize: CGFloat) {
        path = candidate.path
        badge.configure(format: candidate.format)
        nameLabel.text = candidate.fileName
        accessibilityLabel = "\(candidate.fileName), \(candidate.format.badgeTitle)"

        let url = URL(fileURLWithPath: candidate.path)
        if let cached = ImageLoader.shared.cachedImage(url: url, maxPixelSize: thumbnailPixelSize) {
            imageView.image = cached
            return
        }
        let expectedPath = candidate.path
        request = ImageLoader.shared.load(url: url, maxPixelSize: thumbnailPixelSize) { [weak self] image in
            guard let self, self.path == expectedPath else { return }
            self.imageView.image = image
        }
    }

    private func updateAppearance() {
        checkmark.image = UIImage(systemName: isSelected ? "checkmark.circle.fill" : "circle")
        checkmark.tintColor = isSelected ? AppTheme.accentPrimary : UIColor.white.withAlphaComponent(0.9)
        if isSelected {
            // White backing so the checkmark glyph reads on any photo.
            checkmark.backgroundColor = .white
            checkmark.layer.cornerRadius = 10
        } else {
            checkmark.backgroundColor = .clear
        }
        selectionRing.layer.borderColor = (isSelected ? AppTheme.accentPrimary : (isPreviewFocused ? AppTheme.borderHover : .clear)).cgColor
        selectionRing.layer.borderWidth = isSelected ? 3 : (isPreviewFocused ? 2 : 0)
        imageView.alpha = isSelected ? 0.92 : 1
        accessibilityTraits = isSelected ? [.button, .selected] : [.button]
    }
}
