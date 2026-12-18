import UIKit

/// Project home: imported photos grid, counts, and the Import entry point.
///
/// Milestone 2 keeps this intentionally lightweight (thumbnails come straight from `photo-core`'s
/// cached thumbnail tier). Milestone 3 replaces the grid with the prefetching Review grid, the
/// All/Selects filter, and the full-screen focus loupe.
final class ProjectViewController: UIViewController {
    private enum Section { case main }

    private let store: PhotoStore
    private var project: ProjectSummaryDto
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, String>!
    private var photos: [String: PhotoItemDto] = [:]
    private let statusCapsule = StatusCapsuleView()
    private var countsText = ""
    private var emptyState: UIView?
    private var messageResetWork: DispatchWorkItem?

    init(store: PhotoStore, project: ProjectSummaryDto) {
        self.store = store
        self.project = project
        super.init(nibName: nil, bundle: nil)
        title = project.name
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.surfaceBase
        navigationItem.largeTitleDisplayMode = .always
        navigationItem.rightBarButtonItem = Glass.prominentBarItem(
            title: "Import",
            image: UIImage(systemName: "square.and.arrow.down"),
            primaryAction: UIAction(title: "Import", image: UIImage(systemName: "square.and.arrow.down")) { [weak self] _ in self?.presentImport() }
        )
        configureCollectionView()
        configureChrome()

        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(importJobsChanged), name: ImportCoordinator.jobsDidChange, object: nil)
        center.addObserver(self, selector: #selector(importJobFinished(_:)), name: ImportCoordinator.jobDidFinish, object: nil)
        center.addObserver(self, selector: #selector(reload), name: PhotoStore.projectsDidChange, object: store)
        reload()
        importJobsChanged()
    }

    // MARK: - Setup

    private func configureCollectionView() {
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: makeLayout())
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.alwaysBounceVertical = true
        collectionView.register(PhotoThumbnailCell.self, forCellWithReuseIdentifier: PhotoThumbnailCell.reuseIdentifier)
        collectionView.register(
            FooterLabelView.self,
            forSupplementaryViewOfKind: UICollectionView.elementKindSectionHeader,
            withReuseIdentifier: FooterLabelView.reuseIdentifier
        )
        view.addSubview(collectionView)

        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { [weak self] collectionView, indexPath, photoId in
            let cell = collectionView.dequeueReusableCell(withReuseIdentifier: PhotoThumbnailCell.reuseIdentifier, for: indexPath) as! PhotoThumbnailCell
            if let self, let photo = self.photos[photoId] {
                cell.configure(with: photo, store: self.store)
            }
            return cell
        }
        dataSource.supplementaryViewProvider = { [weak self] collectionView, kind, indexPath in
            let header = collectionView.dequeueReusableSupplementaryView(ofKind: kind, withReuseIdentifier: FooterLabelView.reuseIdentifier, for: indexPath) as! FooterLabelView
            header.label.text = self?.countsText
            header.label.textColor = AppTheme.textSecondary
            return header
        }
    }

