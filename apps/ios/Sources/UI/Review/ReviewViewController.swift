import UIKit

/// Review: the project's culling grid.
///
/// - Prefetching thumbnail grid fed by `photo-core`'s prioritized decode queue (`RenditionPipeline`).
/// - Floating Liquid Glass **All Photos | Selects** filter with live counts.
/// - Tap opens the full-screen focus loupe (`PhotoViewerViewController`); returning restores the
///   exact grid position.
/// - The last-viewed photo is persisted in `photo-core`, so Review and Edit share one selection
///   and reopening the project scrolls back to it.
/// - **Export** saves straight to the Photos library: the Selects, all photos, or photos picked in
///   selection mode, with the remembered newsroom preset. Thumbnails badge edited, exported and
///   changed-since-export photos.
final class ReviewViewController: UIViewController {
    private enum Section { case main }

    private let store: PhotoStore
    private var project: ProjectSummaryDto
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, String>!
    private var photos: [String: PhotoItemDto] = [:]
    private var orderedIds: [String] = []
    private var filter: ReviewFilter = .all
    private let filterBar = ReviewFilterBar()
    private let statusCapsule = StatusCapsuleView()
    private var emptyState: UIView?
    private var emptyStateFilter: ReviewFilter?
    private var messageResetWork: DispatchWorkItem?
    private var lastViewedPersistWork: DispatchWorkItem?
    private var pendingPhotoIds: [String] = []
    private var uncommittedPendingCount = 0
    /// Long edge (pixels) thumbnails are decoded at; bucketed so prefetch and cells share cache keys.
    private var thumbnailPixelSize: CGFloat = 256
    /// Index into `ReviewGridZoom.columnLevels` (pinch to change, remembered across launches).
    private var gridZoomLevel = ReviewGridZoom.savedLevel
    /// Column counts the layout last offered for the current width, sparsest first.
    private var gridColumnLevels: [Int] = []
    private var gridPinch: GridPinch?

    /// A pinch in progress: the photo under the fingers and where within it they landed.
    private struct GridPinch {
        let anchorId: String
        let anchorUnit: CGPoint
        let startColumns: Int
        var location: CGPoint
        var scale: CGFloat = 1
    }

    /// The photo last inspected (loupe or Edit); the grid scrolls back to it.
    private(set) var currentPhotoId: String?
    private weak var presentedViewer: PhotoViewerViewController?
    private var needsReloadAfterViewer = false
    private var isApplyingLocalChange = false
    private var didRestoreInitialPosition = false

    // Export & selection mode
    private(set) var isSelecting = false
    private lazy var importItem = Glass.prominentBarItem(
        title: "Import",
        image: UIImage(systemName: "square.and.arrow.down"),
        primaryAction: UIAction(title: "Import", image: UIImage(systemName: "square.and.arrow.down")) { [weak self] _ in self?.presentImport() }
    )
    private lazy var exportItem: UIBarButtonItem = {
        let item = UIBarButtonItem(title: "Export", image: UIImage(systemName: "square.and.arrow.up"), menu: makeExportMenu())
        item.accessibilityLabel = "Export to Photos"
        return item
    }()
    private lazy var cancelSelectionItem = UIBarButtonItem(systemItem: .cancel, primaryAction: UIAction { [weak self] _ in
        self?.setSelecting(false)
    })
    private lazy var selectAllItem = UIBarButtonItem(title: "Select All", primaryAction: UIAction(title: "Select All") { [weak self] _ in
        self?.toggleSelectAll()
    })
    private let exportSelectionButton = Glass.makeButton(title: "Export", systemImage: "square.and.arrow.up", prominent: true)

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
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.rightBarButtonItems = [importItem, exportItem]
        // Room for the floating filter bar; the grid scrolls underneath the glass.
        additionalSafeAreaInsets.top = ReviewFilterBar.height + AppTheme.Spacing.s * 2
        currentPhotoId = store.lastViewedPhotoId()

