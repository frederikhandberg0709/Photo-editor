import UIKit

protocol PhotoViewerDelegate: AnyObject {
    /// The grid image view showing `photoId`, scrolled into view, used as the zoom origin/target.
    func photoViewer(_ viewer: PhotoViewerViewController, sourceImageViewFor photoId: String) -> UIImageView?
}

/// Full-screen photo viewer in the style of the Photos app: zooms out of the tapped grid cell,
/// pages horizontally between photos, pinch/double-tap zoom with pan, tap to hide chrome, and
/// swipe down to shrink back into the grid.
final class PhotoViewerViewController: UIViewController {
    weak var delegate: PhotoViewerDelegate?

    private let store: PhotoStore
    private let photos: [PhotoItemDto]
    private let initialPlaceholder: UIImage?
    private let initialIndex: Int
    private(set) var currentIndex: Int

    let backgroundView = UIView()
    private var collectionView: UICollectionView!
    private let layout = UICollectionViewFlowLayout()
    private let topBar = UIView()
    private let titleSurface = Glass.makeSurface(cornerRadius: 22)
    private let titleLabel = UILabel()
    private let subtitleLabel = UILabel()
    private let closeButton = Glass.makeButton(title: nil, systemImage: "xmark")
    private let dismissPan = UIPanGestureRecognizer()
    private let transitionController = PhotoZoomTransitionController()

    private var isChromeHidden = false
    private var didScrollToInitial = false
    private var pagesHiddenForTransition = false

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
        guard let cell = collectionView.cellForItem(at: IndexPath(item: currentIndex, section: 0)) as? ZoomingPhotoCell else { return nil }
        return cell.imageView
    }

    /// Hides the pages while the transition snapshot is animating.
    func setPagesHidden(_ hidden: Bool) {
        pagesHiddenForTransition = hidden
        collectionView.isHidden = hidden
    }

    func setChromeAlpha(_ alpha: CGFloat) {
        topBar.alpha = isChromeHidden ? 0 : alpha
    }

    override var prefersStatusBarHidden: Bool { isChromeHidden }
    override var prefersHomeIndicatorAutoHidden: Bool { isChromeHidden }
    override var preferredStatusBarUpdateAnimation: UIStatusBarAnimation { .fade }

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
        collectionView.register(ZoomingPhotoCell.self, forCellWithReuseIdentifier: ZoomingPhotoCell.reuseIdentifier)
        view.addSubview(collectionView)

        dismissPan.addTarget(self, action: #selector(handleDismissPan(_:)))
        dismissPan.delegate = self
        view.addGestureRecognizer(dismissPan)
        collectionView.panGestureRecognizer.require(toFail: dismissPan)

        configureTopBar()
        updateTitle()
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

        [closeButton, titleSurface].forEach {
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

            titleSurface.centerXAnchor.constraint(equalTo: topBar.centerXAnchor),
            titleSurface.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            titleSurface.heightAnchor.constraint(equalToConstant: 44),
            titleSurface.leadingAnchor.constraint(greaterThanOrEqualTo: closeButton.trailingAnchor, constant: AppTheme.Spacing.s),
            titleSurface.trailingAnchor.constraint(lessThanOrEqualTo: topBar.trailingAnchor, constant: -52),
            titleStack.centerYAnchor.constraint(equalTo: titleSurface.contentView.centerYAnchor),
            titleStack.leadingAnchor.constraint(equalTo: titleSurface.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            titleStack.trailingAnchor.constraint(equalTo: titleSurface.contentView.trailingAnchor, constant: -AppTheme.Spacing.l),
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
        })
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

    private func toggleChrome() {
        isChromeHidden.toggle()
        UIView.animate(withDuration: 0.2) {
            self.topBar.alpha = self.isChromeHidden ? 0 : 1
            self.setNeedsStatusBarAppearanceUpdate()
        }
        setNeedsUpdateOfHomeIndicatorAutoHidden()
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
            UIView.animate(withDuration: 0.15) { self.topBar.alpha = 0 }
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
                    self.topBar.alpha = self.isChromeHidden ? 0 : 1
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

extension PhotoViewerViewController: UICollectionViewDataSource, UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        photos.count
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ZoomingPhotoCell.reuseIdentifier, for: indexPath) as! ZoomingPhotoCell
        cell.installDismissDependency(dismissPan)
        let photo = photos[indexPath.item]
        let placeholder = indexPath.item == initialIndex ? initialPlaceholder : nil
        cell.configure(with: photo, placeholder: placeholder, store: store)
        cell.onSingleTap = { [weak self] in self?.toggleChrome() }
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, didEndDisplaying cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        // Pages that scroll away reset their zoom, like Photos.
        (cell as? ZoomingPhotoCell)?.layoutForImage()
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        guard scrollView === collectionView, scrollView.bounds.width > 0, !pagesHiddenForTransition else { return }
        let index = Int((scrollView.contentOffset.x / scrollView.bounds.width).rounded())
        let clamped = min(max(0, index), photos.count - 1)
        if clamped != currentIndex {
            currentIndex = clamped
            updateTitle()
        }
    }
}
