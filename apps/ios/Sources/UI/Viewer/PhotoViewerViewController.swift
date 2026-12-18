import UIKit

protocol PhotoViewerDelegate: AnyObject {
    /// The grid image view showing `photoId`, scrolled into view, used as the zoom origin/target.
    func photoViewer(_ viewer: PhotoViewerViewController, sourceImageViewFor photoId: String) -> UIImageView?
    /// The loupe settled on another photo.
    func photoViewer(_ viewer: PhotoViewerViewController, didShowPhoto photoId: String)
    /// Flag / Unflag was requested; the delegate updates `photo-core` and calls `setFlagged`.
    func photoViewer(_ viewer: PhotoViewerViewController, didToggleFlagFor photoId: String)
    /// Edit was requested for `photoId` (open or focus its Edit tab).
    func photoViewer(_ viewer: PhotoViewerViewController, didRequestEditFor photoId: String)
    func photoViewerDidDismiss(_ viewer: PhotoViewerViewController)
}

/// Full-screen focus loupe: zooms out of the tapped grid cell, pages horizontally between
/// photos, double-tap toggles instantly between Fit and true 100% (1:1 pixel), floating Liquid
/// Glass **Flag** / **Edit** pill, tap to hide chrome, swipe down to shrink back into the grid.
///
/// Keyboard: ← / → previous/next, F flag, E edit, Z 100% zoom, Esc close.
final class PhotoViewerViewController: UIViewController {
    weak var delegate: PhotoViewerDelegate?

    private let store: PhotoStore
    private let photos: [PhotoItemDto]
    private let initialPlaceholder: UIImage?
    private let initialIndex: Int
    private(set) var currentIndex: Int
    /// Flag state changed while the loupe is open (the `photos` snapshot is immutable).
    private var flagOverrides: [String: Bool] = [:]

    let backgroundView = UIView()
    private var collectionView: UICollectionView!
    private let layout = UICollectionViewFlowLayout()
    private let topBar = UIView()
    private let titleSurface = Glass.makeSurface(cornerRadius: 22)
    private let titleLabel = UILabel()
    private let subtitleLabel = UILabel()
    private let closeButton = Glass.makeButton(title: nil, systemImage: "xmark")
    private let zoomChip = Glass.makeSurface(cornerRadius: 22, interactive: true)
    private let zoomLabel = UILabel()
    private let actionContainer = Glass.makeContainer(spacing: AppTheme.Spacing.s)
    private let flagButton = Glass.makeButton(title: "Flag", systemImage: "flag")
    private let editButton = Glass.makeButton(title: "Edit", systemImage: "slider.horizontal.3")
    private let dismissPan = UIPanGestureRecognizer()
    private let transitionController = PhotoZoomTransitionController()

    private var isChromeHidden = false
    private var didScrollToInitial = false
    private var pagesHiddenForTransition = false
    private var fullResolutionWork: DispatchWorkItem?
    private var displayPixelSize: CGFloat = 2048

    init(store: PhotoStore, photos: [PhotoItemDto], startIndex: Int, placeholder: UIImage?) {
        self.store = store
        self.photos = photos
        self.initialIndex = min(max(0, startIndex), max(0, photos.count - 1))
        self.currentIndex = initialIndex
        self.initialPlaceholder = placeholder
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .overFullScreen
        modalPresentationCapturesStatusBarAppearance = true
        transitioningDelegate = transitionController
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    var currentPhotoId: String? {
        photos.indices.contains(currentIndex) ? photos[currentIndex].id : nil
    }

    /// The zoomable image view of the visible page (zoom transition endpoint).
    var currentImageView: UIImageView? {
        currentCell?.imageView
    }

    func isFlagged(_ photo: PhotoItemDto) -> Bool {
        flagOverrides[photo.id] ?? photo.isFlagged
    }

    /// Records the new flag state from `photo-core` and refreshes the pill.
    func setFlagged(_ isFlagged: Bool, for photoId: String) {
        flagOverrides[photoId] = isFlagged
        if photoId == currentPhotoId {
            updateActions()
            UIImpactFeedbackGenerator(style: isFlagged ? .medium : .light).impactOccurred()
            UIAccessibility.post(notification: .announcement, argument: isFlagged ? "Flagged" : "Unflagged")
        }
    }

    /// Hides the pages while the transition snapshot is animating.
    func setPagesHidden(_ hidden: Bool) {
        pagesHiddenForTransition = hidden
        collectionView.isHidden = hidden
    }

    func setChromeAlpha(_ alpha: CGFloat) {
        let value = isChromeHidden ? 0 : alpha
        topBar.alpha = value
        actionContainer.alpha = value
    }

    override var prefersStatusBarHidden: Bool { isChromeHidden }
    override var prefersHomeIndicatorAutoHidden: Bool { isChromeHidden }
    override var preferredStatusBarUpdateAnimation: UIStatusBarAnimation { .fade }
    override var canBecomeFirstResponder: Bool { true }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .clear
        backgroundView.backgroundColor = AppTheme.canvasBackdrop
        backgroundView.frame = view.bounds
        backgroundView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(backgroundView)

        layout.scrollDirection = .horizontal
        layout.minimumLineSpacing = 0
        layout.minimumInteritemSpacing = 0
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: layout)
        collectionView.backgroundColor = .clear
        collectionView.isPagingEnabled = true
        collectionView.showsHorizontalScrollIndicator = false
        collectionView.contentInsetAdjustmentBehavior = .never
        collectionView.dataSource = self
        collectionView.delegate = self
        collectionView.prefetchDataSource = self
        collectionView.register(ZoomingPhotoCell.self, forCellWithReuseIdentifier: ZoomingPhotoCell.reuseIdentifier)
        view.addSubview(collectionView)