        configureCollectionView()
        configureChrome()
        configureFilterSwipes()
        configureGridPinch()

        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(importJobsChanged), name: ImportCoordinator.jobsDidChange, object: nil)
        center.addObserver(self, selector: #selector(importJobFinished(_:)), name: ImportCoordinator.jobDidFinish, object: nil)
        center.addObserver(self, selector: #selector(storeDidChange), name: PhotoStore.projectsDidChange, object: store)
        center.addObserver(self, selector: #selector(filterDidChangeElsewhere(_:)), name: ReviewFilter.didChangeNotification, object: nil)
        center.addObserver(self, selector: #selector(exportJobsChanged(_:)), name: ExportCoordinator.jobsDidChange, object: nil)
        center.addObserver(self, selector: #selector(editedRenditionDidChange(_:)), name: RenditionPipeline.editedRenditionDidChange, object: store.renditions)
        reload()
        importJobsChanged()
    }

    override func viewIsAppearing(_ animated: Bool) {
        super.viewIsAppearing(animated)
        updateContentPopGesture()
        if !didRestoreInitialPosition {
            didRestoreInitialPosition = true
            collectionView.layoutIfNeeded()
            if let id = currentPhotoId { scrollToPhoto(id, animated: false) }
        } else if presentedViewer == nil, let id = store.lastViewedPhotoId(), id != currentPhotoId {
            // Back from Edit: follow the photo that was being edited.
            setCurrentPhoto(id, persist: false)
            scrollToPhoto(id, animated: false)
        }
    }

    // MARK: - Setup

    private func configureCollectionView() {
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: makeLayout())
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.alwaysBounceVertical = true
        collectionView.delegate = self
        collectionView.prefetchDataSource = self
        collectionView.register(ReviewThumbnailCell.self, forCellWithReuseIdentifier: ReviewThumbnailCell.reuseIdentifier)
        view.addSubview(collectionView)

        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { [weak self] collectionView, indexPath, photoId in
            let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ReviewThumbnailCell.reuseIdentifier, for: indexPath) as! ReviewThumbnailCell
            if let self, let photo = self.photos[photoId] {
                cell.configure(with: photo, pipeline: self.store.renditions, pixelSize: self.thumbnailPixelSize)
                cell.isSelectionMode = self.isSelecting
            }
            return cell
        }
    }

    private func makeLayout() -> UICollectionViewCompositionalLayout {
        UICollectionViewCompositionalLayout { [weak self] _, environment in
            let width = environment.container.effectiveContentSize.width
            let spacing: CGFloat = 2
            let levels = ReviewGridZoom.columnLevels(forWidth: width)
            let level = ReviewGridZoom.clamp(self?.gridZoomLevel ?? ReviewGridZoom.defaultLevel, levels: levels)
            let columns = levels[level]
            let fraction = 1.0 / CGFloat(columns)
            if let self {
                self.gridColumnLevels = levels
                let itemPixels = width * fraction * environment.traitCollection.displayScale
                self.thumbnailPixelSize = Self.bucketedPixelSize(itemPixels)
            }
            let item = NSCollectionLayoutItem(layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(fraction), heightDimension: .fractionalWidth(fraction)))
            let group = NSCollectionLayoutGroup.horizontal(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .fractionalWidth(fraction)),
                repeatingSubitem: item,
                count: columns
            )
            group.interItemSpacing = .fixed(spacing)
            let section = NSCollectionLayoutSection(group: group)
            section.interGroupSpacing = spacing
            section.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 0, bottom: 96, trailing: 0)
            return section
        }
    }

    /// Rounds up to 64 px steps (max: photo-core's thumbnail tier) so cache keys stay stable.
    static func bucketedPixelSize(_ pixels: CGFloat) -> CGFloat {
        let bucket = (max(pixels, 64) / 64).rounded(.up) * 64
        return min(bucket, PhotoStore.minimumThumbnailLongEdgePxCG)
    }

    private func configureChrome() {
        filterBar.translatesAutoresizingMaskIntoConstraints = false
        filterBar.filter = filter
        filterBar.onChange = { [weak self] filter in
            self?.selectFilter(filter)
        }
        view.addSubview(filterBar)

        statusCapsule.translatesAutoresizingMaskIntoConstraints = false
        statusCapsule.onCancel = { [weak self] in
            guard let self else { return }
            if let export = self.store.exports.activeJob(forProject: self.project.id) {
                self.store.exports.cancel(jobId: export.id)
            } else if let job = self.store.imports.activeJob(forProject: self.project.id) {
                self.store.imports.cancel(jobId: job.id)
            }
        }
        view.addSubview(statusCapsule)

        exportSelectionButton.translatesAutoresizingMaskIntoConstraints = false
        exportSelectionButton.alpha = 0
        exportSelectionButton.isHidden = true
        exportSelectionButton.addAction(UIAction { [weak self] _ in self?.exportSelection() }, for: .primaryActionTriggered)
        view.addSubview(exportSelectionButton)

        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            filterBar.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            filterBar.bottomAnchor.constraint(equalTo: safe.topAnchor, constant: -AppTheme.Spacing.s),
            filterBar.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            filterBar.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            filterBar.widthAnchor.constraint(lessThanOrEqualToConstant: 480),
            {
                // As wide as the screen allows (up to the cap) so all three segments fit their counts.
                let fill = filterBar.widthAnchor.constraint(equalTo: safe.widthAnchor, constant: -2 * AppTheme.Spacing.l)
                fill.priority = .defaultHigh
                return fill
            }(),

            statusCapsule.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statusCapsule.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            statusCapsule.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.widthAnchor.constraint(lessThanOrEqualToConstant: 460),

            exportSelectionButton.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            exportSelectionButton.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.l),
            exportSelectionButton.heightAnchor.constraint(greaterThanOrEqualToConstant: 50),
        ])
    }

    // MARK: - Data

    @objc private func storeDidChange() {
        guard !isApplyingLocalChange else { return }
        reload()
    }

    private func reload(animated: Bool = false, keepingPositionOf anchor: (id: String, offset: CGFloat)? = nil) {
        if let updated = store.project(id: project.id) {
            project = updated
            if !isSelecting { title = updated.name }
        }
        let allPending = store.imports.pendingPhotos(forProject: project.id)
        pendingPhotoIds = allPending.map(\.id)
        // Don't reshuffle the grid underneath the loupe; flag changes are patched in place and
        // the list is refreshed once it closes.
        if presentedViewer != nil {
            needsReloadAfterViewer = true
            uncommittedPendingCount = uncommitted(allPending, catalogIds: nil).count
            updateCounts()
            return
        }

        let catalog = (try? store.listPhotos(filter: filter.dto)) ?? []
        // Photos still being copied appear immediately in All Photos; they're committed when the job finishes.
        let pending = uncommitted(allPending, catalogIds: filter == .all ? Set(catalog.map(\.id)) : nil)
        uncommittedPendingCount = pending.count
        let list = catalog + (filter == .all ? pending : [])
        let previous = photos
        photos = Dictionary(list.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        orderedIds = list.map(\.id)
        updateCounts()

        var snapshot = NSDiffableDataSourceSnapshot<Section, String>()
        snapshot.appendSections([.main])
        snapshot.appendItems(orderedIds)
        snapshot.reconfigureItems(list.filter { previous[$0.id] != nil && previous[$0.id] != $0 }.map(\.id))
        dataSource.apply(snapshot, animatingDifferences: animated && view.window != nil)
        updateEmptyState()
        if isSelecting { updateSelectionUI() }

        if let anchor {
            restore(anchor: anchor)
        }
    }

    /// Pending import photos not yet committed to the catalog (`catalogIds`: all catalog IDs if known).
    private func uncommitted(_ pending: [PhotoItemDto], catalogIds: Set<String>?) -> [PhotoItemDto] {
        guard !pending.isEmpty else { return [] }
        let ids = catalogIds ?? Set(((try? store.listPhotos(filter: .all)) ?? []).map(\.id))
        return pending.filter { !ids.contains($0.id) }
    }

    private func updateCounts() {
        filterBar.setCounts(ReviewFilter.Counts(
            store.catalogCounts(),
            fallbackTotal: UInt32(photos.count),
            extraAll: UInt32(uncommittedPendingCount)
        ))
    }

    private func updateEmptyState() {
        let isEmpty = orderedIds.isEmpty
        guard !isEmpty else {
            if emptyStateFilter != filter {
                emptyStateFilter = filter
                let empty: UIView
                switch filter {
                case .all:
                    empty = makeImportEmptyState()
                case .selects:
                    empty = EmptyStateView(
                        systemImage: "flag",
                        title: "No selects yet",
                        message: "Flag the keepers while reviewing: tap Flag in the full-screen view, press F, or long-press a thumbnail."
                    )
                case .completed:
                    empty = EmptyStateView(
                        systemImage: "flag.pattern.checkered",
                        title: "Nothing completed yet",
                        message: "Mark a photo Completed when its edit is finished: use the checkered flag in Edit, or long-press a thumbnail."
                    )
                }
                collectionView.backgroundView = empty
                emptyState = empty
            }
            return
        }
        if emptyState != nil {
            collectionView.backgroundView = nil
            emptyState = nil
            emptyStateFilter = nil
        }
    }

    private func makeImportEmptyState() -> UIView {
        let button = Glass.makeButton(title: "Import Photos", systemImage: "square.and.arrow.down", prominent: true)
        button.addAction(UIAction { [weak self] _ in self?.presentImport() }, for: .primaryActionTriggered)
        return EmptyStateView(
            systemImage: "sdcard",
            title: "No photos yet",
            message: "Connect a USB-C card reader or drive, or choose photos from Files or your Photos library. Originals are copied into the project and never modified.",
            action: button
        )
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        // Hand the full-width back swipe back to whatever is pushed next (or the Projects list).
        navigationController?.interactiveContentPopGestureRecognizer?.isEnabled = true
    }

    // MARK: - Filter

    /// The Edit filmstrip changed the shared filter; follow it.
    @objc private func filterDidChangeElsewhere(_ notification: Notification) {
        guard notification.object as AnyObject? !== self,
              let newFilter = notification.userInfo?[ReviewFilter.userInfoKey] as? ReviewFilter
        else { return }
        setFilter(newFilter)
    }

    /// The user picked `newFilter` here (segment tap or swipe): apply it and tell Edit.
    private func selectFilter(_ newFilter: ReviewFilter) {
        guard newFilter != filter else { return }
        setFilter(newFilter)
        NotificationCenter.default.post(name: ReviewFilter.didChangeNotification, object: self, userInfo: [ReviewFilter.userInfoKey: newFilter])
    }

    /// Left and right swipes on the grid step through the filter segments, like paging.
    private func configureFilterSwipes() {
        for direction: UISwipeGestureRecognizer.Direction in [.left, .right] {
            let swipe = UISwipeGestureRecognizer(target: self, action: #selector(handleFilterSwipe(_:)))
            swipe.direction = direction
            swipe.delegate = self
            collectionView.addGestureRecognizer(swipe)
        }
    }

    // MARK: - Pinch to zoom the grid

    /// Pinch out for bigger thumbnails, in for more, like Photos: the grid follows the fingers,
    /// then settles on the nearest column count with the photo under the fingers kept in place.
    private func configureGridPinch() {
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(handleGridPinch(_:)))
        collectionView.addGestureRecognizer(pinch)
    }

    @objc private func handleGridPinch(_ pinch: UIPinchGestureRecognizer) {
        switch pinch.state {
        case .began: beginGridPinch(pinch)
        case .changed: updateGridPinch(pinch)
        case .ended: endGridPinch(velocity: pinch.velocity)
        case .cancelled, .failed: endGridPinch(velocity: 0, cancelled: true)
        default: break
        }
    }

    private func beginGridPinch(_ pinch: UIPinchGestureRecognizer) {
        guard gridPinch == nil, !isSelecting, presentedViewer == nil, !gridColumnLevels.isEmpty else { return }
        let point = pinch.location(in: collectionView)
        let indexPath = collectionView.indexPathForItem(at: point) ?? collectionView.indexPathsForVisibleItems.min { a, b in
            let ca = collectionView.layoutAttributesForItem(at: a)?.center ?? .zero
            let cb = collectionView.layoutAttributesForItem(at: b)?.center ?? .zero
            return hypot(ca.x - point.x, ca.y - point.y) < hypot(cb.x - point.x, cb.y - point.y)
        }
        guard let indexPath,
              let id = dataSource.itemIdentifier(for: indexPath),
              let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame,
              frame.width > 0
        else { return }
        let level = ReviewGridZoom.clamp(gridZoomLevel, levels: gridColumnLevels)
        gridPinch = GridPinch(
            anchorId: id,
            anchorUnit: CGPoint(x: (point.x - frame.minX) / frame.width, y: (point.y - frame.minY) / frame.height),
            startColumns: gridColumnLevels[level],
            location: pinch.location(in: view)
        )
        // Two fingers would also scroll; hold the grid still while it zooms.
        collectionView.isScrollEnabled = false
    }

    private func updateGridPinch(_ pinch: UIPinchGestureRecognizer) {
        guard var state = gridPinch, let sparsest = gridColumnLevels.first, let densest = gridColumnLevels.last else { return }
        // Follow the fingers between the sparsest and densest grids, with a rubber band past them.
        let maxScale = CGFloat(state.startColumns) / CGFloat(sparsest)
        let minScale = CGFloat(state.startColumns) / CGFloat(densest)
        state.scale = ReviewGridZoom.rubberBand(pinch.scale, min: minScale, max: maxScale)
        if pinch.numberOfTouches >= 2 { state.location = pinch.location(in: view) }
        gridPinch = state
        collectionView.transform = gridPinchTransform(scale: state.scale, anchor: state)
    }

    private func endGridPinch(velocity: CGFloat, cancelled: Bool = false) {
        guard let state = gridPinch else { return }
        gridPinch = nil
        let levels = gridColumnLevels
        let current = ReviewGridZoom.clamp(gridZoomLevel, levels: levels)
        var target = cancelled ? current : ReviewGridZoom.nearestLevel(
            toColumns: CGFloat(state.startColumns) / state.scale,
            levels: levels
        )
        // A quick flick goes one step even if the fingers barely moved.
        if !cancelled, target == current, abs(velocity) > 0.8 {
            target = ReviewGridZoom.clamp(current + (velocity > 0 ? -1 : 1), levels: levels)
        }

        let changed = target != current
        if changed {
            gridZoomLevel = target
            ReviewGridZoom.savedLevel = target
            UISelectionFeedbackGenerator().selectionChanged()
        }
        UIView.animate(withDuration: 0.45, delay: 0, usingSpringWithDamping: 0.88, initialSpringVelocity: 0, options: [.allowUserInteraction, .beginFromCurrentState]) {
            if changed {
                self.collectionView.collectionViewLayout.invalidateLayout()
                self.collectionView.layoutIfNeeded()
                self.keepGridAnchor(state)
            }
            self.collectionView.transform = .identity
        } completion: { _ in
            self.collectionView.isScrollEnabled = true
            guard changed else { return }
            // Bigger tiles need sharper thumbnails; reconfigure asks for the new size.
            var snapshot = self.dataSource.snapshot()
            let visible = self.collectionView.indexPathsForVisibleItems.compactMap { self.dataSource.itemIdentifier(for: $0) }
            snapshot.reconfigureItems(visible)
            self.dataSource.apply(snapshot, animatingDifferences: false)
        }
    }

    /// Where the pinch's anchor point sits in the collection view's bounds (content) coordinates.
    private func gridAnchorPoint(_ state: GridPinch) -> CGPoint? {
        guard let indexPath = dataSource.indexPath(for: state.anchorId),
              let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame
        else { return nil }
        return CGPoint(x: frame.minX + state.anchorUnit.x * frame.width, y: frame.minY + state.anchorUnit.y * frame.height)
    }

    /// Scales the grid by `scale` so the anchor point stays under the fingers.
    private func gridPinchTransform(scale: CGFloat, anchor state: GridPinch) -> CGAffineTransform {
        guard let point = gridAnchorPoint(state) else { return CGAffineTransform(scaleX: scale, y: scale) }
        let bounds = collectionView.bounds
        // The anchor relative to the view's centre, which is what `transform` scales about.
        let q = CGPoint(x: point.x - bounds.midX, y: point.y - bounds.midY)
        let center = collectionView.center
        return CGAffineTransform(
            a: scale, b: 0, c: 0, d: scale,
            tx: state.location.x - center.x - scale * q.x,
            ty: state.location.y - center.y - scale * q.y
        )
    }

    /// After the column count changes, scrolls so the anchor photo is back under the fingers.
    private func keepGridAnchor(_ state: GridPinch) {
        guard let point = gridAnchorPoint(state) else { return }
        let bounds = collectionView.bounds
        let inset = collectionView.adjustedContentInset
        let center = collectionView.center
        let desiredY = point.y - (state.location.y - center.y) - bounds.height / 2
        let minY = -inset.top
        let maxY = max(minY, collectionView.contentSize.height + inset.bottom - bounds.height)
        collectionView.contentOffset = CGPoint(x: collectionView.contentOffset.x, y: min(max(desiredY, minY), maxY))
    }

    @objc private func handleFilterSwipe(_ swipe: UISwipeGestureRecognizer) {
        guard !isSelecting, presentedViewer == nil,
              let next = filter.neighbor(swipe.direction == .left ? 1 : -1)
        else { return }
        UISelectionFeedbackGenerator().selectionChanged()
        selectFilter(next)
        // Slide the grid in from the side the swipe came from, so it reads as moving between pages.
        let transition = CATransition()
        transition.type = .push
        transition.subtype = swipe.direction == .left ? .fromRight : .fromLeft
        transition.duration = 0.25
        transition.timingFunction = CAMediaTimingFunction(name: .easeOut)
        collectionView.layer.add(transition, forKey: "filterSwipe")
    }

    /// iOS 26's full-width back swipe would eat right swipes. Keep it on All Photos (no segment to
    /// the left, so a right swipe still goes back) and hand right swipes to the filter elsewhere;
    /// the edge back swipe always works.
    private func updateContentPopGesture() {
        guard navigationController?.topViewController === self else { return }
        navigationController?.interactiveContentPopGestureRecognizer?.isEnabled = filter.neighbor(-1) == nil
    }

    private func setFilter(_ newFilter: ReviewFilter) {
        guard newFilter != filter else { return }
        defer { updateContentPopGesture() }
        let anchor = positionAnchor()
        // Every filter is a subset of All in catalog order; map through All (plus pending imports)
        // so switching between two subsets (Selects ↔ Completed) still lands near the same moment.
        let fullOrder = filter == .all ? orderedIds : ((try? store.listPhotos(filter: .all)) ?? []).map(\.id)
        filter = newFilter
        filterBar.filter = newFilter

        // Keep the same moment in the shoot on screen: the anchor itself, or the nearest photo
        // that survives the filter.
        var mapped: (id: String, offset: CGFloat)?
        if let anchor {
            let newList = (try? store.listPhotos(filter: newFilter.dto)) ?? []
            let newIds = Set(newList.map(\.id))
            if newFilter == .all || newIds.contains(anchor.id) {
                mapped = anchor
            } else if let start = fullOrder.firstIndex(of: anchor.id) {
                let after = fullOrder[start...].first(where: newIds.contains)
                let before = fullOrder[..<start].last(where: newIds.contains)
                if let id = after ?? before { mapped = (id, anchor.offset) }
            }
        }
        reload(animated: false, keepingPositionOf: mapped)
        if mapped == nil {
            collectionView.setContentOffset(CGPoint(x: 0, y: -collectionView.adjustedContentInset.top), animated: false)
        }
    }

    /// The current photo if it's on screen, else the top-most visible photo, with its distance
    /// from the top of the visible area.
    private func positionAnchor() -> (id: String, offset: CGFloat)? {
        let visibleTop = collectionView.contentOffset.y + collectionView.adjustedContentInset.top
        let visibleRect = CGRect(x: 0, y: visibleTop, width: collectionView.bounds.width, height: collectionView.bounds.height - collectionView.adjustedContentInset.top - collectionView.adjustedContentInset.bottom)
        let visible = collectionView.indexPathsForVisibleItems
            .compactMap { indexPath -> (String, CGRect)? in
                guard let id = dataSource.itemIdentifier(for: indexPath),
                      let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame,
                      visibleRect.intersects(frame)
                else { return nil }
                return (id, frame)
            }
            .sorted { ($0.1.minY, $0.1.minX) < ($1.1.minY, $1.1.minX) }
        if let currentPhotoId, let current = visible.first(where: { $0.0 == currentPhotoId }) {
            return (currentPhotoId, current.1.minY - visibleTop)
        }
        guard let top = visible.first(where: { $0.1.minY >= visibleTop - 1 }) ?? visible.first else { return nil }
        return (top.0, top.1.minY - visibleTop)
    }

    private func restore(anchor: (id: String, offset: CGFloat)) {
        guard let indexPath = dataSource.indexPath(for: anchor.id) else { return }
        collectionView.layoutIfNeeded()
        guard let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame else { return }
        let inset = collectionView.adjustedContentInset
        let minY = -inset.top
        let maxY = max(minY, collectionView.contentSize.height - collectionView.bounds.height + inset.bottom)
        let y = min(max(frame.minY - anchor.offset - inset.top, minY), maxY)
        collectionView.setContentOffset(CGPoint(x: collectionView.contentOffset.x, y: y), animated: false)
    }

    // MARK: - Current photo & position

    private func setCurrentPhoto(_ photoId: String?, persist: Bool = true) {
        guard photoId != currentPhotoId else { return }
        currentPhotoId = photoId
        guard persist else { return }
        // Swiping through the loupe changes this rapidly; persist once it settles.
        lastViewedPersistWork?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.store.setLastViewedPhoto(photoId) }
        lastViewedPersistWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: work)
    }

    /// Scrolls `photoId` into view only if it isn't already fully visible.
    private func scrollToPhoto(_ photoId: String, animated: Bool) {
        guard let indexPath = dataSource.indexPath(for: photoId),
              let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame
        else { return }
        let visibleRect = collectionView.bounds.inset(by: collectionView.adjustedContentInset)
        if !visibleRect.contains(frame) {
            collectionView.scrollToItem(at: indexPath, at: .centeredVertically, animated: animated)
        }
    }

    // MARK: - Flag & Remove

    private func toggleFlag(photoId: String) {
        do {
            isApplyingLocalChange = true
            defer { isApplyingLocalChange = false }
            let isFlagged = try store.toggleFlag(photoId: photoId)
            UIImpactFeedbackGenerator(style: isFlagged ? .medium : .light).impactOccurred()
            reload(animated: true, keepingPositionOf: filter == .selects ? nil : positionAnchor())
        } catch {
            presentError(error, title: "Couldn’t update flag")
        }
    }

    private func toggleCompleted(photoId: String) {
        do {
            isApplyingLocalChange = true
            defer { isApplyingLocalChange = false }
            let completed = try store.toggleEditCompleted(photoId: photoId)
            UIImpactFeedbackGenerator(style: completed ? .medium : .light).impactOccurred()
            // In Completed the photo leaves the grid; animate that like unflagging in Selects.
            reload(animated: filter == .completed, keepingPositionOf: filter == .completed ? nil : positionAnchor())
        } catch {
            presentError(error, title: "Couldn’t update flag")
        }
    }

    private func confirmRemove(photoId: String) {
        guard let photo = photos[photoId] else { return }
        let message = photo.hasEdits
            ? "This removes the photo and its edits from the project. Original files on memory cards, drives, and in Photos are never touched."
            : "This removes the photo from the project. Original files on memory cards, drives, and in Photos are never touched."
        let alert = UIAlertController(
            title: "Remove “\(photo.fileName)”?",
            message: message,
            preferredStyle: .alert
        )
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Remove", style: .destructive) { [weak self] _ in
            self?.removePhoto(photoId: photoId)
        })
        present(alert, animated: true)
    }

    private func removePhoto(photoId: String) {
        do {
            isApplyingLocalChange = true
            defer { isApplyingLocalChange = false }
            guard try store.removePhoto(id: photoId) else { return }
            if currentPhotoId == photoId {
                lastViewedPersistWork?.cancel()
                lastViewedPersistWork = nil
                currentPhotoId = store.lastViewedPhotoId()
            }
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            reload(animated: true)
        } catch {
            presentError(error, title: "Couldn’t remove photo")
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
        let pendingIds = store.imports.pendingPhotos(forProject: project.id).map(\.id)
        if pendingIds != pendingPhotoIds { reload() }

        if let preparing = store.imports.preparing[project.id] {
            messageResetWork?.cancel()
            let fraction = Float(preparing.done) / Float(max(preparing.total, 1))
            statusCapsule.apply(.progress("Preparing \(min(preparing.done + 1, preparing.total)) of \(preparing.total) from Photos…", fraction: fraction, cancellable: false))
            return
        }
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

    /// Edits were committed (in Edit, or undone): refresh the photo's entry (`hasEdits`, export
    /// state) and re-render its thumbnail.
    @objc private func editedRenditionDidChange(_ notification: Notification) {
        guard let photoId = notification.userInfo?[PhotoStore.photoIdUserInfoKey] as? String,
              photos[photoId] != nil
        else { return }
        if let updated = notification.userInfo?[RenditionPipeline.photoUserInfoKey] as? PhotoItemDto {
            photos[photoId] = updated
        }
        var snapshot = dataSource.snapshot()
        guard snapshot.indexOfItem(photoId) != nil else { return }
        snapshot.reconfigureItems([photoId])
        dataSource.apply(snapshot, animatingDifferences: false)
    }

    // MARK: - Export

    private func makeExportMenu() -> UIMenu {
        UIMenu(title: "Save to Photos", children: [UIDeferredMenuElement.uncached { [weak self] completion in
            completion(self?.exportMenuElements() ?? [])
        }])
    }

    /// Built each time the menu opens so counts, export state and the preset are current.
    private func exportMenuElements() -> [UIMenuElement] {
        if store.exports.activeJob(forProject: project.id) != nil {
            return [UIAction(title: "Exporting…", image: UIImage(systemName: "hourglass"), attributes: .disabled) { _ in }]
        }
        let all = ((try? store.listPhotos(filter: .all)) ?? []).filter { !$0.isMissing }
        let selects = all.filter(\.isFlagged)
        let unexportedSelects = selects.filter { !$0.isExportCurrent }
        let photosLabel = { (count: Int) in count == 1 ? "1 photo" : "\(count) photos" }

        var actions: [UIMenuElement] = [
            UIAction(
                title: "Export Selects",
                subtitle: photosLabel(selects.count),
                image: UIImage(systemName: "flag"),
                attributes: selects.isEmpty ? .disabled : []
            ) { [weak self] _ in self?.exportToPhotos(photoIds: selects.map(\.id)) },
        ]
        if !unexportedSelects.isEmpty, unexportedSelects.count != selects.count {
            actions.append(UIAction(
                title: "Export New & Changed Selects",
                subtitle: photosLabel(unexportedSelects.count),
                image: UIImage(systemName: "arrow.trianglehead.2.clockwise.rotate.90")
            ) { [weak self] _ in self?.exportToPhotos(photoIds: unexportedSelects.map(\.id)) })
        }
        actions.append(UIAction(
            title: "Export All Photos",
            subtitle: photosLabel(all.count),
            image: UIImage(systemName: "photo.stack"),
            attributes: all.isEmpty ? .disabled : []
        ) { [weak self] _ in self?.exportToPhotos(photoIds: all.map(\.id)) })
        actions.append(UIAction(
            title: "Select Photos…",
            image: UIImage(systemName: "checkmark.circle"),
            attributes: all.isEmpty ? .disabled : []
        ) { [weak self] _ in self?.setSelecting(true) })
        return [
            UIMenu(options: .displayInline, children: actions),
            UIMenu(options: .displayInline, children: [ExportMenu.presetPicker(store: store)]),
        ]
    }

    private func isExportable(_ photoId: String) -> Bool {
        guard let photo = photos[photoId], !photo.isMissing else { return false }
        return !pendingPhotoIds.contains(photoId)
    }

    /// Saves `photoIds` (grid order) to the Photos library with the remembered preset.
    private func exportToPhotos(photoIds: [String]) {
        guard !photoIds.isEmpty else { return }
        guard let preset = store.exports.preferredPreset else {
            showMessage("No export presets", isError: true)
            return
        }
        messageResetWork?.cancel()
        statusCapsule.apply(.activity(photoIds.count == 1 ? "Exporting to Photos…" : "Exporting \(photoIds.count) photos to Photos…"))
        Task { [weak self] in
            do {
                try await self?.store.exports.exportToPhotos(photoIds: photoIds, presetId: preset.id)
            } catch {
                self?.showMessage("Export failed: \(error.localizedDescription)", isError: true)
            }
        }
    }

    @objc private func exportJobsChanged(_ notification: Notification) {
        guard let job = notification.userInfo?[ExportCoordinator.jobUserInfoKey] as? ExportCoordinator.Job,
              job.projectId == project.id
        else { return }
        if job.isFinished {
            if job.saved > 0, job.failed == 0 { UINotificationFeedbackGenerator().notificationOccurred(.success) }
            showMessage(job.resultText, isError: job.failed > 0)
        } else {
            messageResetWork?.cancel()
            statusCapsule.apply(.progress(job.progressText, fraction: job.fraction, cancellable: true))
        }
    }

    private func showMessage(_ text: String, isError: Bool) {
        statusCapsule.apply(.message(text, isError: isError))
        messageResetWork?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.statusCapsule.apply(.hidden) }
        messageResetWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 4, execute: work)
    }

    // MARK: - Selection mode

    func setSelecting(_ selecting: Bool) {
        guard selecting != isSelecting else { return }
        isSelecting = selecting
        collectionView.allowsMultipleSelection = selecting
        if !selecting {
            collectionView.indexPathsForSelectedItems?.forEach { collectionView.deselectItem(at: $0, animated: false) }
        }
        navigationItem.setHidesBackButton(selecting, animated: true)
        navigationItem.setRightBarButtonItems(selecting ? [cancelSelectionItem, selectAllItem] : [importItem, exportItem], animated: true)
        filterBar.isUserInteractionEnabled = !selecting
        for case let cell as ReviewThumbnailCell in collectionView.visibleCells {
            cell.isSelectionMode = selecting
        }
        if selecting {
            exportSelectionButton.isHidden = false
            updateSelectionUI()
        } else {
            title = project.name
        }
        UIView.animate(withDuration: 0.2) {
            self.exportSelectionButton.alpha = selecting ? 1 : 0
            // The capsule animates its own alpha on show/hide; restore what its state implies.
            self.statusCapsule.alpha = selecting || self.statusCapsule.state == .hidden ? 0 : 1
            self.filterBar.alpha = selecting ? 0.5 : 1
        } completion: { _ in
            if !self.isSelecting { self.exportSelectionButton.isHidden = true }
        }
    }

    private var selectedPhotoIds: [String] {
        let selected = Set((collectionView.indexPathsForSelectedItems ?? []).compactMap { dataSource.itemIdentifier(for: $0) })
        return orderedIds.filter { selected.contains($0) }
    }

    private func updateSelectionUI() {
        let count = selectedPhotoIds.count
        title = count == 0 ? "Select Photos" : (count == 1 ? "1 Selected" : "\(count) Selected")
        exportSelectionButton.configuration?.title = count == 0
            ? "Export to Photos"
            : (count == 1 ? "Export 1 Photo" : "Export \(count) Photos")
        exportSelectionButton.accessibilityLabel = exportSelectionButton.configuration?.title
        exportSelectionButton.isEnabled = count > 0
        let exportableCount = orderedIds.filter(isExportable).count
        selectAllItem.title = count > 0 && count == exportableCount ? "Deselect All" : "Select All"
    }

    private func toggleSelectAll() {
        let exportable = orderedIds.filter(isExportable)
        let selectAll = selectedPhotoIds.count < exportable.count
        for id in orderedIds {
            guard let indexPath = dataSource.indexPath(for: id) else { continue }
            if selectAll, isExportable(id) {
                collectionView.selectItem(at: indexPath, animated: false, scrollPosition: [])
            } else if !selectAll {
                collectionView.deselectItem(at: indexPath, animated: false)
            }
        }
        updateSelectionUI()
    }

    private func exportSelection() {
        let ids = selectedPhotoIds
        guard !ids.isEmpty else { return }
        setSelecting(false)
        exportToPhotos(photoIds: ids)
    }

    // MARK: - Loupe & Edit

    private func presentViewer(photoId: String) {
        let list = orderedIds.compactMap { photos[$0] }
        guard let index = list.firstIndex(where: { $0.id == photoId }) else { return }
        let placeholder = dataSource.indexPath(for: photoId)
            .flatMap { collectionView.cellForItem(at: $0) as? ReviewThumbnailCell }?
            .imageView.image
        let viewer = PhotoViewerViewController(store: store, photos: list, startIndex: index, placeholder: placeholder)
        viewer.delegate = self
        presentedViewer = viewer
        setCurrentPhoto(photoId)
        present(viewer, animated: true)
    }

    private func openEdit(photoId: String) {
        guard photos[photoId] ?? store.photo(id: photoId) != nil else { return }
        do {
            try store.openTab(photoId: photoId)
        } catch {
            presentError(error, title: "Couldn’t open photo")
            return
        }
        setCurrentPhoto(photoId)
        lastViewedPersistWork?.perform()
        let push = { [weak self] in
            guard let self else { return }
            self.navigationController?.pushViewController(EditWorkspaceViewController(store: self.store, filter: self.filter), animated: true)
        }
        if let viewer = presentedViewer {
            viewer.dismiss(animated: true, completion: push)
        } else {
            push()
        }
    }
}

