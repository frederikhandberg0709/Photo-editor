import UIKit

/// Collapsible Liquid Glass filmstrip showing the project's photos under Review's active filter
/// (All Photos | Selects | Completed) for one-tap jumping. Along the bottom on iPad; on iPhone it takes the
/// header's place, opened from the photo pill.
final class EditFilmstripView: UIView {
    var onSelect: ((PhotoItemDto) -> Void)?
    var onCollapse: (() -> Void)?
    var onFilterChange: ((ReviewFilter) -> Void)?

    private weak var pipeline: RenditionPipeline?
    private let surface = Glass.makeSurface(cornerRadius: AppTheme.Radius.card)
    /// What sits on the glass (faded while the pill morphs into the filmstrip).
    var glassContent: UIView { surface.contentView }

    /// Hides only the glass (contents stay) while a stand-in plays the glass in a morph.
    func setGlassVisible(_ visible: Bool) {
        guard !Glass.prefersOpaqueChrome else { return }
        surface.effect = visible ? UIGlassEffect(style: .regular) : nil
    }
    static let cornerRadius = AppTheme.Radius.card
    private let collapseButton = EditChrome.iconButton(systemImage: "chevron.down", accessibilityLabel: "Hide Filmstrip")
    private let filterButton = UIButton(type: .system)
    private let layout = UICollectionViewFlowLayout()
    private var collectionView: UICollectionView!
    private(set) var photos: [PhotoItemDto] = []
    private var currentPhotoId: String?
    private var openPhotoIds: Set<String> = []
    private var filter: ReviewFilter = .all
    private var counts = ReviewFilter.Counts()
    private var pixelSize: CGFloat = 192

    static let thumbnailSize: CGFloat = 52

    /// iPhone: the strip sits at the top, so its collapse chevron points up.
    var collapsesUpward = false {
        didSet {
            guard collapsesUpward != oldValue else { return }
            EditChrome.setIcon(collapseButton, systemImage: collapsesUpward ? "chevron.up" : "chevron.down")
        }
    }

