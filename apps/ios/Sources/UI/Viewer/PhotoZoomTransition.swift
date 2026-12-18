import UIKit

/// Photos-style zoom transition between a grid thumbnail and `PhotoViewerViewController`.
///
/// Presenting: the tapped thumbnail (aspect-fill, cropped) grows into the aspect-fit full-screen
/// frame while the neutral backdrop fades in. Dismissing (Close button or swipe down): the
/// current image — wherever the drag left it — shrinks back into its grid cell, which the grid
/// scrolls into view first.
final class PhotoZoomTransitionController: NSObject, UIViewControllerTransitioningDelegate {
    func animationController(forPresented presented: UIViewController, presenting: UIViewController, source: UIViewController) -> UIViewControllerAnimatedTransitioning? {
        PhotoZoomAnimator(isPresenting: true)
    }

    func animationController(forDismissed dismissed: UIViewController) -> UIViewControllerAnimatedTransitioning? {
        PhotoZoomAnimator(isPresenting: false)
    }
}

private final class PhotoZoomAnimator: NSObject, UIViewControllerAnimatedTransitioning {
    let isPresenting: Bool

    init(isPresenting: Bool) {
        self.isPresenting = isPresenting
    }

    func transitionDuration(using transitionContext: UIViewControllerContextTransitioning?) -> TimeInterval {
        UIAccessibility.isReduceMotionEnabled ? 0.2 : (isPresenting ? 0.42 : 0.36)
    }

    func animateTransition(using context: UIViewControllerContextTransitioning) {
        if isPresenting {
            animatePresentation(context)
        } else {
            animateDismissal(context)
        }
    }

    private func animatePresentation(_ context: UIViewControllerContextTransitioning) {
        guard let viewer = context.viewController(forKey: .to) as? PhotoViewerViewController else {
            context.completeTransition(false)
            return
        }
        let container = context.containerView
        viewer.view.frame = context.finalFrame(for: viewer)
        container.addSubview(viewer.view)
        viewer.view.layoutIfNeeded()

        let duration = transitionDuration(using: context)
        let source = viewer.currentPhotoId.flatMap { viewer.delegate?.photoViewer(viewer, sourceImageViewFor: $0) }
        guard let source, let image = source.image, !UIAccessibility.isReduceMotionEnabled else {
            viewer.view.alpha = 0
            UIView.animate(withDuration: duration, animations: { viewer.view.alpha = 1 }) { _ in
                context.completeTransition(!context.transitionWasCancelled)
            }
            return
        }

        let snapshot = Self.makeSnapshot(image: image)
        snapshot.frame = source.convert(source.bounds, to: container)
        container.addSubview(snapshot)
        source.isHidden = true
        viewer.setPagesHidden(true)
        viewer.backgroundView.alpha = 0
        viewer.setChromeAlpha(0)

        let target = Self.aspectFitRect(for: image.size, in: container.bounds)
        UIView.animate(withDuration: duration, delay: 0, usingSpringWithDamping: 0.86, initialSpringVelocity: 0, options: [.curveEaseOut]) {
            snapshot.frame = target
            viewer.backgroundView.alpha = 1
            viewer.setChromeAlpha(1)
        } completion: { _ in
            viewer.setPagesHidden(false)
            source.isHidden = false
            snapshot.removeFromSuperview()
            context.completeTransition(!context.transitionWasCancelled)
        }
    }

    private func animateDismissal(_ context: UIViewControllerContextTransitioning) {
        guard let viewer = context.viewController(forKey: .from) as? PhotoViewerViewController else {
            context.completeTransition(false)
            return
        }
        let container = context.containerView
        let duration = transitionDuration(using: context)
        let imageView = viewer.currentImageView
        let source = viewer.currentPhotoId.flatMap { viewer.delegate?.photoViewer(viewer, sourceImageViewFor: $0) }

        guard let imageView, let image = imageView.image, let source, !UIAccessibility.isReduceMotionEnabled else {
            UIView.animate(withDuration: duration * 0.7, animations: {
                viewer.view.alpha = 0
                imageView?.superview?.transform = (imageView?.superview?.transform ?? .identity).scaledBy(x: 0.9, y: 0.9)
            }) { _ in
                context.completeTransition(!context.transitionWasCancelled)
            }
            return
        }

        let snapshot = Self.makeSnapshot(image: image)
        // `convert` includes the drag/zoom transforms, so the snapshot starts exactly where the image is.
        snapshot.frame = imageView.convert(imageView.bounds, to: container)
        container.addSubview(snapshot)
        viewer.setPagesHidden(true)
        source.isHidden = true
        let target = source.convert(source.bounds, to: container)

        UIView.animate(withDuration: duration, delay: 0, usingSpringWithDamping: 0.9, initialSpringVelocity: 0, options: [.curveEaseOut]) {
            snapshot.frame = target
            viewer.backgroundView.alpha = 0
            viewer.setChromeAlpha(0)
        } completion: { _ in
            source.isHidden = false
            snapshot.removeFromSuperview()
            let completed = !context.transitionWasCancelled
            if !completed { viewer.setPagesHidden(false) }
            context.completeTransition(completed)
        }
    }

    private static func makeSnapshot(image: UIImage) -> UIImageView {
        let view = UIImageView(image: image)
        view.contentMode = .scaleAspectFill
        view.clipsToBounds = true
        view.accessibilityIgnoresInvertColors = true
        return view
    }

    static func aspectFitRect(for size: CGSize, in bounds: CGRect) -> CGRect {
        guard size.width > 0, size.height > 0 else { return bounds }
        let scale = min(bounds.width / size.width, bounds.height / size.height)
        let fitted = CGSize(width: size.width * scale, height: size.height * scale)
        return CGRect(x: bounds.midX - fitted.width / 2, y: bounds.midY - fitted.height / 2, width: fitted.width, height: fitted.height)
    }
}
