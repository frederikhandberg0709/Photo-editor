import UIKit

/// Geometry for the focus loupe's Fit ↔ 100% (1:1 pixel) zoom.
enum LoupeZoomMath {
    /// Scroll-view zoom scale at which one image pixel maps to one physical screen pixel, given
    /// the image fitted (zoom scale 1) at `fittedSize` points. Uses long edges so it doesn't
    /// depend on whether `imagePixelSize` is reported before or after EXIF orientation.
    static func oneToOneScale(imagePixelSize: CGSize, fittedSize: CGSize, screenScale: CGFloat) -> CGFloat {
        let imageLongEdge = max(imagePixelSize.width, imagePixelSize.height)
        let fittedLongEdge = max(fittedSize.width, fittedSize.height) * screenScale
        guard imageLongEdge > 0, fittedLongEdge > 0 else { return 1 }
        return imageLongEdge / fittedLongEdge
    }

    /// Zoom scale a double-tap jumps to: true 100%, or 2× for images smaller than the screen.
    static func focusScale(oneToOne: CGFloat) -> CGFloat {
        oneToOne > 1.05 ? oneToOne : 2
    }

    /// Largest pinch zoom: 200% of 1:1 so single pixels can still be judged, at least 4×.
    static func maximumScale(oneToOne: CGFloat) -> CGFloat {
        max(4, oneToOne * 2)
    }

    /// Rect (in the zoomed view's unscaled coordinates) that `UIScrollView.zoom(to:)` needs to
    /// show `scale` centred on `point`.
    static func zoomRect(centeredOn point: CGPoint, scale: CGFloat, viewportSize: CGSize) -> CGRect {
        let size = CGSize(width: viewportSize.width / scale, height: viewportSize.height / scale)
        return CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height)
    }

    /// Zoom readout for the HUD chip: `Fit` at the fitted scale, otherwise a whole percentage of
    /// 1:1 (`100%` = one image pixel per screen pixel).
    static func readout(zoomScale: CGFloat, oneToOne: CGFloat) -> String {
        if zoomScale <= 1.001 { return "Fit" }
        let percent = Int((zoomScale / max(oneToOne, 0.0001) * 100).rounded())
        return "\(percent)%"
    }

    /// Content offset clamped so the content (centred by insets when smaller than the viewport)
    /// never scrolls past its edges.
    static func clampedOffset(_ offset: CGPoint, contentSize: CGSize, viewport: CGSize) -> CGPoint {
        let insetX = max(0, (viewport.width - contentSize.width) / 2)
        let insetY = max(0, (viewport.height - contentSize.height) / 2)
        let maxX = max(-insetX, contentSize.width - viewport.width + insetX)
        let maxY = max(-insetY, contentSize.height - viewport.height + insetY)
        return CGPoint(x: min(max(offset.x, -insetX), maxX), y: min(max(offset.y, -insetY), maxY))
    }

    /// Double-tap zoom length; the spring has visually settled well before this.
    static let zoomAnimationDuration: CFTimeInterval = 0.42

    /// Critically damped spring (no overshoot, Photos-like deceleration), 0 → 1.
    static func springProgress(elapsed: CFTimeInterval) -> CGFloat {
        let omega = 17.0
        let t = max(0, elapsed)
        return CGFloat(min(1, 1 - (1 + omega * t) * exp(-omega * t)))
    }

    /// `CATiledLayer.levelsOfDetailBias` needed to draw full image detail at 1:1.
    static func tiledLevelsOfDetailBias(oneToOne: CGFloat) -> Int {
        max(0, Int(ceil(log2(max(1, oneToOne)))))
    }
}

/// Draws a full-resolution image in tiles at the detail the current zoom needs, so a 45 MP frame
/// is inspected at 1:1 without uploading one giant texture. Sits above the fit-to-screen image,
/// which shows through until the sharp tiles arrive.
final class TiledImageView: UIView {
    override class var layerClass: AnyClass { QuickFadeTiledLayer.self }

    let image: CGImage
    private let lock = NSLock()
    /// Image pixels per view point; read by `draw(_:)` on CATiledLayer's background threads.
    private var pixelsPerPoint: CGFloat = 1

    init(image: CGImage, levelsOfDetailBias: Int) {
        self.image = image
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        isOpaque = false
        backgroundColor = .clear
        accessibilityIgnoresInvertColors = true
        let tiledLayer = layer as! CATiledLayer
        tiledLayer.tileSize = CGSize(width: 512, height: 512)
        tiledLayer.levelsOfDetailBias = levelsOfDetailBias
        tiledLayer.levelsOfDetail = levelsOfDetailBias + 1
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width > 0 else { return }
        let scale = CGFloat(image.width) / bounds.width
        lock.lock()
        let changed = abs(scale - pixelsPerPoint) > 0.0001
        pixelsPerPoint = scale
        lock.unlock()
        if changed { setNeedsDisplay() }
    }

    override func draw(_ rect: CGRect) {
        lock.lock()
        let scale = pixelsPerPoint
        lock.unlock()
        let imageBounds = CGRect(x: 0, y: 0, width: image.width, height: image.height)
        // Snap to whole source pixels and map back, so neighbouring tiles never leave seams.
        let source = CGRect(x: rect.minX * scale, y: rect.minY * scale, width: rect.width * scale, height: rect.height * scale)
            .integral
            .intersection(imageBounds)
        guard !source.isNull, !source.isEmpty, let tile = image.cropping(to: source) else { return }
        let destination = CGRect(x: source.minX / scale, y: source.minY / scale, width: source.width / scale, height: source.height / scale)
        UIGraphicsGetCurrentContext()?.interpolationQuality = .high
        UIImage(cgImage: tile).draw(in: destination)
    }
}

private final class QuickFadeTiledLayer: CATiledLayer {
    override class func fadeDuration() -> CFTimeInterval { 0.08 }
}
