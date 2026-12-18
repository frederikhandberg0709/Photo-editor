import UIKit

/// Square Review grid thumbnail fed by `RenditionPipeline` (photo-core's priority decode queue),
/// drawn with the photo's edits applied.
///
/// Badges: format (bottom-left), workflow flags (top-right: Select, Completed, Exported) and, in
/// selection mode, a check (top-left).
final class ReviewThumbnailCell: UICollectionViewCell {
    static let reuseIdentifier = "ReviewThumbnailCell"

    let imageView = UIImageView()
    private let badge = FormatBadgeView()
    private let flagBadges = FlagBadgesView()
    private let missingIcon = UIImageView(image: UIImage(systemName: "exclamationmark.triangle.fill"))
    private let selectionCheck = UIImageView()
    private let selectionDim = UIView()
    private var photoId: String?
    /// Edit generation the shown image was rendered for (`RenditionPipeline.editGeneration`).
    private var loadedEditGeneration: Int?
    /// Pixel size of the request behind the current image; a bigger grid tile asks for more.
    private var loadedPixelSize: CGFloat = 0
    private var ticket: RenditionTicket?

    /// Shows the selection check; set by the grid when it enters or leaves selection mode.
    var isSelectionMode = false {
        didSet { updateSelectionAppearance() }
    }

    override var isSelected: Bool {
        didSet { updateSelectionAppearance() }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentView.backgroundColor = AppTheme.canvasBackdrop
        contentView.clipsToBounds = true
        imageView.contentMode = .scaleAspectFill
        imageView.clipsToBounds = true
        imageView.accessibilityIgnoresInvertColors = true

        missingIcon.tintColor = AppTheme.flagSelect
        missingIcon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)

        selectionDim.backgroundColor = UIColor.white.withAlphaComponent(0.18)
        selectionDim.isHidden = true
        selectionCheck.contentMode = .center
        selectionCheck.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 20, weight: .regular)
        selectionCheck.layer.shadowColor = UIColor.black.cgColor
        selectionCheck.layer.shadowOpacity = 0.35
        selectionCheck.layer.shadowRadius = 2
        selectionCheck.layer.shadowOffset = .zero
        selectionCheck.isHidden = true

        [imageView, selectionDim, badge, flagBadges, missingIcon, selectionCheck].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        NSLayoutConstraint.activate([
            imageView.topAnchor.constraint(equalTo: contentView.topAnchor),
            imageView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            imageView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            imageView.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            selectionDim.topAnchor.constraint(equalTo: contentView.topAnchor),
            selectionDim.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            selectionDim.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            selectionDim.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            badge.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 6),
            badge.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -6),
            flagBadges.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 6),
            flagBadges.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -6),
            missingIcon.centerXAnchor.constraint(equalTo: contentView.centerXAnchor),
            missingIcon.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            selectionCheck.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 6),
            selectionCheck.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 6),
            selectionCheck.widthAnchor.constraint(equalToConstant: 24),
            selectionCheck.heightAnchor.constraint(equalToConstant: 24),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .image
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Below this tile width (the densest pinch levels) the format and flag badges would cover
    /// the photo, so they're hidden, as in Photos.
    static let compactTileWidth: CGFloat = 70

    override func layoutSubviews() {
        super.layoutSubviews()
        let overlayAlpha: CGFloat = bounds.width < Self.compactTileWidth ? 0 : 1
        badge.alpha = overlayAlpha
        flagBadges.alpha = overlayAlpha
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        ticket?.cancel()
        ticket = nil
        imageView.image = nil
        photoId = nil
        loadedEditGeneration = nil
        loadedPixelSize = 0
    }

    func configure(with photo: PhotoItemDto, pipeline: RenditionPipeline, pixelSize: CGFloat) {
        let isSamePhoto = photoId == photo.id
        photoId = photo.id
        badge.configure(format: photo.format)
        missingIcon.isHidden = !photo.isMissing
        let flags = PhotoFlags(photo: photo)
        flagBadges.configure(flags)
        let parts = [photo.fileName, photo.format.badgeTitle] + flags.accessibilityParts + (photo.isMissing ? ["Missing"] : [])
        accessibilityLabel = parts.joined(separator: ", ")
        // Reconfiguring (flag change) keeps the image that's already showing; committed edits and
        // a bigger grid tile (pinch zoom) re-render it (the old image stays up until the new one
        // is ready).
        let generation = pipeline.editGeneration(for: photo.id)
        if isSamePhoto, imageView.image != nil, loadedEditGeneration == generation, pixelSize <= loadedPixelSize { return }
        guard !photo.isMissing else {
            imageView.image = nil
            return
        }

        let photoId = photo.id
        loadedEditGeneration = generation
        loadedPixelSize = pixelSize
        ticket?.cancel()
        // Cached thumbnails arrive synchronously: show them as is. Fading them in from transparent
        // flashes dark tiles when a pinch swaps in a new grid.
        var isLoading = true
        defer { isLoading = false }
        ticket = pipeline.requestEdited(photo, priority: .visible, maxPixelSize: pixelSize) { [weak self] image in
            guard let self, self.photoId == photoId, let image else { return }
            let isFirst = self.imageView.image == nil
            self.imageView.image = image
            if isFirst, !isLoading, self.window != nil {
                self.imageView.alpha = 0
                UIView.animate(withDuration: 0.15) { self.imageView.alpha = 1 }
            }
        }
    }

    private func updateSelectionAppearance() {
        let selected = isSelectionMode && isSelected
        selectionCheck.isHidden = !isSelectionMode
        selectionCheck.image = UIImage(systemName: selected ? "checkmark.circle.fill" : "circle")
        selectionCheck.preferredSymbolConfiguration = selected
            ? UIImage.SymbolConfiguration(pointSize: 20, weight: .regular).applying(UIImage.SymbolConfiguration(paletteColors: [.white, AppTheme.accentPrimary]))
            : UIImage.SymbolConfiguration(pointSize: 20, weight: .regular)
        selectionCheck.tintColor = .white
        selectionDim.isHidden = !selected
        accessibilityTraits = selected ? [.image, .selected] : .image
    }
}

