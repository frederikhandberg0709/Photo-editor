import UIKit

/// Project card: 16:10 cover, name + ⋯ menu, photo/select counts, relative last-edited time.
final class ProjectCardCell: UICollectionViewCell {
    static let reuseIdentifier = "ProjectCardCell"

    private let coverView = UIImageView()
    private let placeholderIcon = UIImageView(image: UIImage(systemName: "photo.on.rectangle.angled"))
    private let nameLabel = UILabel()
    private let countsLabel = UILabel()
    private let detailLabel = UILabel()
    let moreButton = UIButton(type: .system)

    private(set) var projectId: String?
    private var coverRequests: [Operation] = []

    private static let relativeFormatter: RelativeDateTimeFormatter = {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        return formatter
    }()

    override init(frame: CGRect) {
        super.init(frame: frame)

        contentView.backgroundColor = AppTheme.surfaceElevated
        contentView.layer.cornerRadius = AppTheme.Radius.card
        contentView.layer.cornerCurve = .continuous
        contentView.layer.borderWidth = 1 / max(traitCollection.displayScale, 1)
        contentView.layer.borderColor = AppTheme.borderHairline.cgColor
        contentView.clipsToBounds = true

        coverView.contentMode = .scaleAspectFill
        coverView.clipsToBounds = true
        coverView.backgroundColor = AppTheme.canvasBackdrop
        coverView.accessibilityIgnoresInvertColors = true

        placeholderIcon.tintColor = AppTheme.textMuted
        placeholderIcon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 28, weight: .light)
        placeholderIcon.contentMode = .center

        nameLabel.font = AppTheme.Font.sectionTitle
        nameLabel.adjustsFontForContentSizeCategory = true
        nameLabel.textColor = AppTheme.textPrimary
        nameLabel.lineBreakMode = .byTruncatingTail

        countsLabel.font = AppTheme.Font.readout
        countsLabel.adjustsFontForContentSizeCategory = true
        countsLabel.textColor = AppTheme.textSecondary

        detailLabel.font = AppTheme.Font.readout
        detailLabel.adjustsFontForContentSizeCategory = true
        detailLabel.textColor = AppTheme.textMuted

