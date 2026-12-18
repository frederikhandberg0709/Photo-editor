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
final class ReviewViewController: UIViewController, UIGestureRecognizerDelegate {
    private enum Section { case main }

    private let store: PhotoStore
    private var project: ProjectSummaryDto
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, String>!
    private var photos: [String: PhotoItemDto] = [:]
    private var orderedIds: [String] = []
    private var filter: ReviewFilter = .all
    /// Where each filter was scrolled when the user left it, restored on coming back.
    private var filterPositions: [ReviewFilter: (id: String, offset: CGFloat)] = [:]
    private let filterBar = ReviewFilterBar()
    private let statusCapsule = StatusCapsuleView()
    private var emptyState: UIView?
    private var emptyStateFilter: ReviewFilter?
    private var messageResetWork: DispatchWorkItem?
    private var lastViewedPersistWork: DispatchWorkItem?
    private var pendingPhotoIds: [String] = []
    private var uncommittedPendingCount = 0
    /// Physical side of the square tile at the resting zoom level.
    private var tilePixels: CGFloat = 256
    private let gridLayout = ReviewGridLayout()
    private var gridPinch: GridPinch?
    private var gridSettleLink: CADisplayLink?
    private var isGridPinching = false
    private var needsReloadAfterGridPinch = false
    /// The grid as it was before the pinch stepped its column count, fading out over the new one.
    private var gridFade: GridFade?

    /// A pinch in progress or settling, laid out like Photos: tiles sized for the continuous
    /// `columns` in rows of `shownColumns` (a partial column overflows the right edge); stepping
    /// `shownColumns` re-wraps the rows under a cross-fade.
    private struct GridPinch {
        let anchorIndex: Int
        /// Where within the anchor photo the fingers landed, in tile sizes.
        let anchorUnit: CGPoint
        let startColumns: Int
        /// Continuous column count the fingers ask for.
        var columns: CGFloat
        var shownColumns: Int
        /// The fingers, in the collection view's frame coordinates. The anchor photo's row stays
        /// there unless that would pull the grid's top or bottom away from the screen's edges.
        var location: CGPoint
        var settle: Settle?

        struct Settle {
            let fromColumns: CGFloat
            let toLevel: Int
            let toColumns: Int
            let start: CFTimeInterval
            static let duration: CFTimeInterval = 0.3
        }
    }

