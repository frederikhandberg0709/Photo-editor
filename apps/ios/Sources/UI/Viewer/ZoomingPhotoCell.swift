import UIKit

/// One full-screen loupe page: pinch/pan zoom via `UIScrollView`, double-tap springs smoothly
/// between Fit and true 100% (1:1 pixel) centred on the tap point.
///
/// Image tiers, sharpest last, all with the photo's edits applied: grid thumbnail (instant) →
/// screen-sized display image → full-resolution tiles (`TiledImageView`), decoded only for the
/// page being inspected.
final class ZoomingPhotoCell: UICollectionViewCell, UIScrollViewDelegate {
    static let reuseIdentifier = "ZoomingPhotoCell"
    /// Horizontal gap between pages (the paging collection view is widened by this amount).
    static let pageGap: CGFloat = 20

    let scrollView = UIScrollView()
    let imageView = UIImageView()
    var onSingleTap: (() -> Void)?
    /// Called whenever the zoom scale changes (HUD readout).
    var onZoomChange: (() -> Void)?

    private(set) var photoId: String?
    private var photo: PhotoItemDto?
    /// Full-resolution size of the edited (cropped) frame; read once per configure because the
    /// zoom readout asks for it every frame.
    private var editedPixelSize: CGSize?
    private weak var store: PhotoStore?
    private var thumbnailTicket: RenditionTicket?
    private var displayOperation: Operation?
    private var fullResolutionOperation: Operation?
    private var tiledView: TiledImageView?
    private var hasDisplayImage = false
    private var lastLayoutSize: CGSize = .zero
    private var gestureDependenciesInstalled = false
    private var zoomLink: CADisplayLink?
    private var zoomAnimation: ZoomAnimation?