        dismissPan.addTarget(self, action: #selector(handleDismissPan(_:)))
        dismissPan.delegate = self
        view.addGestureRecognizer(dismissPan)
        collectionView.panGestureRecognizer.require(toFail: dismissPan)

        configureTopBar()
        configureActions()
        updateDisplayPixelSize()
        updateTitle()
        updateActions()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        becomeFirstResponder()
        scheduleFullResolutionLoad()
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        if isBeingDismissed || presentingViewController == nil {
            fullResolutionWork?.cancel()
            collectionView.visibleCells.forEach { ($0 as? ZoomingPhotoCell)?.releaseFullResolution() }
            delegate?.photoViewerDidDismiss(self)
        }
    }

    override func didReceiveMemoryWarning() {
        super.didReceiveMemoryWarning()
        for cell in collectionView.visibleCells {
            guard let cell = cell as? ZoomingPhotoCell, cell.photoId != currentPhotoId || !cell.isZoomedIn else { continue }
            cell.releaseFullResolution()
        }
    }

    private func configureTopBar() {
        topBar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(topBar)

        closeButton.accessibilityLabel = "Close"
        closeButton.addAction(UIAction { [weak self] _ in self?.dismiss(animated: true) }, for: .primaryActionTriggered)

        titleLabel.font = AppTheme.Font.control
        titleLabel.textColor = AppTheme.textPrimary
        titleLabel.textAlignment = .center
        titleLabel.lineBreakMode = .byTruncatingMiddle
        subtitleLabel.font = AppTheme.Font.readout
        subtitleLabel.textColor = AppTheme.textSecondary
        subtitleLabel.textAlignment = .center
        let titleStack = UIStackView(arrangedSubviews: [titleLabel, subtitleLabel])
        titleStack.axis = .vertical
        titleStack.alignment = .center
        titleStack.spacing = 0
        titleStack.translatesAutoresizingMaskIntoConstraints = false
        titleSurface.contentView.addSubview(titleStack)

        // Zoom readout (`Fit` / `100%`); tapping toggles the focus zoom around the centre.
        zoomLabel.font = UIFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold)
        zoomLabel.textColor = AppTheme.textPrimary
        zoomLabel.textAlignment = .center
        zoomLabel.translatesAutoresizingMaskIntoConstraints = false
        zoomChip.contentView.addSubview(zoomLabel)
        zoomChip.isAccessibilityElement = true
        zoomChip.accessibilityTraits = .button
        zoomChip.accessibilityHint = "Toggles between fit to screen and 100 percent"
        zoomChip.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(toggleFocusZoom)))

        [closeButton, titleSurface, zoomChip].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            topBar.addSubview($0)
        }
        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            topBar.topAnchor.constraint(equalTo: safe.topAnchor, constant: AppTheme.Spacing.xs),
            topBar.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            topBar.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            topBar.heightAnchor.constraint(equalToConstant: 48),

            closeButton.leadingAnchor.constraint(equalTo: topBar.leadingAnchor),
            closeButton.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            closeButton.widthAnchor.constraint(equalToConstant: 44),
            closeButton.heightAnchor.constraint(equalToConstant: 44),

            zoomChip.trailingAnchor.constraint(equalTo: topBar.trailingAnchor),
            zoomChip.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            zoomChip.widthAnchor.constraint(equalToConstant: 64),
            zoomChip.heightAnchor.constraint(equalToConstant: 44),
            zoomLabel.centerXAnchor.constraint(equalTo: zoomChip.contentView.centerXAnchor),
            zoomLabel.centerYAnchor.constraint(equalTo: zoomChip.contentView.centerYAnchor),

            titleSurface.centerXAnchor.constraint(equalTo: topBar.centerXAnchor),
            titleSurface.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            titleSurface.heightAnchor.constraint(equalToConstant: 44),
            titleSurface.leadingAnchor.constraint(greaterThanOrEqualTo: closeButton.trailingAnchor, constant: AppTheme.Spacing.s),
            titleSurface.trailingAnchor.constraint(lessThanOrEqualTo: zoomChip.leadingAnchor, constant: -AppTheme.Spacing.s),
            titleStack.centerYAnchor.constraint(equalTo: titleSurface.contentView.centerYAnchor),
            titleStack.leadingAnchor.constraint(equalTo: titleSurface.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            titleStack.trailingAnchor.constraint(equalTo: titleSurface.contentView.trailingAnchor, constant: -AppTheme.Spacing.l),
        ])
    }

    private func configureActions() {
        flagButton.addAction(UIAction { [weak self] _ in self?.toggleFlag() }, for: .primaryActionTriggered)
        editButton.addAction(UIAction { [weak self] _ in self?.requestEdit() }, for: .primaryActionTriggered)

        let stack = UIStackView(arrangedSubviews: [flagButton, editButton])
        stack.axis = .horizontal
        stack.spacing = AppTheme.Spacing.s
        stack.translatesAutoresizingMaskIntoConstraints = false
        actionContainer.contentView.addSubview(stack)
        actionContainer.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(actionContainer)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: actionContainer.contentView.topAnchor),
            stack.bottomAnchor.constraint(equalTo: actionContainer.contentView.bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: actionContainer.contentView.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: actionContainer.contentView.trailingAnchor),
            flagButton.heightAnchor.constraint(greaterThanOrEqualToConstant: AppTheme.minimumTouchTarget),
            flagButton.widthAnchor.constraint(greaterThanOrEqualToConstant: 116),
            editButton.heightAnchor.constraint(equalTo: flagButton.heightAnchor),
            actionContainer.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            actionContainer.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -AppTheme.Spacing.m),
        ])
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        // Widen the pager so pages are separated by a gap while swiping (like Photos).
        let frame = view.bounds.insetBy(dx: -ZoomingPhotoCell.pageGap / 2, dy: 0)
        if collectionView.frame != frame {
            collectionView.frame = frame
            layout.itemSize = frame.size
            layout.invalidateLayout()
            collectionView.layoutIfNeeded()
            scrollToCurrent()
        }
        if !didScrollToInitial {
            didScrollToInitial = true
            scrollToCurrent()
            collectionView.layoutIfNeeded()
        }
    }

    override func viewWillTransition(to size: CGSize, with coordinator: UIViewControllerTransitionCoordinator) {
        let index = currentIndex
        super.viewWillTransition(to: size, with: coordinator)
        coordinator.animate(alongsideTransition: { _ in
            self.currentIndex = index
            self.view.setNeedsLayout()
            self.view.layoutIfNeeded()
            self.scrollToCurrent()
        }, completion: { _ in
            self.updateDisplayPixelSize()
            self.updateZoomReadout()
        })
    }

    private func updateDisplayPixelSize() {
        let scale = view.window?.screen.scale ?? traitCollection.displayScale
        let bounds = view.window?.screen.bounds.size ?? view.bounds.size
        // Long screen edge in pixels, in 128 px steps so cache keys stay stable.
        displayPixelSize = (max(bounds.width, bounds.height, 320) * max(scale, 1) / 128).rounded(.up) * 128
    }

    private func scrollToCurrent() {
        guard collectionView.bounds.width > 0 else { return }
        collectionView.contentOffset = CGPoint(x: CGFloat(currentIndex) * collectionView.bounds.width, y: 0)
    }

    private func updateTitle() {
        guard photos.indices.contains(currentIndex) else { return }
        titleLabel.text = photos[currentIndex].fileName
        subtitleLabel.text = "\((currentIndex + 1).formatted()) of \(photos.count.formatted())"
    }

    private func updateActions() {
        guard photos.indices.contains(currentIndex) else { return }
        let photo = photos[currentIndex]
        let flagged = isFlagged(photo)
        // Photos still being imported aren't in the catalog yet.
        let isCommitted = flagOverrides[photo.id] != nil || store.photo(id: photo.id) != nil

        if var config = flagButton.configuration {
            config.title = flagged ? "Flagged" : "Flag"
            config.image = UIImage(systemName: flagged ? "flag.fill" : "flag")
            config.baseForegroundColor = flagged ? AppTheme.flagSelect : AppTheme.textPrimary
            flagButton.configuration = config
        }
        flagButton.accessibilityLabel = flagged ? "Unflag" : "Flag as Select"
        flagButton.accessibilityValue = flagged ? "Flagged" : nil
        flagButton.isEnabled = isCommitted
        editButton.isEnabled = isCommitted && !photo.isMissing
    }

    private func updateZoomReadout() {
        let text = currentCell?.zoomReadout ?? "Fit"
        guard zoomLabel.text != text else { return }
        zoomLabel.text = text
        zoomChip.accessibilityLabel = text == "Fit" ? "Zoom, fit to screen" : "Zoom \(text)"
    }

    private func toggleChrome() {
        isChromeHidden.toggle()
        UIView.animate(withDuration: 0.2) {
            self.setChromeAlpha(1)
            self.setNeedsStatusBarAppearanceUpdate()
        }
        setNeedsUpdateOfHomeIndicatorAutoHidden()
    }

    // MARK: - Actions

    private func toggleFlag() {
        guard let id = currentPhotoId, flagButton.isEnabled else { return }
        delegate?.photoViewer(self, didToggleFlagFor: id)
    }

    private func requestEdit() {
        guard let id = currentPhotoId, editButton.isEnabled else { return }
        delegate?.photoViewer(self, didRequestEditFor: id)
    }

    @objc private func toggleFocusZoom() {
        currentCell?.toggleFocusZoom()
    }

    private func page(by delta: Int) {
        let target = currentIndex + delta
        guard photos.indices.contains(target), collectionView.bounds.width > 0 else { return }
        currentCell?.layoutForImage()
        collectionView.setContentOffset(CGPoint(x: CGFloat(target) * collectionView.bounds.width, y: 0), animated: true)
    }

    override var keyCommands: [UIKeyCommand]? {
        let commands: [(String, UIKeyModifierFlags, Selector, String)] = [
            (UIKeyCommand.inputLeftArrow, [], #selector(keyPrevious), "Previous Photo"),
            (UIKeyCommand.inputRightArrow, [], #selector(keyNext), "Next Photo"),
            ("f", [], #selector(keyFlag), "Flag / Unflag"),
            ("e", [], #selector(keyEdit), "Edit"),
            ("z", [], #selector(toggleFocusZoom), "Toggle 100% Zoom"),
            (UIKeyCommand.inputEscape, [], #selector(keyClose), "Close"),
        ]
        return commands.map { input, modifiers, action, title in
            let command = UIKeyCommand(title: title, action: action, input: input, modifierFlags: modifiers)
            command.wantsPriorityOverSystemBehavior = true
            return command
        }
    }

    @objc private func keyPrevious() { page(by: -1) }
    @objc private func keyNext() { page(by: 1) }
    @objc private func keyFlag() { toggleFlag() }
    @objc private func keyEdit() { requestEdit() }
    @objc private func keyClose() { dismiss(animated: true) }

    // MARK: - Full resolution

    /// Decodes the settled page at full resolution shortly after paging stops, so a double-tap
    /// usually lands on sharp 1:1 pixels straight away.
    private func scheduleFullResolutionLoad() {
        fullResolutionWork?.cancel()
        let index = currentIndex
        let work = DispatchWorkItem { [weak self] in
            guard let self, self.currentIndex == index, !self.collectionView.isDragging, !self.collectionView.isDecelerating else { return }
            self.currentCell?.loadFullResolution()
        }
        fullResolutionWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: work)
    }

    // MARK: - Swipe down to dismiss

    private var currentCell: ZoomingPhotoCell? {
        collectionView.cellForItem(at: IndexPath(item: currentIndex, section: 0)) as? ZoomingPhotoCell
    }

    @objc private func handleDismissPan(_ gesture: UIPanGestureRecognizer) {
        guard let cell = currentCell else { return }
        let translation = gesture.translation(in: view)
        let progress = min(1, max(0, translation.y / (view.bounds.height * 0.5)))
        switch gesture.state {
        case .began:
            // Fade the glass chrome once; updating glass alpha every frame makes UIKit's
            // glass effect re-render repeatedly ("tried to update multiple times per frame").
            UIView.animate(withDuration: 0.15) {
                self.topBar.alpha = 0
                self.actionContainer.alpha = 0
            }
        case .changed:
            let scale = 1 - progress * 0.4
            cell.scrollView.transform = CGAffineTransform(translationX: translation.x, y: translation.y).scaledBy(x: scale, y: scale)
            backgroundView.alpha = 1 - progress
        case .ended, .cancelled:
            let velocity = gesture.velocity(in: view)
            if gesture.state == .ended, velocity.y > 900 || (progress > 0.12 && velocity.y > -200) {
                dismiss(animated: true)
            } else {
                UIView.animate(withDuration: 0.35, delay: 0, usingSpringWithDamping: 0.85, initialSpringVelocity: 0, options: [.allowUserInteraction]) {
                    cell.scrollView.transform = .identity
                    self.backgroundView.alpha = 1
                    self.setChromeAlpha(1)
                }
            }
        default:
            break
        }
    }
}

extension PhotoViewerViewController: UIGestureRecognizerDelegate {
    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard gestureRecognizer === dismissPan else { return true }
        guard let cell = currentCell, !cell.isZoomedIn, !collectionView.isDecelerating else { return false }
        let velocity = dismissPan.velocity(in: view)
        return velocity.y > 0 && velocity.y > abs(velocity.x) * 1.2
    }
}

extension PhotoViewerViewController: UICollectionViewDataSource, UICollectionViewDelegate, UICollectionViewDataSourcePrefetching {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        photos.count
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ZoomingPhotoCell.reuseIdentifier, for: indexPath) as! ZoomingPhotoCell
        cell.installDismissDependency(dismissPan)
        let photo = photos[indexPath.item]
        let placeholder = indexPath.item == initialIndex ? initialPlaceholder : nil
        cell.configure(with: photo, placeholder: placeholder, store: store, displayPixelSize: displayPixelSize)
        cell.onSingleTap = { [weak self] in self?.toggleChrome() }
        cell.onZoomChange = { [weak self, weak cell] in
            guard let self, let cell, cell.photoId == self.currentPhotoId else { return }
            self.updateZoomReadout()
        }
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
        let list = indexPaths.compactMap { photos.indices.contains($0.item) ? photos[$0.item] : nil }
        store.loupeImages.prefetchDisplayImages(for: list, maxPixelSize: displayPixelSize)
    }

    func collectionView(_ collectionView: UICollectionView, cancelPrefetchingForItemsAt indexPaths: [IndexPath]) {
        store.loupeImages.cancelPrefetch(photoIds: indexPaths.compactMap { photos.indices.contains($0.item) ? photos[$0.item].id : nil })
    }

    func collectionView(_ collectionView: UICollectionView, didEndDisplaying cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        // Pages that scroll away reset their zoom (like Photos) and free full-resolution pixels.
        guard let cell = cell as? ZoomingPhotoCell else { return }
        cell.releaseFullResolution()
        cell.layoutForImage()
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        guard scrollView === collectionView, scrollView.bounds.width > 0, !pagesHiddenForTransition else { return }
        let index = Int((scrollView.contentOffset.x / scrollView.bounds.width).rounded())
        let clamped = min(max(0, index), photos.count - 1)
        if clamped != currentIndex {
            currentIndex = clamped
            fullResolutionWork?.cancel()
            updateTitle()
            updateActions()
            updateZoomReadout()
            if let id = currentPhotoId { delegate?.photoViewer(self, didShowPhoto: id) }
        }
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        guard scrollView === collectionView else { return }
        scheduleFullResolutionLoad()
    }

    func scrollViewDidEndScrollingAnimation(_ scrollView: UIScrollView) {
        guard scrollView === collectionView else { return }
        scheduleFullResolutionLoad()
    }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
        guard scrollView === collectionView, !decelerate else { return }
        scheduleFullResolutionLoad()
    }
}