// MARK: - UICollectionViewDelegate

extension ReviewViewController: UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        guard isSelecting else { return true }
        guard let photoId = dataSource.itemIdentifier(for: indexPath) else { return false }
        return isExportable(photoId)
    }

    func collectionView(_ collectionView: UICollectionView, didDeselectItemAt indexPath: IndexPath) {
        if isSelecting { updateSelectionUI() }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        if isSelecting {
            UISelectionFeedbackGenerator().selectionChanged()
            updateSelectionUI()
            return
        }
        collectionView.deselectItem(at: indexPath, animated: false)
        guard let photoId = dataSource.itemIdentifier(for: indexPath), photos[photoId]?.isMissing == false else { return }
        presentViewer(photoId: photoId)
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard !isSelecting, indexPaths.count == 1, let photoId = dataSource.itemIdentifier(for: indexPaths[0]), let photo = photos[photoId] else { return nil }
        let isPending = pendingPhotoIds.contains(photoId)
        return UIContextMenuConfiguration(identifier: photoId as NSString, previewProvider: nil) { [weak self] _ in
            self?.makeContextMenu(for: photo, isPending: isPending)
        }
    }

    func makeContextMenu(for photo: PhotoItemDto, isPending: Bool) -> UIMenu {
        let photoId = photo.id
        let flag = UIAction(
            title: photo.isFlagged ? "Unflag" : "Flag as Select",
            image: UIImage(systemName: photo.isFlagged ? "flag.slash" : "flag"),
            attributes: isPending ? .disabled : []
        ) { [weak self] _ in self?.toggleFlag(photoId: photoId) }
        let completed = UIAction(
            title: photo.isEditCompleted ? "Unmark Completed" : "Mark Completed",
            image: UIImage(systemName: "flag.pattern.checkered"),
            attributes: isPending ? .disabled : []
        ) { [weak self] _ in self?.toggleCompleted(photoId: photoId) }
        let inspect = UIAction(title: "Check Focus", image: UIImage(systemName: "plus.magnifyingglass"), attributes: photo.isMissing ? .disabled : []) { [weak self] _ in
            self?.presentViewer(photoId: photoId)
        }
        let edit = UIAction(title: "Edit", image: UIImage(systemName: "slider.horizontal.3"), attributes: isPending || photo.isMissing ? .disabled : []) { [weak self] _ in
            self?.openEdit(photoId: photoId)
        }
        let export = UIAction(
            title: "Export to Photos",
            subtitle: store.exports.preferredPreset?.name,
            image: UIImage(systemName: "square.and.arrow.up"),
            attributes: isPending || photo.isMissing ? .disabled : []
        ) { [weak self] _ in
            self?.exportToPhotos(photoIds: [photoId])
        }
        let remove = UIAction(
            title: "Remove",
            image: UIImage(systemName: "trash"),
            attributes: isPending ? [.destructive, .disabled] : .destructive
        ) { [weak self] _ in
            self?.confirmRemove(photoId: photoId)
        }
        return UIMenu(title: photo.fileName, children: [
            flag,
            completed,
            inspect,
            edit,
            UIMenu(options: .displayInline, children: [export]),
            UIMenu(options: .displayInline, children: [remove]),
        ])
    }
}