    init(pipeline: RenditionPipeline) {
        self.pipeline = pipeline
        super.init(frame: .zero)
        NotificationCenter.default.addObserver(self, selector: #selector(editedRenditionDidChange(_:)), name: RenditionPipeline.editedRenditionDidChange, object: pipeline)
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)

        collapseButton.addAction(UIAction { [weak self] _ in self?.onCollapse?() }, for: .primaryActionTriggered)

        var filterConfig = UIButton.Configuration.plain()
        filterConfig.baseForegroundColor = AppTheme.textSecondary
        filterConfig.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: 4, bottom: 4, trailing: 8)
        filterConfig.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = UIFont.monospacedDigitSystemFont(ofSize: 12, weight: .semibold)
            return attrs
        }
        filterButton.configuration = filterConfig
        filterButton.showsMenuAsPrimaryAction = true
        filterButton.translatesAutoresizingMaskIntoConstraints = false

        layout.scrollDirection = .horizontal
        layout.itemSize = CGSize(width: Self.thumbnailSize, height: Self.thumbnailSize)
        layout.minimumLineSpacing = 6
        layout.sectionInset = UIEdgeInsets(top: 0, left: 4, bottom: 0, right: 12)
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: layout)
        collectionView.backgroundColor = .clear
        collectionView.showsHorizontalScrollIndicator = false
        collectionView.dataSource = self
        collectionView.delegate = self
        collectionView.prefetchDataSource = self
        collectionView.register(FilmstripCell.self, forCellWithReuseIdentifier: FilmstripCell.reuseIdentifier)
        collectionView.translatesAutoresizingMaskIntoConstraints = false

        let leading = UIStackView(arrangedSubviews: [collapseButton, filterButton])
        leading.axis = .horizontal
        leading.alignment = .center
        leading.spacing = 0
        leading.translatesAutoresizingMaskIntoConstraints = false
        [leading, collectionView].forEach { surface.contentView.addSubview($0) }

        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            surface.heightAnchor.constraint(equalToConstant: EditChrome.filmstripHeight),
            leading.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: 6),
            leading.centerYAnchor.constraint(equalTo: surface.contentView.centerYAnchor),
            filterButton.widthAnchor.constraint(greaterThanOrEqualToConstant: 44),
            filterButton.heightAnchor.constraint(equalToConstant: 52),
            collectionView.leadingAnchor.constraint(equalTo: leading.trailingAnchor, constant: 2),
            collectionView.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor),
            collectionView.topAnchor.constraint(equalTo: surface.contentView.topAnchor),
            collectionView.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor),
        ])
        updateFilterButton()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        let scale = window?.screen.scale ?? traitCollection.displayScale
        pixelSize = ReviewViewController.bucketedPixelSize(Self.thumbnailSize * scale)
    }

    // MARK: - Data

    func apply(photos newPhotos: [PhotoItemDto], filter: ReviewFilter, counts: ReviewFilter.Counts, currentPhotoId: String?, openPhotoIds: Set<String>) {
        let structureChanged = newPhotos.map(\.id) != photos.map(\.id)
        let currentChanged = currentPhotoId != self.currentPhotoId
        photos = newPhotos
        self.filter = filter
        self.counts = counts
        self.currentPhotoId = currentPhotoId
        self.openPhotoIds = openPhotoIds
        updateFilterButton()
        if structureChanged {
            collectionView.reloadData()
        } else {
            for cell in collectionView.visibleCells {
                guard let cell = cell as? FilmstripCell, let indexPath = collectionView.indexPath(for: cell), photos.indices.contains(indexPath.item) else { continue }
                configure(cell, at: indexPath)
            }
        }
        if structureChanged || currentChanged {
            scrollToCurrent(animated: !structureChanged && window != nil)
        }
    }

    /// Committed edits re-render that photo's thumbnail.
    @objc private func editedRenditionDidChange(_ notification: Notification) {
        guard let photoId = notification.userInfo?[PhotoStore.photoIdUserInfoKey] as? String,
              let index = photos.firstIndex(where: { $0.id == photoId })
        else { return }
        if let updated = notification.userInfo?[RenditionPipeline.photoUserInfoKey] as? PhotoItemDto {
            photos[index] = updated
        }
        guard let cell = collectionView.cellForItem(at: IndexPath(item: index, section: 0)) as? FilmstripCell
        else { return }
        configure(cell, at: IndexPath(item: index, section: 0))
    }

    func scrollToCurrent(animated: Bool) {
        guard let currentPhotoId, let index = photos.firstIndex(where: { $0.id == currentPhotoId }) else { return }
        layoutIfNeeded()
        let indexPath = IndexPath(item: index, section: 0)
        guard let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame else { return }
        // Only scroll when the current photo isn't comfortably visible.
        let visible = collectionView.bounds.insetBy(dx: Self.thumbnailSize, dy: 0)
        if !visible.contains(frame) {
            collectionView.scrollToItem(at: indexPath, at: .centeredHorizontally, animated: animated)
        }
    }

    /// The neighbour of the current photo (`-1` previous, `+1` next) under the filter.
    func neighbour(_ direction: Int) -> PhotoItemDto? {
        guard let currentPhotoId, let index = photos.firstIndex(where: { $0.id == currentPhotoId }) else { return photos.first }
        let target = index + direction
        return photos.indices.contains(target) ? photos[target] : nil
    }

    private func updateFilterButton() {
        let count = filter.count(in: counts)
        var config = filterButton.configuration
        config?.title = count.formatted()
        config?.imagePlacement = .top
        config?.image = UIImage(systemName: filter.filmstripSymbol(filled: true), withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold))
        config?.imagePadding = 4
        config?.baseForegroundColor = filter.tint ?? AppTheme.textSecondary
        filterButton.configuration = config
        filterButton.accessibilityLabel = "Filmstrip filter, \(filter.title), \(count) photos"
        filterButton.menu = UIMenu(children: ReviewFilter.allCases.map { option in
            UIAction(
                title: option.title,
                subtitle: option.count(in: counts).formatted(),
                image: UIImage(systemName: option.filmstripSymbol(filled: false)),
                state: option == filter ? .on : .off
            ) { [weak self] _ in
                self?.onFilterChange?(option)
            }
        })
    }

    private func configure(_ cell: FilmstripCell, at indexPath: IndexPath) {
        let photo = photos[indexPath.item]
        cell.configure(
            with: photo,
            isCurrent: photo.id == currentPhotoId,
            isOpenInTab: openPhotoIds.contains(photo.id),
            pipeline: pipeline,
            pixelSize: pixelSize
        )
    }
}

extension EditFilmstripView: UICollectionViewDataSource, UICollectionViewDelegate, UICollectionViewDataSourcePrefetching {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        photos.count
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: FilmstripCell.reuseIdentifier, for: indexPath) as! FilmstripCell
        configure(cell, at: indexPath)
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: false)
        guard photos.indices.contains(indexPath.item), !photos[indexPath.item].isMissing else { return }
        onSelect?(photos[indexPath.item])
    }

    func collectionView(_ collectionView: UICollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
        pipeline?.prefetch(indexPaths.compactMap { photos.indices.contains($0.item) ? photos[$0.item] : nil }, maxPixelSize: pixelSize)
    }

    func collectionView(_ collectionView: UICollectionView, cancelPrefetchingForItemsAt indexPaths: [IndexPath]) {
        pipeline?.cancelPrefetch(photoIds: indexPaths.compactMap { photos.indices.contains($0.item) ? photos[$0.item].id : nil })
    }
}