/// The workflow flags a photo carries, in display order: Select (orange), Completed (green) and
/// Exported (blue; outlined when the edits or caption changed since the export).
struct PhotoFlags: Equatable {
    enum Export: Equatable { case none, current, outdated }
    var isSelect: Bool
    var isCompleted: Bool
    var export: Export

    init(isSelect: Bool = false, isCompleted: Bool = false, export: Export = .none) {
        self.isSelect = isSelect
        self.isCompleted = isCompleted
        self.export = export
    }

    init(photo: PhotoItemDto) {
        isSelect = photo.isFlagged
        isCompleted = photo.isEditCompleted
        if photo.isExportCurrent {
            export = .current
        } else {
            export = photo.exportedUnixSecs == nil ? .none : .outdated
        }
    }

    var isEmpty: Bool { !isSelect && !isCompleted && export == .none }

    /// `(symbol, color)` per visible flag, in display order.
    var marks: [(systemImage: String, color: UIColor)] {
        var marks: [(String, UIColor)] = []
        if isSelect { marks.append(("flag.fill", AppTheme.flagSelect)) }
        if isCompleted { marks.append(("flag.fill", AppTheme.flagCompleted)) }
        switch export {
        case .none: break
        case .current: marks.append(("flag.fill", AppTheme.flagExported))
        case .outdated: marks.append(("flag", AppTheme.flagExported))
        }
        return marks
    }

    var accessibilityParts: [String] {
        var parts: [String] = []
        if isSelect { parts.append("Select") }
        if isCompleted { parts.append("Completed") }
        switch export {
        case .none: break
        case .current: parts.append("Exported")
        case .outdated: parts.append("Changed since export")
        }
        return parts
    }
}

/// Top-right pill of coloured workflow flags on Review thumbnails.
final class FlagBadgesView: UIView {
    private let stack = UIStackView()
    private var icons: [UIImageView] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = UIColor.black.withAlphaComponent(0.55)
        layer.cornerRadius = 11
        layer.cornerCurve = .continuous
        icons = (0..<3).map { _ in
            let icon = UIImageView()
            icon.contentMode = .center
            icon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 10, weight: .bold)
            icon.setContentHuggingPriority(.required, for: .horizontal)
            stack.addArrangedSubview(icon)
            return icon
        }
        stack.axis = .horizontal
        stack.spacing = 4
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            heightAnchor.constraint(equalToConstant: 22),
            widthAnchor.constraint(greaterThanOrEqualToConstant: 22),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
        ])
        isAccessibilityElement = false
        isUserInteractionEnabled = false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func configure(_ flags: PhotoFlags) {
        let marks = flags.marks
        isHidden = marks.isEmpty
        for (index, icon) in icons.enumerated() {
            guard index < marks.count else {
                icon.isHidden = true
                continue
            }
            icon.isHidden = false
            icon.image = UIImage(systemName: marks[index].systemImage)
            icon.tintColor = marks[index].color
        }
    }
}