extension ReviewViewController: UIGestureRecognizerDelegate {
    /// Filter swipes ride alongside the grid's vertical scrolling instead of blocking it.
    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        other === collectionView.panGestureRecognizer
    }
}

extension ReviewViewController: UICollectionViewDataSourcePrefetching {
    func collectionView(_ collectionView: UICollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
        let list = indexPaths.compactMap { dataSource.itemIdentifier(for: $0).flatMap { photos[$0] } }
        store.renditions.prefetch(list, maxPixelSize: thumbnailPixelSize)
    }

    func collectionView(_ collectionView: UICollectionView, cancelPrefetchingForItemsAt indexPaths: [IndexPath]) {
        store.renditions.cancelPrefetch(photoIds: indexPaths.compactMap { dataSource.itemIdentifier(for: $0) })
    }
}

// MARK: - PhotoViewerDelegate

extension ReviewViewController: PhotoViewerDelegate {
    func photoViewer(_ viewer: PhotoViewerViewController, sourceImageViewFor photoId: String) -> UIImageView? {
        guard let indexPath = dataSource.indexPath(for: photoId) else { return nil }
        // Keep the grid in step with paging so the photo shrinks back into a visible cell.
        let visibleRect = collectionView.bounds.inset(by: collectionView.adjustedContentInset)
        let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame ?? .zero
        if !visibleRect.contains(frame) {
            collectionView.scrollToItem(at: indexPath, at: .centeredVertically, animated: false)
            collectionView.layoutIfNeeded()
        }
        guard let cell = collectionView.cellForItem(at: indexPath) as? ReviewThumbnailCell, cell.imageView.image != nil else { return nil }
        return cell.imageView
    }

