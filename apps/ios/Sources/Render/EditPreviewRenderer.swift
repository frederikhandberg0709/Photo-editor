import CoreImage
import UIKit

/// Builds the live, non-destructive Edit preview as a lazy Core Image graph from a source image
/// and `photo-core`'s edit graph, following `crates/photo-core/RENDER_MATH.md`:
///
/// 1. **Geometry** — quarter turns, straighten and crop through `photo-core`'s own
///    `compute_safe_crop_transform` (so framing is identical to export), resampled to the same
///    integral output size the CPU renderer produces.
/// 2. **Light & Color** — the canonical tone/colour math as a GPU kernel (`PreviewKernels`).
/// 3. **Overlays** bottom-to-top — Gaussian or pixelated blur regions masked by their selected shape, then
///    placed images composited Source-Over with opacity.
///
/// Every parameter is normalized, so the same graph renders a thumbnail, the 2048 px editing
/// proxy or the full-resolution original with identical framing. Nothing here mutates state;
/// edit parameters stay owned by `photo-core`.
enum EditPreviewRenderer {
    enum Mode {
        /// The current edit graph.
        case after
        /// "Before" comparison: the unedited tone with overlays hidden, kept in the same crop &
        /// straighten framing so pixels line up exactly with the After view.
        case before
    }

    struct Output {
        /// Rendered canvas with its extent at the origin (`0, 0, size`).
        let image: CIImage
        /// Integral canvas size in source pixels (`photo-core`'s `output_width/height`).
        let size: CGSize
    }

    /// Resolves a placed image's project-relative `asset_path` to an image (nil = not available).
    typealias AssetProvider = (String) -> CIImage?

    static func render(source: CIImage, graph: PhotoEditGraphDto, mode: Mode = .after, assets: AssetProvider? = nil) -> Output {
        let normalized = source.extent.origin == .zero
            ? source
            : source.transformed(by: CGAffineTransform(translationX: -source.extent.minX, y: -source.extent.minY))
        let adjustments = graph.sourceAdjustments

        var output = applyGeometry(normalized, geometry: adjustments?.geometry)
        guard mode == .after else { return output }

        if let lightAndColor = adjustments?.lightAndColor {
            output = Output(image: PreviewKernels.applyLightAndColor(output.image, lightAndColor), size: output.size)
        }
        var canvas = output.image
        for layer in graph.layers where layer.visible {
            switch layer.kind {
            case .sourcePhoto:
                continue
            case .blurRegion(let blur):
                canvas = composite(blur: blur, over: canvas, size: output.size)
            case .placedImage(let placed):
                guard let asset = assets?(placed.assetPath) else { continue }
                canvas = composite(placed: placed, asset: asset, over: canvas, size: output.size)
            }
        }
        return Output(image: canvas.cropped(to: CGRect(origin: .zero, size: output.size)), size: output.size)
    }

    // MARK: - Stage 1: Geometry

    static func applyGeometry(_ source: CIImage, geometry: CropAndStraightenDto?) -> Output {
        let sourceSize = source.extent.size
        let width = max(1, UInt32(sourceSize.width.rounded()))
        let height = max(1, UInt32(sourceSize.height.rounded()))
        guard let geometry, !geometry.isIdentity else {
            return Output(image: source, size: CGSize(width: Int(width), height: Int(height)))
        }
        let safe = computeSafeCropTransform(sourceWidth: width, sourceHeight: height, geometry: geometry)
        let outputSize = CGSize(width: Int(safe.outputWidth), height: Int(safe.outputHeight))
        let transform = geometryTransform(safe, sourceSize: CGSize(width: Int(width), height: Int(height)))
        let image = source
            .clampedToExtent()
            .transformed(by: transform)
            .cropped(to: CGRect(origin: .zero, size: outputSize))
        return Output(image: image, size: outputSize)
    }