    private func makeLayout() -> UICollectionViewCompositionalLayout {
        UICollectionViewCompositionalLayout { _, environment in
            let width = environment.container.effectiveContentSize.width
            let spacing: CGFloat = 2
            let columns = max(3, Int(width / 150))
            let item = NSCollectionLayoutItem(layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1.0 / CGFloat(columns)), heightDimension: .fractionalWidth(1.0 / CGFloat(columns))))
            let group = NSCollectionLayoutGroup.horizontal(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .fractionalWidth(1.0 / CGFloat(columns))),
                repeatingSubitem: item,
                count: columns
            )
            group.interItemSpacing = .fixed(spacing)
            let section = NSCollectionLayoutSection(group: group)
            section.interGroupSpacing = spacing
            section.contentInsets = NSDirectionalEdgeInsets(top: AppTheme.Spacing.s, leading: 0, bottom: 96, trailing: 0)
            let header = NSCollectionLayoutBoundarySupplementaryItem(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(28)),
                elementKind: UICollectionView.elementKindSectionHeader,
                alignment: .top
            )
            section.boundarySupplementaryItems = [header]
            return section
        }
    }

    private func configureChrome() {
        statusCapsule.translatesAutoresizingMaskIntoConstraints = false
        statusCapsule.onCancel = { [weak self] in
            guard let self, let job = self.store.imports.activeJob(forProject: self.project.id) else { return }
            self.store.imports.cancel(jobId: job.id)
        }
        view.addSubview(statusCapsule)
        NSLayoutConstraint.activate([
            statusCapsule.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statusCapsule.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.leadingAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.leadingAnchor, constant: AppTheme.Spacing.l),
            statusCapsule.trailingAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.widthAnchor.constraint(lessThanOrEqualToConstant: 460),
        ])
    }

    // MARK: - Data

    @objc private func reload() {
        if let updated = store.project(id: project.id) {
            project = updated
            title = updated.name
        }
        let list = (try? store.listPhotos()) ?? []
        let previous = photos
        photos = Dictionary(uniqueKeysWithValues: list.map { ($0.id, $0) })

        let counts = store.catalogCounts()
        let total = counts?.total ?? UInt32(list.count)
        var text = "\(total.formatted()) \(total == 1 ? "photo" : "photos")"
        if let selects = counts?.selects, selects > 0 { text += "  ·  \(selects.formatted()) selects" }
        if let missing = counts?.missing, missing > 0 { text += "  ·  \(missing.formatted()) missing" }
        countsText = list.isEmpty ? "" : text

        var snapshot = NSDiffableDataSourceSnapshot<Section, String>()
        snapshot.appendSections([.main])
        snapshot.appendItems(list.map(\.id))
        snapshot.reconfigureItems(list.filter { previous[$0.id] != nil && previous[$0.id] != $0 }.map(\.id))
        dataSource.apply(snapshot, animatingDifferences: false)
        // Refresh the counts header in place.
        if let header = collectionView.supplementaryView(forElementKind: UICollectionView.elementKindSectionHeader, at: IndexPath(item: 0, section: 0)) as? FooterLabelView {
            header.label.text = countsText
        }
        updateEmptyState(isEmpty: list.isEmpty)
    }

    private func updateEmptyState(isEmpty: Bool) {
        if isEmpty, emptyState == nil {
            let button = Glass.makeButton(title: "Import Photos", systemImage: "square.and.arrow.down", prominent: true)
            button.addAction(UIAction { [weak self] _ in self?.presentImport() }, for: .primaryActionTriggered)
            let empty = EmptyStateView(
                systemImage: "sdcard",
                title: "No photos yet",
                message: "Connect a USB-C card reader or drive, or choose photos from Files or your Photos library. Originals are copied into the project and never modified.",
                action: button
            )
            collectionView.backgroundView = empty
            emptyState = empty
        } else if !isEmpty, emptyState != nil {
            collectionView.backgroundView = nil
            emptyState = nil
        }
    }

    // MARK: - Import

    private func presentImport() {
        let importController = ImportViewController(store: store, projectId: project.id, projectName: project.name)
        let navigation = UINavigationController(rootViewController: importController)
        navigation.modalPresentationStyle = .fullScreen
        present(navigation, animated: true)
    }

    @objc private func importJobsChanged() {
        guard let job = store.imports.activeJob(forProject: project.id) else {
            if case .progress = statusCapsule.state { statusCapsule.apply(.hidden) }
            return
        }
        messageResetWork?.cancel()
        statusCapsule.apply(.progress(job.progressText, fraction: job.fraction, cancellable: true))
    }

    @objc private func importJobFinished(_ notification: Notification) {
        guard let job = notification.userInfo?[ImportCoordinator.jobUserInfoKey] as? ImportCoordinator.Job,
              job.projectId == project.id
        else { return }
        reload()
        statusCapsule.apply(.message(job.resultText, isError: job.failed > 0))
        messageResetWork?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.statusCapsule.apply(.hidden) }
        messageResetWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 4, execute: work)
    }
}

/// Square photo thumbnail backed by `photo-core`'s cached thumbnail tier.
final class PhotoThumbnailCell: UICollectionViewCell {
    static let reuseIdentifier = "PhotoThumbnailCell"

    private let imageView = UIImageView()
    private let badge = FormatBadgeView()
    private let flagDot = UIView()
    private let missingIcon = UIImageView(image: UIImage(systemName: "exclamationmark.triangle.fill"))
    private var photoId: String?
    private var thumbnailRequest: Operation?
    private var imageRequest: Operation?

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentView.backgroundColor = AppTheme.canvasBackdrop
        contentView.clipsToBounds = true
        imageView.contentMode = .scaleAspectFill
        imageView.clipsToBounds = true
        imageView.accessibilityIgnoresInvertColors = true
        flagDot.backgroundColor = AppTheme.flagSelect
        flagDot.layer.cornerRadius = 4
        missingIcon.tintColor = AppTheme.flagSelect
        missingIcon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)

        [imageView, badge, flagDot, missingIcon].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        NSLayoutConstraint.activate([
            imageView.topAnchor.constraint(equalTo: contentView.topAnchor),
            imageView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            imageView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            imageView.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            badge.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 6),
            badge.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -6),
            flagDot.widthAnchor.constraint(equalToConstant: 8),
            flagDot.heightAnchor.constraint(equalToConstant: 8),
            flagDot.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 8),
            flagDot.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -8),
            missingIcon.centerXAnchor.constraint(equalTo: contentView.centerXAnchor),
            missingIcon.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .image
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        thumbnailRequest?.cancel()
        imageRequest?.cancel()
        imageView.image = nil
        photoId = nil
    }

    func configure(with photo: PhotoItemDto, store: PhotoStore) {
        photoId = photo.id
        badge.configure(format: photo.format)
        flagDot.isHidden = !photo.isFlagged
        missingIcon.isHidden = !photo.isMissing
        accessibilityLabel = [photo.fileName, photo.format.badgeTitle, photo.isFlagged ? "Select" : nil, photo.isMissing ? "Missing" : nil]
            .compactMap { $0 }
            .joined(separator: ", ")
        guard !photo.isMissing else { return }

        let photoId = photo.id
        let pixelSize = max(bounds.width, 120) * (window?.screen.scale ?? UIScreen.main.scale)
        thumbnailRequest = store.runThumbnail({ try $0.getOrGenerateRenditionInfo(photoId: photoId, tier: .thumbnail) }) { [weak self] result in
            guard let self, self.photoId == photoId, case .success(let info) = result, let path = info.diskPath else { return }
            self.imageRequest = ImageLoader.shared.load(url: URL(fileURLWithPath: path), maxPixelSize: pixelSize) { [weak self] image in
                guard let self, self.photoId == photoId else { return }
                self.imageView.image = image
            }
        }
    }
}
