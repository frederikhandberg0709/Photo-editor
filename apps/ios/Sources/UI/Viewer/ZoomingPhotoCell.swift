import UIKit

/// One full-screen page: pinch/pan zoom via `UIScrollView`, double-tap toggles between fit and a
/// close-up centered on the tap point, image stays centered while zooming.
final class ZoomingPhotoCell: UICollectionViewCell, UIScrollViewDelegate {
    static let reuseIdentifier = "ZoomingPhotoCell"
    /// Horizontal gap between pages (the paging collection view is widened by this amount).
    static let pageGap: CGFloat = 20

    let scrollView = UIScrollView()
    let imageView = UIImageView()
    var onSingleTap: (() -> Void)?

    private(set) var photoId: String?
    private var photo: PhotoItemDto?
    private var thumbnailRequest: RenditionRequest?
    private var proxyRequest: RenditionRequest?
    private var hasHighResImage = false
    private var lastLayoutSize: CGSize = .zero
    private var gestureDependenciesInstalled = false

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
        thumbnailRequest?.cancel()
        proxyRequest?.cancel()
        imageView.image = nil
        hasHighResImage = false
        photoId = nil
        photo = nil
        scrollView.transform = .identity
        scrollView.zoomScale = 1
    }

    /// Makes the page's scroll pan wait for the viewer's swipe-down-to-dismiss recognizer.
    func installDismissDependency(_ dismissPan: UIGestureRecognizer) {
        guard !gestureDependenciesInstalled else { return }
        gestureDependenciesInstalled = true
        scrollView.panGestureRecognizer.require(toFail: dismissPan)
    }

    var isZoomedIn: Bool {
        scrollView.zoomScale > scrollView.minimumZoomScale + 0.01
    }

    func configure(with photo: PhotoItemDto, placeholder: UIImage?, store: PhotoStore) {
        self.photo = photo
        photoId = photo.id
        accessibilityLabel = photo.fileName
        if let placeholder {
            setImage(placeholder)
        } else {
            let id = photo.id
            thumbnailRequest = RenditionLoader.load(photo, tier: .thumbnail, maxPixelSize: 512, store: store) { [weak self] image in
                guard let self, self.photoId == id, !self.hasHighResImage, let image else { return }
                self.setImage(image)
            }
        }
        let id = photo.id
        proxyRequest = RenditionLoader.load(photo, tier: .proxy, maxPixelSize: nil, store: store) { [weak self] image in
            guard let self, self.photoId == id, let image else { return }
            self.hasHighResImage = true
            self.setImage(image)
        }
    }

    private func setImage(_ image: UIImage) {
        let previous = imageView.image?.size
        imageView.image = image
        let aspectChanged = previous.map { abs($0.width / max($0.height, 1) - image.size.width / max(image.size.height, 1)) > 0.01 } ?? true
        if aspectChanged {
            layoutForImage()
        }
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
        scrollView.minimumZoomScale = 1
        scrollView.zoomScale = 1
        let fitScale = min(bounds.width / image.size.width, bounds.height / image.size.height)
        let fitted = CGSize(width: (image.size.width * fitScale).rounded(), height: (image.size.height * fitScale).rounded())
        imageView.frame = CGRect(origin: .zero, size: fitted)
        scrollView.contentSize = fitted
        scrollView.maximumZoomScale = max(4, oneToOneScale(fitted: fitted) * 2)
        centerContent()
    }

    /// Zoom scale at which one original photo pixel maps to one screen pixel.
    private func oneToOneScale(fitted: CGSize) -> CGFloat {
        guard let photo, fitted.width > 0 else { return 2 }
        let screenScale = window?.screen.scale ?? UIScreen.main.scale
        let originalLongEdge = CGFloat(max(photo.width, photo.height))
        let fittedLongEdge = max(fitted.width, fitted.height) * screenScale
        return max(1, originalLongEdge / max(fittedLongEdge, 1))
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

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        centerContent()
    }

    // MARK: - Gestures

    @objc private func handleSingleTap() {
        onSingleTap?()
    }

    @objc private func handleDoubleTap(_ gesture: UITapGestureRecognizer) {
        if isZoomedIn {
            scrollView.setZoomScale(scrollView.minimumZoomScale, animated: true)
            return
        }
        let target = min(scrollView.maximumZoomScale, max(2.5, oneToOneScale(fitted: imageView.bounds.size)))
        let point = gesture.location(in: imageView)
        let size = CGSize(width: scrollView.bounds.width / target, height: scrollView.bounds.height / target)
        scrollView.zoom(to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height), animated: true)
    }
}