    /// Maps source pixels (CI y-up space) to output canvas pixels (CI y-up space).
    ///
    /// In top-left (y-down) pixel space `photo-core` samples output pixel `o` at
    /// `s = C + R(θ) · (o · crop/output - crop/2)` in the quarter-turned source (§1.3); this is
    /// that mapping inverted and conjugated with the y-flips of both images.
    static func geometryTransform(_ safe: SafeCropTransformDto, sourceSize: CGSize) -> CGAffineTransform {
        let w0 = sourceSize.width
        let h0 = sourceSize.height
        // CI source → top-left source.
        let flipSource = CGAffineTransform(a: 1, b: 0, c: 0, d: -1, tx: 0, ty: h0)
        // Clockwise quarter turns in top-left space.
        let quarter: CGAffineTransform
        switch safe.quarterTurns % 4 {
        case 1: quarter = CGAffineTransform(a: 0, b: 1, c: -1, d: 0, tx: h0, ty: 0)
        case 2: quarter = CGAffineTransform(a: -1, b: 0, c: 0, d: -1, tx: w0, ty: h0)
        case 3: quarter = CGAffineTransform(a: 0, b: -1, c: 1, d: 0, tx: 0, ty: w0)
        default: quarter = .identity
        }
        let theta = CGFloat(safe.straightenDeg) * .pi / 180
        let cosT = cos(theta)
        let sinT = sin(theta)
        let cx = CGFloat(safe.centerX)
        let cy = CGFloat(safe.centerY)
        let cropW = CGFloat(safe.cropWidth)
        let cropH = CGFloat(safe.cropHeight)
        // d = Rᵀ (s − C):  dx = cos·(sx−cx) − sin·(sy−cy),  dy = sin·(sx−cx) + cos·(sy−cy)
        let rotate = CGAffineTransform(
            a: cosT, b: sinT, c: -sinT, d: cosT,
            tx: -(cosT * cx - sinT * cy),
            ty: -(sinT * cx + cosT * cy)
        )
        let outW = CGFloat(safe.outputWidth)
        let outH = CGFloat(safe.outputHeight)
        let toOutput = CGAffineTransform(translationX: cropW / 2, y: cropH / 2)
            .concatenating(CGAffineTransform(scaleX: outW / cropW, y: outH / cropH))
        // Top-left output → CI output.
        let flipOutput = CGAffineTransform(a: 1, b: 0, c: 0, d: -1, tx: 0, ty: outH)
        return flipSource
            .concatenating(quarter)
            .concatenating(rotate)
            .concatenating(toOutput)
            .concatenating(flipOutput)
    }

    // MARK: - Stage 3: Overlays

    /// Gaussian blur or pixelation of the canvas inside the region's shape mask (§3.1). Only the
    /// region's bounding box is blurred.
    static func composite(blur: BlurRegionLayerDto, over canvas: CIImage, size: CGSize) -> CIImage {
        let sigma = max(size.width, size.height) * 0.03 * CGFloat(blur.intensity.clamped(0, 1))
        guard sigma >= 1e-3 else { return canvas }
        let bounds = blur.bounds
        let center = CGPoint(
            x: CGFloat(bounds.x + 0.5 * bounds.width) * size.width,
            y: size.height - CGFloat(bounds.y + 0.5 * bounds.height) * size.height
        )
        var halfW = max(0.5 * CGFloat(bounds.width) * size.width, 0.5)
        var halfH = max(0.5 * CGFloat(bounds.height) * size.height, 0.5)
        if blur.shape == .circle {
            halfW = min(halfW, halfH)
            halfH = halfW
        }
        let radius = blur.shape == .circle ? halfW : CGFloat(blur.borderRadius.clamped(0, 1)) * min(halfW, halfH)
        let phi = CGFloat(blur.rotationDeg) * .pi / 180
        let extentX = halfW * abs(cos(phi)) + halfH * abs(sin(phi)) + 2
        let extentY = halfW * abs(sin(phi)) + halfH * abs(cos(phi)) + 2
        let roi = CGRect(x: center.x - extentX, y: center.y - extentY, width: extentX * 2, height: extentY * 2)
            .intersection(CGRect(origin: .zero, size: size))
            .integral
        guard !roi.isNull, !roi.isEmpty else { return canvas }

        let blurred: CIImage
        if blur.pixelated {
            // Average each square before sampling its center. Core Image is y-up,
            // so anchor the tile boundaries at the top left of the photo.
            let side = 2 * max(2, (sigma * 0.5).rounded()) + 1
            blurred = canvas.clampedToExtent()
                .applyingFilter("CIBoxBlur", parameters: [kCIInputRadiusKey: side])
                .applyingFilter("CIPixellate", parameters: [
                    kCIInputScaleKey: side, kCIInputCenterKey: CIVector(x: 0, y: size.height)
                ])
                .cropped(to: roi)
        } else {
            blurred = canvas.clampedToExtent()
                .applyingGaussianBlur(sigma: Double(sigma))
                .cropped(to: roi)
        }
        let mask: CIImage
        if blur.shape.isBrush {
            // Rasterize only the stroke's bounds. The stored centerline uses top-left coordinates.
            let box = LayerBox(center: CGPoint(x: center.x - roi.minX, y: roi.maxY - center.y),
                               size: CGSize(width: 2 * halfW, height: 2 * halfH), rotation: phi)
            guard let path = blur.shape.brushPath(in: box),
                  let context = CGContext(data: nil, width: Int(roi.width), height: Int(roi.height),
                                          bitsPerComponent: 8, bytesPerRow: 0,
                                          space: CGColorSpaceCreateDeviceGray(), bitmapInfo: 0) else { return canvas }
            context.translateBy(x: 0, y: roi.height)
            context.scaleBy(x: 1, y: -1)
            context.setFillColor(gray: 1, alpha: 1)
            context.addPath(path)
            context.fillPath()
            guard let image = context.makeImage() else { return canvas }
            mask = CIImage(cgImage: image).transformed(by: CGAffineTransform(translationX: roi.minX, y: roi.minY))
        } else {
            mask = PreviewKernels.blurMask(
                oval: blur.shape == .ellipse,
                center: center,
                halfSize: CGSize(width: halfW, height: halfH),
                cornerRadius: radius,
                rotationDeg: CGFloat(blur.rotationDeg),
                extent: roi
            )
        }
        let region = blurred.applyingFilter("CIBlendWithMask", parameters: [
            kCIInputBackgroundImageKey: CIImage.empty(),
            kCIInputMaskImageKey: mask,
        ])
        return region.composited(over: canvas)
    }

