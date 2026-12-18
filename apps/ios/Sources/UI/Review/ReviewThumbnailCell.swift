import UIKit

/// Square Review grid thumbnail fed by `RenditionPipeline` (photo-core's priority decode queue).
final class ReviewThumbnailCell: UICollectionViewCell {
    static let reuseIdentifier = "ReviewThumbnailCell"

    let imageView = UIImageView()
    private let badge = FormatBadgeView()
    private let flagBadge = UIView()
    private let flagIcon = UIImageView(image: UIImage(systemName: "flag.fill"))
    private let missingIcon = UIImageView(image: UIImage(systemName: "exclamationmark.triangle.fill"))
    private let currentRing = UIView()
    private var photoId: String?
    private var ticket: RenditionTicket?

    /// Highlights the photo last inspected, so returning from the loupe or Edit shows where you were.
    var isCurrent = false {
        didSet { currentRing.isHidden = !isCurrent }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentView.backgroundColor = AppTheme.canvasBackdrop
        contentView.clipsToBounds = true
        imageView.contentMode = .scaleAspectFill
        imageView.clipsToBounds = true
        imageView.accessibilityIgnoresInvertColors = true

        flagBadge.backgroundColor = UIColor.black.withAlphaComponent(0.55)
        flagBadge.layer.cornerRadius = 11
        flagIcon.tintColor = AppTheme.flagSelect
        flagIcon.contentMode = .center
        flagIcon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 10, weight: .bold)
        flagIcon.translatesAutoresizingMaskIntoConstraints = false
        flagBadge.addSubview(flagIcon)

        missingIcon.tintColor = AppTheme.flagSelect
        missingIcon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)

        currentRing.isUserInteractionEnabled = false
        currentRing.layer.borderColor = AppTheme.accentPrimary.cgColor
        currentRing.layer.borderWidth = 2
        currentRing.isHidden = true

        [imageView, badge, flagBadge, missingIcon, currentRing].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        NSLayoutConstraint.activate([
            imageView.topAnchor.constraint(equalTo: contentView.topAnchor),
            imageView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            imageView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            imageView.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            currentRing.topAnchor.constraint(equalTo: contentView.topAnchor),
            currentRing.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            currentRing.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            currentRing.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            badge.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 6),
            badge.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -6),
            flagBadge.widthAnchor.constraint(equalToConstant: 22),
            flagBadge.heightAnchor.constraint(equalToConstant: 22),
            flagBadge.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 6),
            flagBadge.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -6),
            flagIcon.centerXAnchor.constraint(equalTo: flagBadge.centerXAnchor, constant: 0.5),
            flagIcon.centerYAnchor.constraint(equalTo: flagBadge.centerYAnchor),
            missingIcon.centerXAnchor.constraint(equalTo: contentView.centerXAnchor),
            missingIcon.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .image
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: Self, _) in
            cell.currentRing.layer.borderColor = AppTheme.accentPrimary.resolvedColor(with: cell.traitCollection).cgColor
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        ticket?.cancel()
        ticket = nil
        imageView.image = nil
        photoId = nil
        isCurrent = false
    }

    func configure(with photo: PhotoItemDto, pipeline: RenditionPipeline, pixelSize: CGFloat) {
        let isSamePhoto = photoId == photo.id
        photoId = photo.id
        badge.configure(format: photo.format)
        flagBadge.isHidden = !photo.isFlagged
        missingIcon.isHidden = !photo.isMissing
        accessibilityLabel = [photo.fileName, photo.format.badgeTitle, photo.isFlagged ? "Select" : nil, photo.isMissing ? "Missing" : nil]
            .compactMap { $0 }
            .joined(separator: ", ")
        // Reconfiguring (flag change) keeps the image that's already showing.
        if isSamePhoto, imageView.image != nil { return }
        guard !photo.isMissing else {
            imageView.image = nil
            return
        }

        let photoId = photo.id
        ticket?.cancel()
        ticket = pipeline.request(photo, priority: .visible, maxPixelSize: pixelSize) { [weak self] image in
            guard let self, self.photoId == photoId, let image else { return }
            let isFirst = self.imageView.image == nil
            self.imageView.image = image
            if isFirst, self.window != nil {
                self.imageView.alpha = 0
                UIView.animate(withDuration: 0.15) { self.imageView.alpha = 1 }
            }
        }
    }
}