        var moreConfig = UIButton.Configuration.plain()
        moreConfig.image = UIImage(systemName: "ellipsis.circle")
        moreConfig.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 18, weight: .medium)
        moreConfig.baseForegroundColor = AppTheme.textSecondary
        moreButton.configuration = moreConfig
        moreButton.showsMenuAsPrimaryAction = true
        moreButton.accessibilityLabel = "Project actions"

        [coverView, placeholderIcon, nameLabel, countsLabel, detailLabel, moreButton].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        moreButton.setContentHuggingPriority(.required, for: .horizontal)
        moreButton.setContentCompressionResistancePriority(.required, for: .horizontal)

        NSLayoutConstraint.activate([
            coverView.topAnchor.constraint(equalTo: contentView.topAnchor),
            coverView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            coverView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            coverView.heightAnchor.constraint(equalTo: coverView.widthAnchor, multiplier: 10.0 / 16.0),

            placeholderIcon.centerXAnchor.constraint(equalTo: coverView.centerXAnchor),
            placeholderIcon.centerYAnchor.constraint(equalTo: coverView.centerYAnchor),

            nameLabel.topAnchor.constraint(equalTo: coverView.bottomAnchor, constant: AppTheme.Spacing.m),
            nameLabel.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            nameLabel.trailingAnchor.constraint(lessThanOrEqualTo: moreButton.leadingAnchor, constant: -AppTheme.Spacing.xs),

            moreButton.centerYAnchor.constraint(equalTo: nameLabel.centerYAnchor),
            moreButton.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -AppTheme.Spacing.xs),
            moreButton.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            moreButton.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),

            countsLabel.topAnchor.constraint(equalTo: nameLabel.bottomAnchor, constant: AppTheme.Spacing.xs),
            countsLabel.leadingAnchor.constraint(equalTo: nameLabel.leadingAnchor),
            countsLabel.trailingAnchor.constraint(lessThanOrEqualTo: contentView.trailingAnchor, constant: -AppTheme.Spacing.l),

            detailLabel.topAnchor.constraint(equalTo: countsLabel.bottomAnchor, constant: 2),
            detailLabel.leadingAnchor.constraint(equalTo: nameLabel.leadingAnchor),
            detailLabel.trailingAnchor.constraint(lessThanOrEqualTo: contentView.trailingAnchor, constant: -AppTheme.Spacing.l),
            detailLabel.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -AppTheme.Spacing.l),
        ])

        isAccessibilityElement = true
        accessibilityTraits = .button
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: ProjectCardCell, _) in
            cell.contentView.layer.borderColor = AppTheme.borderHairline.resolvedColor(with: cell.traitCollection).cgColor
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        coverRequests.forEach { $0.cancel() }
        coverRequests.removeAll()
        coverView.image = nil
        placeholderIcon.isHidden = false
        projectId = nil
    }


    func configure(with project: ProjectSummaryDto, activeImport: ImportCoordinator.Job?, store: PhotoStore, menu: UIMenu) {
        let changedProject = projectId != project.id
        projectId = project.id
        nameLabel.text = project.name
        moreButton.menu = menu

        let photos = "\(project.photoCount.formatted()) \(project.photoCount == 1 ? "photo" : "photos")"
        let counts = NSMutableAttributedString(string: photos)
        if project.selectCount > 0 {
            counts.append(NSAttributedString(string: "  ·  "))
            counts.append(NSAttributedString(string: "● ", attributes: [.foregroundColor: AppTheme.flagSelect]))
            counts.append(NSAttributedString(string: "\(project.selectCount.formatted()) \(project.selectCount == 1 ? "select" : "selects")"))
        }
        countsLabel.attributedText = counts

        let edited = Date(timeIntervalSince1970: TimeInterval(project.lastEditedUnixSecs))
        if let job = activeImport {
            detailLabel.textColor = AppTheme.accentPrimary
            detailLabel.text = job.progressText
        } else {
            detailLabel.textColor = AppTheme.textMuted
            detailLabel.text = "Edited \(Self.relativeFormatter.localizedString(for: edited, relativeTo: Date()))"
        }

        accessibilityLabel = project.name
        accessibilityValue = "\(countsLabel.text ?? ""), \(detailLabel.text ?? "")"

        if changedProject {
            coverView.image = nil
            placeholderIcon.isHidden = false
        }
        // Always re-resolve: the cover may change after an import. Cached images return
        // synchronously from `ImageLoader`, so reconfiguring never flashes.
        loadCover(projectId: project.id, store: store)
    }

    private func loadCover(projectId: String, store: PhotoStore) {
        coverRequests.forEach { $0.cancel() }
        coverRequests.removeAll()
        let pixelWidth = max(bounds.width, 320) * (window?.screen.scale ?? max(traitCollection.displayScale, 1))
        var showedHighRes = false
        // Fast small thumbnail first (only when nothing is shown yet), then the sharp proxy tier
        // sized for the full-width card.
        let tiers: [ImageTierDto] = coverView.image == nil ? [.thumbnail, .proxy] : [.proxy]
        for tier in tiers {
            let isHighRes = tier == .proxy
            let request = store.runThumbnail({ try $0.getOrGenerateProjectCoverRendition(projectId: projectId, tier: tier) }) { [weak self] result in
                guard let self, self.projectId == projectId else { return }
                guard case .success(let info?) = result, let path = info.diskPath else {
                    if case .success(nil) = result {
                        self.coverView.image = nil
                        self.placeholderIcon.isHidden = false
                    }
                    return
                }
                let imageRequest = ImageLoader.shared.load(url: URL(fileURLWithPath: path), maxPixelSize: pixelWidth) { [weak self] image in
                    guard let self, self.projectId == projectId, let image else { return }
                    if !isHighRes && showedHighRes { return }
                    if isHighRes { showedHighRes = true }
                    let isFirstImage = self.coverView.image == nil
                    self.coverView.image = image
                    self.placeholderIcon.isHidden = true
                    if isFirstImage {
                        self.coverView.alpha = 0
                        UIView.animate(withDuration: 0.15) { self.coverView.alpha = 1 }
                    }
                }
                if let imageRequest { self.coverRequests.append(imageRequest) }
            }
            if let request { coverRequests.append(request) }
        }
    }
}
