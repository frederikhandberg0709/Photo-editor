import UIKit

/// A tab's transient viewport, persisted in `photo-core`'s `TabViewState`.
///
/// - `zoom`: `1` = fit-to-screen (the photo fills the canvas' fit area).
/// - `pan`: normalized offset of the visible centre from the photo's centre (`0, 0` = centred;
///   `0.5` = half the photo's width/height), so it is independent of screen and proxy size.
struct CanvasViewport: Equatable {
    var zoom: CGFloat = 1
    var pan: CGPoint = .zero

    static let fit = CanvasViewport()

    init(zoom: CGFloat = 1, pan: CGPoint = .zero) {
        self.zoom = zoom
        self.pan = pan
    }

    init(_ state: TabViewStateDto) {
        let zoom = CGFloat(state.zoomScale)
        self.zoom = zoom.isFinite ? max(1, zoom) : 1
        let x = CGFloat(state.panX)
        let y = CGFloat(state.panY)
        pan = CGPoint(x: x.isFinite ? x.clamped(-0.5, 0.5) : 0, y: y.isFinite ? y.clamped(-0.5, 0.5) : 0)
    }

    /// Writes zoom/pan into `state`, keeping its tool and selected layer.
    func applied(to state: TabViewStateDto) -> TabViewStateDto {
        var state = state
        state.zoomScale = Float(zoom)
        state.panX = Float(pan.x)
        state.panY = Float(pan.y)
        return state
    }

    var isFit: Bool { zoom <= 1.001 }
}

/// Pure geometry for `PhotoCanvasView` (unit-tested).
enum CanvasViewportMath {
    /// Aspect-fit size (points, rounded) of an image inside `area`.
    static func fittedSize(imageSize: CGSize, in area: CGSize) -> CGSize {
        guard imageSize.width > 0, imageSize.height > 0, area.width > 0, area.height > 0 else { return .zero }
        let scale = min(area.width / imageSize.width, area.height / imageSize.height)
        return CGSize(width: max(1, (imageSize.width * scale).rounded()), height: max(1, (imageSize.height * scale).rounded()))
    }

    /// Scroll insets that centre `contentSize` inside the fit area (`bounds` minus `fitInsets`).
    static func centeringInsets(contentSize: CGSize, bounds: CGSize, fitInsets: UIEdgeInsets) -> UIEdgeInsets {
        let areaW = bounds.width - fitInsets.left - fitInsets.right
        let areaH = bounds.height - fitInsets.top - fitInsets.bottom
        let extraX = max(0, (areaW - contentSize.width) / 2)
        let extraY = max(0, (areaH - contentSize.height) / 2)
        return UIEdgeInsets(top: fitInsets.top + extraY, left: fitInsets.left + extraX, bottom: fitInsets.bottom + extraY, right: fitInsets.right + extraX)
    }

    /// Content offset clamped to the scrollable range for the given insets.
    static func clampedOffset(_ offset: CGPoint, contentSize: CGSize, bounds: CGSize, insets: UIEdgeInsets) -> CGPoint {
        let minX = -insets.left
        let minY = -insets.top
        let maxX = max(minX, contentSize.width - bounds.width + insets.right)
        let maxY = max(minY, contentSize.height - bounds.height + insets.bottom)
        return CGPoint(x: offset.x.clamped(minX, maxX), y: offset.y.clamped(minY, maxY))
    }

    /// Centre of the fit area in scroll-view bounds coordinates.
    static func fitAreaCenter(bounds: CGSize, fitInsets: UIEdgeInsets) -> CGPoint {
        CGPoint(
            x: fitInsets.left + (bounds.width - fitInsets.left - fitInsets.right) / 2,
            y: fitInsets.top + (bounds.height - fitInsets.top - fitInsets.bottom) / 2
        )
    }

    /// Content offset that shows `viewport` (unclamped).
    static func contentOffset(for viewport: CanvasViewport, fittedSize: CGSize, bounds: CGSize, fitInsets: UIEdgeInsets) -> CGPoint {
        let content = CGSize(width: fittedSize.width * viewport.zoom, height: fittedSize.height * viewport.zoom)
        let center = fitAreaCenter(bounds: bounds, fitInsets: fitInsets)
        return CGPoint(
            x: (0.5 + viewport.pan.x) * content.width - center.x,
            y: (0.5 + viewport.pan.y) * content.height - center.y
        )
    }

    /// The viewport currently shown by a scroll view state.
    static func viewport(zoom: CGFloat, contentOffset: CGPoint, contentSize: CGSize, bounds: CGSize, fitInsets: UIEdgeInsets) -> CanvasViewport {
        guard contentSize.width > 0, contentSize.height > 0 else { return .fit }
        let center = fitAreaCenter(bounds: bounds, fitInsets: fitInsets)
        let pan = CGPoint(
            x: (contentOffset.x + center.x) / contentSize.width - 0.5,
            y: (contentOffset.y + center.y) / contentSize.height - 0.5
        )
        return CanvasViewport(zoom: zoom, pan: CGPoint(x: pan.x.clamped(-0.5, 0.5), y: pan.y.clamped(-0.5, 0.5)))
    }

    /// Maps image pixels (CI y-up, extent at the origin) to drawable pixels (CI y-up) when the
    /// image's top-left sits at `-contentOffset` and spans `contentSize` points.
    static func drawTransform(imageSize: CGSize, contentSize: CGSize, contentOffset: CGPoint, screenScale: CGFloat, drawableHeight: CGFloat) -> CGAffineTransform {
        guard imageSize.width > 0, imageSize.height > 0 else { return .identity }
        let sx = contentSize.width * screenScale / imageSize.width
        let sy = contentSize.height * screenScale / imageSize.height
        let tx = -contentOffset.x * screenScale
        let ty = drawableHeight + contentOffset.y * screenScale - imageSize.height * sy
        return CGAffineTransform(a: sx, b: 0, c: 0, d: sy, tx: tx, ty: ty)
    }
}