    func photoViewer(_ viewer: PhotoViewerViewController, didShowPhoto photoId: String) {
        setCurrentPhoto(photoId)
    }

    func photoViewer(_ viewer: PhotoViewerViewController, didToggleFlagFor photoId: String) {
        do {
            isApplyingLocalChange = true
            defer { isApplyingLocalChange = false }
            let isFlagged = try store.toggleFlag(photoId: photoId)
            viewer.setFlagged(isFlagged, for: photoId)
            // Patch the grid under the loupe; membership of Selects updates when it closes.
            if var photo = photos[photoId] {
                photo.isFlagged = isFlagged
                photos[photoId] = photo
                var snapshot = dataSource.snapshot()
                if snapshot.indexOfItem(photoId) != nil {
                    snapshot.reconfigureItems([photoId])
                    dataSource.apply(snapshot, animatingDifferences: false)
                }
            }
            needsReloadAfterViewer = true
            updateCounts()
        } catch {
            viewer.presentError(error, title: "Couldn’t update flag")
        }
    }

    func photoViewer(_ viewer: PhotoViewerViewController, didRequestEditFor photoId: String) {
        openEdit(photoId: photoId)
    }

    func photoViewerDidDismiss(_ viewer: PhotoViewerViewController) {
        guard presentedViewer === viewer || presentedViewer == nil else { return }
        presentedViewer = nil
        if needsReloadAfterViewer {
            needsReloadAfterViewer = false
            // Unflagged photos leave Selects now; keep the grid where the loupe left it.
            reload(animated: true, keepingPositionOf: filter == .selects ? nil : positionAnchor())
        }
    }
}