    private struct GridFade {
        let view: UIView
        /// The continuous column count and anchor screen y when the snapshot was taken.
        let columns: CGFloat
        let anchorY: CGFloat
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
        gridLayout.level = ReviewGridZoom.savedLevel
        gridLayout.onMetricsChange = { [weak self] _, side in
            guard let self, !self.isGridPinching else { return }
            self.tilePixels = side * self.view.traitCollection.displayScale
        }
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: gridLayout)
        // Sized in `viewDidLayoutSubviews` through bounds and centre: autoresizing goes through
        // `frame`, which is meaningless while a pinch scales the grid.
        collectionView.backgroundColor = .clear
        collectionView.alwaysBounceVertical = true
        collectionView.delegate = self
        collectionView.prefetchDataSource = self
        collectionView.register(ReviewThumbnailCell.self, forCellWithReuseIdentifier: ReviewThumbnailCell.reuseIdentifier)
        view.addSubview(collectionView)

        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { [weak self] collectionView, indexPath, photoId in
            let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ReviewThumbnailCell.reuseIdentifier, for: indexPath) as! ReviewThumbnailCell
            if let self, let photo = self.photos[photoId] {
                cell.gridColumns = self.gridLayout.current.columns
                cell.configure(with: photo, pipeline: self.store.renditions, pixelSize: self.renditionSize(for: photo))
                cell.isSelectionMode = self.isSelecting
            }
            return cell
        }
    }

    // During a pinch, many offscreen photos briefly enter the grid. Keep those requests
    // on the thumbnail tier until the layout settles and reconfigures the visible cells.
    private func renditionSize(for photo: PhotoItemDto) -> CGFloat {
        let limit = isGridPinching ? PhotoStore.minimumThumbnailLongEdgePxCG : store.editImages.proxyLongEdge
        return Self.renditionSize(tilePixels: tilePixels, photo: photo, limit: limit)
    }

    static func renditionSize(tilePixels: CGFloat, photo: PhotoItemDto, limit: CGFloat) -> CGFloat {
        // Aspect fill fits the short edge, while ImageIO sizes by the long edge.
        let short = min(photo.width, photo.height)
        let aspect = short > 0 ? CGFloat(max(photo.width, photo.height)) / CGFloat(short) : 1
        return bucketedPixelSize(tilePixels * aspect, limit: limit)
    }

    /// Compact pickers and filmstrips stay on the thumbnail tier.
    static func bucketedPixelSize(_ pixels: CGFloat, limit: CGFloat = PhotoStore.minimumThumbnailLongEdgePxCG) -> CGFloat {
        let bucket = (max(64, pixels) / 64).rounded(.up) * 64
        return min(bucket, limit)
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
        // Never change the grid's items under a pinch; catch up when it ends.
        if gridPinch != nil {
            needsReloadAfterGridPinch = true
            return
        }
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
                let empty = makeEmptyState(for: filter)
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

    private func makeEmptyState(for filter: ReviewFilter) -> UIView {
        switch filter {
        case .all:
            return makeImportEmptyState()
        case .selects:
            return EmptyStateView(
                systemImage: "flag",
                title: "No selects yet",
                message: "Flag the keepers while reviewing: tap Flag in the full-screen view, press F, or long-press a thumbnail."
            )
        case .completed:
            return EmptyStateView(
                systemImage: "flag.pattern.checkered",
                title: "Nothing completed yet",
                message: "Mark a photo Completed when its edit is finished: use the checkered flag in Edit, or long-press a thumbnail."
            )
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

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let size = view.bounds.size
        if collectionView.bounds.size != size {
            resetFilterPan()
            collectionView.bounds.size = size
        }
        collectionView.center = CGPoint(x: view.bounds.midX, y: view.bounds.midY)
        updateVisibleGridColumns()
    }

    private func updateVisibleGridColumns() {
        for case let cell as ReviewThumbnailCell in collectionView.visibleCells {
            cell.gridColumns = gridLayout.current.columns
        }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        prewarmGridLevels()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        resetFilterPan()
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

    // Keep the live grid and its selection intact until the drag commits.
    private struct FilterPreview {
        let filter: ReviewFilter
        let grid: UICollectionView
        let source: UICollectionViewDiffableDataSource<Section, String>
    }

    private var filterPreview: FilterPreview?
    private var filterAnimator: UIViewPropertyAnimator?

    private func configureFilterSwipes() {
        let pan = UIPanGestureRecognizer(target: self, action: #selector(handleFilterPan(_:)))
        pan.maximumNumberOfTouches = 1
        pan.delegate = self
        collectionView.addGestureRecognizer(pan)
        collectionView.panGestureRecognizer.require(toFail: pan)
        if let back = navigationController?.interactivePopGestureRecognizer {
            pan.require(toFail: back)
        }
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard let pan = gestureRecognizer as? UIPanGestureRecognizer,
              !isSelecting, !isGridPinching, presentedViewer == nil, filterPreview == nil
        else { return false }
        let v = pan.velocity(in: view)
        return abs(v.x) > abs(v.y) && filter.neighbor(v.x < 0 ? 1 : -1) != nil
    }

    private func makeFilterPreview(_ target: ReviewFilter) -> FilterPreview {
        var items = (try? store.listPhotos(filter: target.dto)) ?? []
        if target == .all {
            items += uncommitted(store.imports.pendingPhotos(forProject: project.id), catalogIds: Set(items.map(\.id)))
        }
        let layout = ReviewGridLayout()
        layout.level = gridLayout.level
        let grid = UICollectionView(frame: view.bounds, collectionViewLayout: layout)
        grid.backgroundColor = .clear
        grid.isUserInteractionEnabled = false
        grid.contentInsetAdjustmentBehavior = .never
        grid.contentInset = collectionView.adjustedContentInset
        grid.register(ReviewThumbnailCell.self, forCellWithReuseIdentifier: ReviewThumbnailCell.reuseIdentifier)
        view.insertSubview(grid, aboveSubview: collectionView)
        let source = UICollectionViewDiffableDataSource<Section, String>(collectionView: grid) { [weak self, items] grid, path, _ in
            guard let self else { return nil }
            let cell = grid.dequeueReusableCell(withReuseIdentifier: ReviewThumbnailCell.reuseIdentifier, for: path) as! ReviewThumbnailCell
            let photo = items[path.item]
            cell.gridColumns = layout.columns
            cell.configure(with: photo, pipeline: self.store.renditions, pixelSize: self.renditionSize(for: photo))
            return cell
        }
        var snapshot = NSDiffableDataSourceSnapshot<Section, String>()
        snapshot.appendSections([.main])
        snapshot.appendItems(items.map(\.id))
        source.applySnapshotUsingReloadData(snapshot)
        grid.contentOffset = CGPoint(x: 0, y: -grid.contentInset.top)
        if items.isEmpty {
            grid.backgroundView = makeEmptyState(for: target)
        } else if let anchor = mappedAnchor(for: target, ids: Set(snapshot.itemIdentifiers)),
                  let path = source.indexPath(for: anchor.id) {
            restore(anchor: anchor, at: path, in: grid)
        }
        return FilterPreview(filter: target, grid: grid, source: source)
    }

    @objc private func handleFilterPan(_ pan: UIPanGestureRecognizer) {
        let x = pan.translation(in: view).x
        switch pan.state {
        case .began, .changed:
            updateFilterPan(translation: x)
        case .ended, .cancelled, .failed:
            endFilterPan(translation: x, velocity: pan.velocity(in: view).x, cancelled: pan.state != .ended)
        default: break
        }
    }

    func updateFilterPan(translation x: CGFloat) {
        let width = collectionView.bounds.width
        guard width > 0 else { return }
        let step = x < 0 ? 1 : -1
        if let target = filter.neighbor(step), target != filterPreview?.filter {
            filterPreview?.grid.removeFromSuperview()
            filterPreview = makeFilterPreview(target)
        }
        guard let preview = filterPreview else { return }
        let direction: CGFloat = preview.filter.rawValue > filter.rawValue ? -1 : 1
        let distance = min(width, max(0, direction * x))
        filterBar.trackSwipe(to: preview.filter, progress: distance / width)
        collectionView.transform = CGAffineTransform(translationX: direction * distance, y: 0)
        preview.grid.transform = CGAffineTransform(translationX: direction * (distance - width), y: 0)
    }

    func endFilterPan(translation x: CGFloat, velocity speed: CGFloat, cancelled: Bool) {
        let width = collectionView.bounds.width
        guard let preview = filterPreview else { return }
        let direction: CGFloat = preview.filter.rawValue > filter.rawValue ? -1 : 1
        let velocity = speed * direction
        let commit = !cancelled && Self.shouldSwitchFilter(distance: x * direction, velocity: velocity, width: width)
        let end = commit ? direction * width : 0
        let remaining = abs(end - collectionView.transform.tx)
        let duration = min(0.28, max(0.12, remaining / max(width * 3, abs(velocity))))
        let animator = UIViewPropertyAnimator(duration: duration, curve: .easeOut) {
            self.filterBar.trackSwipe(to: preview.filter, progress: commit ? 1 : 0)
            self.collectionView.transform = CGAffineTransform(translationX: end, y: 0)
            preview.grid.transform = CGAffineTransform(translationX: end - direction * width, y: 0)
        }
        filterAnimator = animator
        animator.addCompletion { [weak self] _ in
            guard let self else { return }
            self.filterAnimator = nil
            self.resetFilterPan(selection: commit ? preview.filter : self.filter)
            if commit {
                UISelectionFeedbackGenerator().selectionChanged()
                self.selectFilter(preview.filter)
            }
        }
        animator.startAnimation()
    }

    static func shouldSwitchFilter(distance: CGFloat, velocity: CGFloat, width: CGFloat) -> Bool {
        distance > 0 && distance + velocity * 0.18 >= width * 0.4
    }

    private func resetFilterPan(selection: ReviewFilter? = nil) {
        filterBar.finishSwipe(at: selection ?? filter)
        filterAnimator?.stopAnimation(true)
        filterAnimator = nil
        filterPreview?.grid.removeFromSuperview()
        filterPreview = nil
        collectionView.transform = .identity
    }

    // MARK: - Pinch to zoom the grid

    /// Pinch out for bigger thumbnails, in for more, the way Photos does it: the grid is laid out
    /// live for the fingers' fractional column count (left aligned, the next column sliding in from
    /// the right edge), the row under the fingers stays put, each extra or dropped column re-wraps
    /// the rows under a short cross-fade, and on release it eases onto the nearest column count.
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

    private func pinchLocation(_ pinch: UIPinchGestureRecognizer) -> CGPoint {
        let point = pinch.location(in: view)
        return CGPoint(x: point.x - collectionView.frame.minX, y: point.y - collectionView.frame.minY)
    }

    private func beginGridPinch(_ pinch: UIPinchGestureRecognizer) {
        finishGridSettle()
        // A fade still running from the last pinch would no longer line up with the new one.
        gridFade?.view.removeFromSuperview()
        gridFade = nil
        guard filterPreview == nil, gridPinch == nil, !isSelecting, presentedViewer == nil else { return }
        let point = pinch.location(in: collectionView)
        let indexPath = collectionView.indexPathForItem(at: point) ?? collectionView.indexPathsForVisibleItems.min { a, b in
            let ca = gridLayout.frame(at: a.item), cb = gridLayout.frame(at: b.item)
            return hypot(ca.midX - point.x, ca.midY - point.y) < hypot(cb.midX - point.x, cb.midY - point.y)
        }
        guard let indexPath else { return }
        let frame = gridLayout.frame(at: indexPath.item)
        let columns = gridLayout.columns
        // Two fingers would also scroll; the pinch drives the offset instead.
        collectionView.isScrollEnabled = false
        // Keep asking for thumbnails at today's size while zooming: tiles that appear mid-pinch
        // then hit the cache instead of flashing empty. Settling asks for the final size.
        isGridPinching = true
        gridPinch = GridPinch(
            anchorIndex: indexPath.item,
            // Not clamped to the tile: fingers on empty space below the last row keep their
            // distance from it instead of pulling it under them.
            anchorUnit: CGPoint(x: (point.x - frame.minX) / frame.width, y: (point.y - frame.minY) / frame.height),
            startColumns: columns,
            columns: CGFloat(columns),
            shownColumns: columns,
            location: pinchLocation(pinch)
        )
        prefetchGridLevels()
        applyGridPinch()
    }

    private func updateGridPinch(_ pinch: UIPinchGestureRecognizer) {
        guard var state = gridPinch, state.settle == nil,
              let sparsest = gridLayout.levels.first, let densest = gridLayout.levels.last
        else { return }
        if pinch.numberOfTouches >= 2 { state.location = pinchLocation(pinch) }
        state.columns = ReviewGridZoom.rubberBand(
            CGFloat(state.startColumns) / max(pinch.scale, 0.01),
            min: CGFloat(sparsest),
            max: CGFloat(densest)
        )
        let shown = ReviewGridZoom.zoomColumnCount(forColumns: state.columns, current: state.shownColumns, margin: 0.06)
        gridPinch = state
        if shown != state.shownColumns { stepGridColumns(to: shown) }
        applyGridPinch()
    }

    private func endGridPinch(velocity: CGFloat, cancelled: Bool = false) {
        guard var state = gridPinch, state.settle == nil else { return }
        let levels = gridLayout.levels
        let start = levels.firstIndex(of: state.startColumns) ?? ReviewGridZoom.clamp(gridLayout.level, levels: levels)
        var target = cancelled ? start : ReviewGridZoom.nearestLevel(toColumns: state.columns, levels: levels)
        // A quick flick goes one step even if the fingers barely moved.
        if !cancelled, target == start, abs(velocity) > 0.8 {
            target = ReviewGridZoom.clamp(start + (velocity > 0 ? -1 : 1), levels: levels)
        }
        if target != start { UISelectionFeedbackGenerator().selectionChanged() }
        state.settle = GridPinch.Settle(
            fromColumns: state.columns,
            toLevel: target,
            toColumns: levels[target],
            start: CACurrentMediaTime()
        )
        gridPinch = state
        let link = CADisplayLink(target: self, selector: #selector(stepGridSettle(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        gridSettleLink = link
    }

    @objc private func stepGridSettle(_ link: CADisplayLink) {
        guard var state = gridPinch, let settle = state.settle else { return finishGridSettle() }
        let progress = min(1, (CACurrentMediaTime() - settle.start) / GridPinch.Settle.duration)
        guard progress < 1 else { return finishGridSettle() }
        let eased = 1 - pow(1 - progress, 3)
        // Ease on a log scale so the thumbnails change size evenly.
        state.columns = exp(log(settle.fromColumns) + (log(CGFloat(settle.toColumns)) - log(settle.fromColumns)) * eased)
        let shown = ReviewGridZoom.zoomColumnCount(forColumns: state.columns, current: state.shownColumns)
        gridPinch = state
        if shown != state.shownColumns { stepGridColumns(to: shown) }
        applyGridPinch()
    }

    /// Ends the pinch's settle (now, if a new pinch interrupts it) on the chosen level.
    private func finishGridSettle() {
        gridSettleLink?.invalidate()
        gridSettleLink = nil
        guard var state = gridPinch, let settle = state.settle else { return }
        state.columns = CGFloat(settle.toColumns)
        gridPinch = state
        if state.shownColumns != settle.toColumns { stepGridColumns(to: settle.toColumns) }
        applyGridPinch()
        // The zoom now matches the level exactly; hand over to the resting layout.
        Self.withoutAnimation {
            gridLayout.level = settle.toLevel
            gridLayout.zoom = nil
            collectionView.layoutIfNeeded()
        }
        gridPinch = nil
        isGridPinching = false
        collectionView.isScrollEnabled = true
        if settle.toColumns != state.startColumns { ReviewGridZoom.savedLevel = settle.toLevel }
        if needsReloadAfterGridPinch {
            needsReloadAfterGridPinch = false
            reload()
        }
        // Ask for thumbnails at the final size (only bigger tiles actually reload).
        Self.withoutAnimation {
            gridLayout.invalidateLayout()
            collectionView.layoutIfNeeded()
        }
        var snapshot = dataSource.snapshot()
        let visible = collectionView.indexPathsForVisibleItems.compactMap { dataSource.itemIdentifier(for: $0) }
        snapshot.reconfigureItems(visible)
        dataSource.apply(snapshot, animatingDifferences: false)
        prewarmGridLevels()
    }

    /// Warms only lightweight thumbnails for what every column count
    /// would show around the anchor, so tiles appearing mid-pinch aren't empty.
    private func prefetchGridLevels(around anchorIndex: Int? = nil) {
        guard let anchorIndex = anchorIndex ?? gridPinch?.anchorIndex,
              let densest = gridLayout.levels.last
        else { return }
        let ids = orderedIds
        guard !ids.isEmpty else { return }
        var wanted = Set<String>()
        for columns in 1...densest {
            let pitch = gridLayout.side(columns: columns) + ReviewGridLayout.spacing
            let rows = Int(collectionView.bounds.height / pitch) + 2
            let anchorRow = anchorIndex / columns
            let first = max(0, (anchorRow - rows) * columns)
            let last = min(ids.count, (anchorRow + rows + 1) * (columns + 1))
            if first < last { wanted.formUnion(ids[first..<last]) }
        }
        prefetchThumbnails(wanted.compactMap { photos[$0] })
    }

    private func prefetchThumbnails(_ list: [PhotoItemDto]) {
        let limit = PhotoStore.minimumThumbnailLongEdgePxCG
        let groups = Dictionary(grouping: list) {
            Self.renditionSize(tilePixels: tilePixels, photo: $0, limit: limit)
        }
        for (size, group) in groups {
            store.renditions.prefetch(group, maxPixelSize: size)
        }
    }

    /// While the grid rests, warms what a pinch from here would show, so the first pinch after
    /// scrolling doesn't uncover tiles that are still decoding.
    private func prewarmGridLevels() {
        guard gridPinch == nil, view.window != nil else { return }
        let center = CGPoint(x: collectionView.bounds.midX, y: collectionView.bounds.midY)
        let index = collectionView.indexPathForItem(at: center)?.item ?? collectionView.indexPathsForVisibleItems.map(\.item).min()
        guard let index else { return }
        prefetchGridLevels(around: index)
    }

    /// Re-wraps the rows for `columns`, cross-fading from a still of the grid as it was.
    private func stepGridColumns(to columns: Int) {
        guard var state = gridPinch, state.shownColumns != columns else { return }
        gridFade?.view.removeFromSuperview()
        gridFade = nil
        if let snapshot = gridSnapshot() {
            snapshot.isUserInteractionEnabled = false
            snapshot.bounds = CGRect(origin: .zero, size: collectionView.bounds.size)
            snapshot.center = collectionView.center
            view.insertSubview(snapshot, aboveSubview: collectionView)
            gridFade = GridFade(view: snapshot, columns: state.columns, anchorY: gridAnchorScreenY(state))
            UIView.animate(withDuration: 0.2, delay: 0, options: [.curveEaseOut, .allowUserInteraction]) {
                snapshot.alpha = 0
            } completion: { [weak self, weak snapshot] _ in
                snapshot?.removeFromSuperview()
                if self?.gridFade?.view === snapshot { self?.gridFade = nil }
            }
        }
        state.shownColumns = columns
        gridPinch = state
    }

    /// Where the anchor photo's pinned point shows (collection view frame coordinates): the
    /// fingers, held back so the grid's top stays at the top of the screen and its bottom at the
    /// bottom (the top wins when the grid is short), like Photos.
    private func gridAnchorScreenY(_ state: GridPinch) -> CGFloat {
        let geometry = ReviewGridLayout.Zoom(columns: state.shownColumns, fit: state.columns)
        let anchorY = gridAnchorContentY(state, geometry)
        let inset = collectionView.adjustedContentInset
        let top = inset.top
        let bottom = collectionView.bounds.height - inset.bottom
        let y = max(state.location.y, bottom - (gridLayout.contentHeight(geometry) - anchorY))
        return min(y, top + anchorY)
    }

    private func gridAnchorContentY(_ state: GridPinch, _ geometry: ReviewGridLayout.Zoom) -> CGFloat {
        let index = min(state.anchorIndex, max(gridLayout.itemCount - 1, 0))
        let frame = gridLayout.frame(at: index, geometry)
        return frame.minY + state.anchorUnit.y * frame.height
    }

    /// A still image of the grid as laid out now.
    private func gridSnapshot() -> UIView? {
        let size = collectionView.bounds.size
        guard size.width > 0, size.height > 0 else { return nil }
        let format = UIGraphicsImageRendererFormat.preferred()
        format.scale = min(2, view.traitCollection.displayScale)
        let image = UIGraphicsImageRenderer(size: size, format: format).image { _ in
            collectionView.drawHierarchy(in: CGRect(origin: .zero, size: size), afterScreenUpdates: false)
        }
        return UIImageView(image: image)
    }

    /// Lays the grid out for the pinch and scrolls so the anchor photo's row sits at the fingers.
    /// A fading-out still of the previous column count follows along: it's scaled from the left
    /// edge by how much the tiles have grown since, keeping its anchor row level with the new one.
    private func applyGridPinch() {
        guard let state = gridPinch else { return }
        let geometry = ReviewGridLayout.Zoom(columns: state.shownColumns, fit: state.columns)
        let anchorY = gridAnchorContentY(state, geometry)
        let screenY = gridAnchorScreenY(state)
        let columnsChanged = gridLayout.current.columns != geometry.columns
        Self.withoutAnimation {
            gridLayout.zoom = geometry
            collectionView.contentOffset = CGPoint(x: collectionView.contentOffset.x, y: anchorY - screenY)
            collectionView.layoutIfNeeded()
        }
        if columnsChanged { updateVisibleGridColumns() }
        if let fade = gridFade {
            let scale = fade.columns / state.columns
            // displayed(p) = (scale * p.x, screenY + scale * (p.y - fade.anchorY)), as a transform about the centre.
            let center = CGPoint(x: collectionView.bounds.width / 2, y: collectionView.bounds.height / 2)
            fade.view.transform = CGAffineTransform(
                a: scale, b: 0, c: 0, d: scale,
                tx: (scale - 1) * center.x,
                ty: screenY - scale * fade.anchorY + (scale - 1) * center.y
            )
        }
    }

    /// Runs `body` with UIKit and Core Animation implicit animations off, so a column change or
    /// scroll mid-pinch can't turn into cells flying to their new places.
    private static func withoutAnimation(_ body: () -> Void) {
        UIView.performWithoutAnimation {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            body()
            CATransaction.commit()
        }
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
        if filterPreview != nil { resetFilterPan() }
        // A tab tap can arrive while the pinch is settling, when reloads are deferred.
        finishGridSettle()
        defer { updateContentPopGesture() }
        if let anchor = positionAnchor() { filterPositions[filter] = anchor }
        let ids = Set(((try? store.listPhotos(filter: newFilter.dto)) ?? []).map(\.id))
        let mapped = mappedAnchor(for: newFilter, ids: ids)
        filter = newFilter
        filterBar.filter = newFilter
        reload(animated: false, keepingPositionOf: mapped)
        if mapped == nil {
            collectionView.setContentOffset(CGPoint(x: 0, y: -collectionView.adjustedContentInset.top), animated: false)
        }
    }

    private func mappedAnchor(for newFilter: ReviewFilter, ids newIds: Set<String>) -> (id: String, offset: CGFloat)? {
        let anchor = positionAnchor()
        // Coming back to a filter restores where it was left. A first visit (or one whose saved
        // photo has left the filter) keeps the same moment in the shoot on screen: the anchor
        // itself, or the nearest photo that survives the filter.
        var mapped: (id: String, offset: CGFloat)?
        if let saved = filterPositions[newFilter],
           newIds.contains(saved.id) || (newFilter == .all && pendingPhotoIds.contains(saved.id)) {
            mapped = saved
        } else if let anchor {
            if newFilter == .all || newIds.contains(anchor.id) {
                mapped = anchor
            } else {
                let fullOrder = filter == .all ? orderedIds : ((try? store.listPhotos(filter: .all)) ?? []).map(\.id)
                guard let start = fullOrder.firstIndex(of: anchor.id) else { return nil }
                let after = fullOrder[start...].first(where: newIds.contains)
                let before = fullOrder[..<start].last(where: newIds.contains)
                if let id = after ?? before { mapped = (id, anchor.offset) }
            }
        }
        return mapped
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
        restore(anchor: anchor, at: indexPath, in: collectionView)
    }

    private func restore(anchor: (id: String, offset: CGFloat), at indexPath: IndexPath, in collectionView: UICollectionView) {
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
    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        prewarmGridLevels()
    }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
        if !decelerate { prewarmGridLevels() }
    }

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

extension ReviewViewController: UICollectionViewDataSourcePrefetching {
    func collectionView(_ collectionView: UICollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
        let list = indexPaths.compactMap { dataSource.itemIdentifier(for: $0).flatMap { photos[$0] } }
        // Warm the first frame only. Speculative proxy decodes delay visible thumbnails.
        prefetchThumbnails(list)
    }

    func collectionView(_ collectionView: UICollectionView, cancelPrefetchingForItemsAt indexPaths: [IndexPath]) {
        let ids = indexPaths.compactMap { dataSource.itemIdentifier(for: $0) }
        store.renditions.cancelPrefetch(photoIds: ids)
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