    /// Premultiplied Source-Over composite of a placed image scaled into its normalized box,
    /// rotated clockwise about its centre and faded by `opacity` (§3.2).
    static func composite(placed: PlacedImageLayerDto, asset: CIImage, over canvas: CIImage, size: CGSize) -> CIImage {
        let opacity = CGFloat(placed.opacity.clamped(0, 1))
        let assetExtent = asset.extent
        guard opacity > 0, assetExtent.width > 0, assetExtent.height > 0, !assetExtent.isInfinite else { return canvas }
        let bounds = placed.bounds
        let boxW = CGFloat(bounds.width) * size.width
        let boxH = CGFloat(bounds.height) * size.height
        guard boxW > 0, boxH > 0 else { return canvas }
        let center = CGPoint(
            x: CGFloat(bounds.x + 0.5 * bounds.width) * size.width,
            y: size.height - CGFloat(bounds.y + 0.5 * bounds.height) * size.height
        )
        let phi = CGFloat(placed.rotationDeg) * .pi / 180
        let transform = CGAffineTransform(translationX: -assetExtent.midX, y: -assetExtent.midY)
            .concatenating(CGAffineTransform(scaleX: boxW / assetExtent.width, y: boxH / assetExtent.height))
            .concatenating(CGAffineTransform(rotationAngle: -phi))
            .concatenating(CGAffineTransform(translationX: center.x, y: center.y))
        var overlay = asset.transformed(by: transform)
        if opacity < 1 {
            // CIColorMatrix works on un-premultiplied colour and re-premultiplies its result, so
            // scaling alpha alone yields `src_premul * opacity` (scaling RGB too would apply the
            // opacity twice to colour).
            overlay = overlay.applyingFilter("CIColorMatrix", parameters: [
                "inputAVector": CIVector(x: 0, y: 0, z: 0, w: opacity),
            ])
        }
        return overlay.composited(over: canvas)
    }
}

extension PhotoEditGraphDto {
    /// The fixed bottom Source Photo layer's crop/straighten and light & color.
    var sourceAdjustments: PhotoAdjustmentsDto? {
        for layer in layers {
            if case .sourcePhoto(let adjustments) = layer.kind { return adjustments }
        }
        return nil
    }

    /// Visible blur regions and placed images above the source photo.
    var visibleOverlayCount: Int {
        layers.filter { layer in
            guard layer.visible else { return false }
            if case .sourcePhoto = layer.kind { return false }
            return true
        }.count
    }
}

extension CropAndStraightenDto {
    /// No quarter turns, no straighten and a full-frame crop.
    var isIdentity: Bool {
        quarterTurns % 4 == 0
            && abs(straightenDeg) < 1e-4
            && abs(crop.x) < 1e-6 && abs(crop.y) < 1e-6
            && abs(crop.width - 1) < 1e-6 && abs(crop.height - 1) < 1e-6
    }

    /// `true` when the output's width/height are swapped relative to the source.
    var swapsAxes: Bool { quarterTurns % 2 == 1 }
}

extension LightAndColorDto {
    var isIdentity: Bool {
        exposureEv == 0 && contrast == 0 && highlights == 0 && shadows == 0 && temperature == 0 && tint == 0
    }
}