/// Review grid zoom levels: a few column counts per width, from big thumbnails to a dense
/// overview, like Photos. The chosen level is an index so it carries across widths (rotation,
/// iPad multitasking).
enum ReviewGridZoom {
    static let defaultLevel = 1
    private static let defaultsKey = "ReviewGrid.zoomLevel"

    /// Column counts for `width`, sparsest first; `defaultLevel` matches the original grid.
    static func columnLevels(forWidth width: CGFloat) -> [Int] {
        let raw: [Int]
        if width < 500 {
            raw = [2, 3, 5, 7]
        } else {
            raw = [220, 150, 95, 65].map { max(2, Int(width / $0)) }
        }
        var levels: [Int] = []
        for columns in raw where columns > (levels.last ?? 0) { levels.append(columns) }
        return levels
    }

    static func clamp(_ level: Int, levels: [Int]) -> Int {
        min(max(level, 0), max(levels.count - 1, 0))
    }

    /// The level whose column count is nearest `columns` (compared by tile size, so on a log scale).
    static func nearestLevel(toColumns columns: CGFloat, levels: [Int]) -> Int {
        let target = log(max(columns, 0.1))
        return levels.indices.min { abs(log(CGFloat(levels[$0])) - target) < abs(log(CGFloat(levels[$1])) - target) } ?? 0
    }

    /// `scale` inside `min...max`, resisting progressively beyond either end.
    static func rubberBand(_ scale: CGFloat, min lower: CGFloat, max upper: CGFloat) -> CGFloat {
        if scale > upper { return upper * pow(scale / upper, 0.25) }
        if scale < lower { return lower * pow(scale / lower, 0.25) }
        return scale
    }

    static var savedLevel: Int {
        get { UserDefaults.standard.object(forKey: defaultsKey) as? Int ?? defaultLevel }
        set { UserDefaults.standard.set(newValue, forKey: defaultsKey) }
    }
}