private final class FilmstripCell: UICollectionViewCell {
    static let reuseIdentifier = "FilmstripCell"

    private let imageView = UIImageView()
    /// One dot per workflow flag (Select, Completed, Exported), top-right.
    private let flagDots = UIStackView()
    private let openBar = UIView()
    private var ticket: RenditionTicket?
    private var photoId: String?
    private var loadedEditGeneration: Int?

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentView.layer.cornerRadius = AppTheme.Radius.thumbnail
        contentView.layer.cornerCurve = .continuous
        contentView.clipsToBounds = true
        contentView.backgroundColor = AppTheme.canvasBackdrop
        imageView.contentMode = .scaleAspectFill
        imageView.clipsToBounds = true
        imageView.accessibilityIgnoresInvertColors = true
        openBar.backgroundColor = AppTheme.textPrimary
        openBar.layer.cornerRadius = 1.5
        [imageView, flagDots, openBar].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        flagDots.axis = .horizontal
        flagDots.spacing = 2
        for color in [AppTheme.flagSelect, AppTheme.flagCompleted, AppTheme.flagExported] {
            let dot = EditChrome.dot(color: color)
            dot.layer.borderWidth = 1
            dot.layer.borderColor = UIColor.black.withAlphaComponent(0.4).cgColor
            flagDots.addArrangedSubview(dot)
        }
        NSLayoutConstraint.activate([
            imageView.topAnchor.constraint(equalTo: contentView.topAnchor),
            imageView.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            imageView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            imageView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            flagDots.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 5),
            flagDots.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -5),
            openBar.centerXAnchor.constraint(equalTo: contentView.centerXAnchor),
            openBar.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            openBar.widthAnchor.constraint(equalToConstant: 14),
            openBar.heightAnchor.constraint(equalToConstant: 3),
        ])
        isAccessibilityElement = true
        accessibilityTraits = [.button, .image]
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        ticket?.cancel()
        ticket = nil
        imageView.image = nil
        photoId = nil
        loadedEditGeneration = nil
    }

    func configure(with photo: PhotoItemDto, isCurrent: Bool, isOpenInTab: Bool, pipeline: RenditionPipeline?, pixelSize: CGFloat) {
        let flags = PhotoFlags(photo: photo)
        flagDots.arrangedSubviews[0].isHidden = !flags.isSelect
        flagDots.arrangedSubviews[1].isHidden = !flags.isCompleted
        flagDots.arrangedSubviews[2].isHidden = flags.export != .current
        openBar.isHidden = !isOpenInTab || isCurrent
        contentView.layer.borderWidth = isCurrent ? 2 : 0
        contentView.layer.borderColor = AppTheme.accentPrimary.cgColor
        contentView.alpha = photo.isMissing ? 0.4 : 1
        accessibilityLabel = ([photo.fileName] + flags.accessibilityParts + (isOpenInTab ? ["Open in a tab"] : [])).joined(separator: ", ")
        accessibilityTraits = isCurrent ? [.button, .image, .selected] : [.button, .image]

        let generation = pipeline?.editGeneration(for: photo.id)
        guard photoId != photo.id || imageView.image == nil || loadedEditGeneration != generation else { return }
        // Same photo with new edits: keep the old image up until the re-render lands.
        if photoId != photo.id { imageView.image = nil }
        photoId = photo.id
        loadedEditGeneration = generation
        ticket?.cancel()
        guard !photo.isMissing, let pipeline else { return }
        let id = photo.id
        ticket = pipeline.requestEdited(photo, priority: .visible, maxPixelSize: pixelSize) { [weak self] image in
            guard let self, self.photoId == id else { return }
            self.imageView.image = image
        }
    }
}

private extension ReviewFilter {
    func filmstripSymbol(filled: Bool) -> String {
        switch self {
        case .all: return "photo.on.rectangle"
        case .selects: return filled ? "flag.fill" : "flag"
        case .completed: return "flag.pattern.checkered"
        }
    }

    /// The filter's flag colour on the filmstrip button (`nil`: neutral).
    var tint: UIColor? {
        switch self {
        case .all: return nil
        case .selects: return AppTheme.flagSelect
        case .completed: return AppTheme.flagCompleted
        }
    }
}