    override init(frame: CGRect) {
        super.init(frame: frame)
        scrollView.delegate = self
        scrollView.showsVerticalScrollIndicator = false
        scrollView.showsHorizontalScrollIndicator = false
        scrollView.decelerationRate = .fast
        scrollView.contentInsetAdjustmentBehavior = .never
        scrollView.bouncesZoom = true
        contentView.addSubview(scrollView)

        imageView.contentMode = .scaleAspectFit
        imageView.accessibilityIgnoresInvertColors = true
        imageView.clipsToBounds = true
        scrollView.addSubview(imageView)

        let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap(_:)))
        doubleTap.numberOfTapsRequired = 2
        scrollView.addGestureRecognizer(doubleTap)
        let singleTap = UITapGestureRecognizer(target: self, action: #selector(handleSingleTap))
        singleTap.require(toFail: doubleTap)
        scrollView.addGestureRecognizer(singleTap)
        isAccessibilityElement = true
        accessibilityTraits = .image
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        stopZoomAnimation()
        cancelLoads()
        releaseFullResolution()
        imageView.image = nil
        hasDisplayImage = false
        photoId = nil
        photo = nil
        editedPixelSize = nil
        onZoomChange = nil
        scrollView.transform = .identity
        scrollView.zoomScale = 1
    }

    /// Makes the page's scroll pan wait for the viewer's swipe-down-to-dismiss recognizer.
    func installDismissDependency(_ dismissPan: UIGestureRecognizer) {
        guard !gestureDependenciesInstalled else { return }
        gestureDependenciesInstalled = true
        scrollView.panGestureRecognizer.require(toFail: dismissPan)
    }

    func configure(with photo: PhotoItemDto, placeholder: UIImage?, store: PhotoStore, displayPixelSize: CGFloat) {
        self.photo = photo
        self.store = store
        editedPixelSize = store.loupeImages.editedPixelSize(for: photo)
        photoId = photo.id
        accessibilityLabel = photo.fileName
        let id = photo.id

        if let cached = store.loupeImages.cachedDisplayImage(for: photo, maxPixelSize: displayPixelSize) {
            hasDisplayImage = true
            setImage(cached)
            return
        }
        if let placeholder {
            setImage(placeholder)
        } else {
            thumbnailTicket = store.renditions.requestEdited(photo, priority: .immediate, maxPixelSize: PhotoStore.minimumThumbnailLongEdgePxCG) { [weak self] image in
                guard let self, self.photoId == id, !self.hasDisplayImage, let image else { return }
                self.setImage(image)
            }
        }
        displayOperation = store.loupeImages.loadDisplayImage(for: photo, maxPixelSize: displayPixelSize) { [weak self] image in
            guard let self, self.photoId == id, let image else { return }
            self.hasDisplayImage = true
            self.thumbnailTicket?.cancel()
            self.setImage(image)
        }
    }

    private func cancelLoads() {
        thumbnailTicket?.cancel()
        thumbnailTicket = nil
        displayOperation?.cancel()
        displayOperation = nil
    }

    private func setImage(_ image: UIImage) {
        let previous = imageView.image?.size
        imageView.image = image
        let aspectChanged = previous.map { abs($0.width / max($0.height, 1) - image.size.width / max(image.size.height, 1)) > 0.01 } ?? true
        if aspectChanged {
            layoutForImage()
        }
    }

    // MARK: - Full resolution (1:1 focus check)

    var hasFullResolution: Bool { tiledView != nil }

    /// Starts decoding the full-resolution frame for this page (idempotent).
    func loadFullResolution() {
        guard tiledView == nil, fullResolutionOperation == nil, let photo, !photo.isMissing, let store else { return }
        let id = photo.id
        fullResolutionOperation = store.loupeImages.loadFullResolution(for: photo) { [weak self] image in
            guard let self, self.photoId == id else { return }
            self.fullResolutionOperation = nil
            guard let image else { return }
            self.installFullResolution(image)
        }
    }

    /// Frees the full-resolution bitmap (page scrolled away or memory pressure).
    func releaseFullResolution() {
        fullResolutionOperation?.cancel()
        fullResolutionOperation = nil
        tiledView?.removeFromSuperview()
        tiledView = nil
    }

    private func installFullResolution(_ image: CGImage) {
        tiledView?.removeFromSuperview()
        let oneToOne = LoupeZoomMath.oneToOneScale(
            imagePixelSize: CGSize(width: image.width, height: image.height),
            fittedSize: imageView.bounds.size,
            screenScale: screenScale
        )
        let tiled = TiledImageView(image: image, levelsOfDetailBias: LoupeZoomMath.tiledLevelsOfDetailBias(oneToOne: oneToOne))
        tiled.frame = imageView.bounds
        tiled.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        tiled.isHidden = !isZoomedIn
        imageView.addSubview(tiled)
        tiledView = tiled
        scrollView.maximumZoomScale = max(scrollView.zoomScale, LoupeZoomMath.maximumScale(oneToOne: oneToOne))
        onZoomChange?()
    }

    // MARK: - Zoom

    var isZoomedIn: Bool {
        scrollView.zoomScale > scrollView.minimumZoomScale + 0.01
    }

    private var screenScale: CGFloat {
        window?.screen.scale ?? traitCollection.displayScale
    }

    /// Pixel size of the sharpest source for this page (full-res once loaded, else catalog size).
    private var imagePixelSize: CGSize {
        if let image = tiledView?.image {
            return CGSize(width: image.width, height: image.height)
        }
        if let editedPixelSize {
            return editedPixelSize
        }
        if let photo, photo.width > 0, photo.height > 0 {
            return CGSize(width: Int(photo.width), height: Int(photo.height))
        }
        let size = imageView.image?.size ?? .zero
        let scale = imageView.image?.scale ?? 1
        return CGSize(width: size.width * scale, height: size.height * scale)
    }

    /// Zoom scale at which one photo pixel maps to one screen pixel.
    var oneToOneScale: CGFloat {
        LoupeZoomMath.oneToOneScale(imagePixelSize: imagePixelSize, fittedSize: imageView.bounds.size, screenScale: screenScale)
    }

    var zoomReadout: String {
        LoupeZoomMath.readout(zoomScale: scrollView.zoomScale, oneToOne: oneToOneScale)
    }

    /// Fit ↔ 100% with a Photos-style spring: the tapped pixel glides to the middle of the
    /// screen while the zoom scale animates. `point` is in `imageView` coordinates.
    func toggleFocusZoom(at point: CGPoint? = nil) {
        let bounds = imageView.bounds
        let viewport = scrollView.bounds.size
        guard bounds.width > 0, bounds.height > 0, viewport.width > 0, viewport.height > 0 else { return }
        stopZoomAnimation()
        // Stop any deceleration so the animation owns the offset.
        scrollView.setContentOffset(scrollView.contentOffset, animated: false)

        let fromScale = scrollView.zoomScale
        let toScale: CGFloat
        var anchor: CGPoint
        if isZoomedIn {
            toScale = scrollView.minimumZoomScale
            // Zoom out around what's in the middle of the screen (or the tapped point).
            anchor = point ?? CGPoint(
                x: (scrollView.contentOffset.x + viewport.width / 2) / fromScale,
                y: (scrollView.contentOffset.y + viewport.height / 2) / fromScale
            )
        } else {
            loadFullResolution()
            toScale = min(scrollView.maximumZoomScale, LoupeZoomMath.focusScale(oneToOne: oneToOneScale))
            anchor = point ?? CGPoint(x: bounds.midX, y: bounds.midY)
        }
        anchor.x = min(max(anchor.x, bounds.minX), bounds.maxX)
        anchor.y = min(max(anchor.y, bounds.minY), bounds.maxY)

        let fromScreen = CGPoint(x: anchor.x * fromScale - scrollView.contentOffset.x, y: anchor.y * fromScale - scrollView.contentOffset.y)
        // Where the anchor ends up: viewport centre, clamped so no empty space shows at the edges.
        let endOffset = LoupeZoomMath.clampedOffset(
            CGPoint(x: anchor.x * toScale - viewport.width / 2, y: anchor.y * toScale - viewport.height / 2),
            contentSize: CGSize(width: bounds.width * toScale, height: bounds.height * toScale),
            viewport: viewport
        )
        let toScreen = CGPoint(x: anchor.x * toScale - endOffset.x, y: anchor.y * toScale - endOffset.y)
        let animation = ZoomAnimation(anchor: anchor, fromScale: fromScale, toScale: toScale, fromScreen: fromScreen, toScreen: toScreen)

        if UIAccessibility.isReduceMotionEnabled {
            apply(animation, progress: 1)
            return
        }
        zoomAnimation = animation
        let link = CADisplayLink(target: DisplayLinkProxy(self), selector: #selector(DisplayLinkProxy.tick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        zoomLink = link
    }

    private struct ZoomAnimation {
        /// Image point (unscaled `imageView` coordinates) that travels from `fromScreen` to `toScreen`.
        let anchor: CGPoint
        let fromScale: CGFloat
        let toScale: CGFloat
        let fromScreen: CGPoint
        let toScreen: CGPoint
        var startTime: CFTimeInterval?
    }

    fileprivate func zoomAnimationTick(_ link: CADisplayLink) {
        guard var animation = zoomAnimation else {
            stopZoomAnimation()
            return
        }
        let start = animation.startTime ?? link.timestamp
        animation.startTime = start
        zoomAnimation = animation
        let elapsed = link.targetTimestamp - start
        let progress = LoupeZoomMath.springProgress(elapsed: elapsed)
        if elapsed >= LoupeZoomMath.zoomAnimationDuration {
            apply(animation, progress: 1)
            stopZoomAnimation()
        } else {
            apply(animation, progress: progress)
        }
    }

    private func apply(_ animation: ZoomAnimation, progress: CGFloat) {
        // Interpolate scale geometrically so the zoom speed feels uniform.
        let scale = exp(log(animation.fromScale) + (log(animation.toScale) - log(animation.fromScale)) * progress)
        scrollView.zoomScale = scale // Recentres insets via scrollViewDidZoom.
        let screen = CGPoint(
            x: animation.fromScreen.x + (animation.toScreen.x - animation.fromScreen.x) * progress,
            y: animation.fromScreen.y + (animation.toScreen.y - animation.fromScreen.y) * progress
        )
        scrollView.contentOffset = LoupeZoomMath.clampedOffset(
            CGPoint(x: animation.anchor.x * scale - screen.x, y: animation.anchor.y * scale - screen.y),
            contentSize: scrollView.contentSize,
            viewport: scrollView.bounds.size
        )
    }

    private func stopZoomAnimation() {
        zoomLink?.invalidate()
        zoomLink = nil
        zoomAnimation = nil
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let frame = contentView.bounds.insetBy(dx: Self.pageGap / 2, dy: 0)
        if scrollView.transform == .identity, scrollView.frame != frame {
            scrollView.frame = frame
        }
        if frame.size != lastLayoutSize {
            lastLayoutSize = frame.size
            layoutForImage()
        }
    }

    /// Resets zoom and fits the image inside the page.
    func layoutForImage() {
        guard let image = imageView.image, image.size.width > 0, image.size.height > 0 else { return }
        let bounds = scrollView.bounds.size
        guard bounds.width > 0, bounds.height > 0 else { return }
        stopZoomAnimation()
        scrollView.minimumZoomScale = 1
        scrollView.zoomScale = 1
        let fitScale = min(bounds.width / image.size.width, bounds.height / image.size.height)
        let fitted = CGSize(width: (image.size.width * fitScale).rounded(), height: (image.size.height * fitScale).rounded())
        imageView.frame = CGRect(origin: .zero, size: fitted)
        scrollView.contentSize = fitted
        scrollView.maximumZoomScale = LoupeZoomMath.maximumScale(oneToOne: oneToOneScale)
        tiledView?.isHidden = true
        centerContent()
        onZoomChange?()
    }

    private func centerContent() {
        let bounds = scrollView.bounds.size
        let content = scrollView.contentSize
        let insetX = max(0, (bounds.width - content.width) / 2)
        let insetY = max(0, (bounds.height - content.height) / 2)
        scrollView.contentInset = UIEdgeInsets(top: insetY, left: insetX, bottom: insetY, right: insetX)
    }

    // MARK: - UIScrollViewDelegate

    func viewForZooming(in scrollView: UIScrollView) -> UIView? {
        imageView
    }

    func scrollViewWillBeginZooming(_ scrollView: UIScrollView, with view: UIView?) {
        stopZoomAnimation()
        loadFullResolution()
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        // A touch interrupts the double-tap zoom, like Photos.
        stopZoomAnimation()
    }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        centerContent()
        tiledView?.isHidden = !isZoomedIn
        onZoomChange?()
    }

    // MARK: - Gestures

    @objc private func handleSingleTap() {
        onSingleTap?()
    }

    @objc private func handleDoubleTap(_ gesture: UITapGestureRecognizer) {
        toggleFocusZoom(at: gesture.location(in: imageView))
    }
}

/// Breaks the CADisplayLink → target retain cycle.
private final class DisplayLinkProxy {
    weak var cell: ZoomingPhotoCell?

    init(_ cell: ZoomingPhotoCell) {
        self.cell = cell
    }

    @objc func tick(_ link: CADisplayLink) {
        guard let cell else {
            link.invalidate()
            return
        }
        cell.zoomAnimationTick(link)
    }
}

extension PhotoStore {
    static var minimumThumbnailLongEdgePxCG: CGFloat { CGFloat(minimumThumbnailLongEdgePx) }
}
