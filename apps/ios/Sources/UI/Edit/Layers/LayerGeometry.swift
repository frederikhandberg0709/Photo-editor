import UIKit

extension BlurShapeDto {
    var isBrush: Bool {
        if case .brush = self { return true }
        return false
    }

    /// The same round-capped path drives the live mask, layer outline, and hit testing.
    func brushPath(in box: LayerBox) -> CGPath? {
        guard case .brush(let points, let diameter) = self, let first = points.first else { return nil }
        func position(_ p: BrushPointDto) -> CGPoint {
            box.toView(CGPoint(x: (CGFloat(p.x) - 0.5) * box.size.width,
                               y: (CGFloat(p.y) - 0.5) * box.size.height))
        }
        let width = CGFloat(diameter) * min(box.size.width, box.size.height)
        let origin = position(first)
        if points.count == 1 {
            return CGPath(ellipseIn: CGRect(x: origin.x - width / 2, y: origin.y - width / 2,
                                            width: width, height: width), transform: nil)
        }
        let path = CGMutablePath()
        path.move(to: origin)
        for point in points.dropFirst() { path.addLine(to: position(point)) }
        return path.copy(strokingWithWidth: width, lineCap: .round, lineJoin: .round, miterLimit: 1)
    }
}

/// An overlay layer's box on screen: centre and size in canvas points, rotated clockwise by
/// `rotation` radians about its centre (UIKit's y-down space — the same sense as `photo-core`'s
/// `rotation_deg`, see `RENDER_MATH.md` §3).
struct LayerBox: Equatable {
    var center: CGPoint
    var size: CGSize
    var rotation: CGFloat

    /// View point → box-local point (origin at the centre, axes along the box's edges).
    func toLocal(_ point: CGPoint) -> CGPoint {
        let dx = point.x - center.x
        let dy = point.y - center.y
        let c = cos(rotation)
        let s = sin(rotation)
        return CGPoint(x: dx * c + dy * s, y: -dx * s + dy * c)
    }

    /// Box-local point → view point.
    func toView(_ local: CGPoint) -> CGPoint {
        let c = cos(rotation)
        let s = sin(rotation)
        return CGPoint(x: center.x + local.x * c - local.y * s, y: center.y + local.x * s + local.y * c)
    }

    /// A view-space vector expressed along the box's axes.
    func localVector(_ vector: CGVector) -> CGVector {
        let c = cos(rotation)
        let s = sin(rotation)
        return CGVector(dx: vector.dx * c + vector.dy * s, dy: -vector.dx * s + vector.dy * c)
    }

    /// `true` when `point` lies inside the (rotated) box grown by `slop` points.
    func contains(_ point: CGPoint, slop: CGFloat = 0) -> Bool {
        let local = toLocal(point)
        return abs(local.x) <= size.width / 2 + slop && abs(local.y) <= size.height / 2 + slop
    }

    /// Corners clockwise from the top-left (in the box's own frame).
    var corners: [CGPoint] {
        let w = size.width / 2
        let h = size.height / 2
        return [CGPoint(x: -w, y: -h), CGPoint(x: w, y: -h), CGPoint(x: w, y: h), CGPoint(x: -w, y: h)].map(toView)
    }

    var path: UIBezierPath {
        let points = corners
        let path = UIBezierPath()
        path.move(to: points[0])
        points.dropFirst().forEach(path.addLine(to:))
        path.close()
        return path
    }

    /// The ellipse/rounded shape a blur region with `borderRadius` masks (for outlines).
    func roundedPath(borderRadius: CGFloat, oval: Bool = false) -> UIBezierPath {
        let radius = borderRadius.clamped(0, 1) * min(size.width, size.height) / 2
        let rect = CGRect(x: -size.width / 2, y: -size.height / 2, width: size.width, height: size.height)
        let path = oval ? UIBezierPath(ovalIn: rect) : radius > 0.5 ? UIBezierPath(roundedRect: rect, cornerRadius: radius) : UIBezierPath(rect: rect)
        path.apply(CGAffineTransform(rotationAngle: rotation).concatenating(CGAffineTransform(translationX: center.x, y: center.y)))
        return path
    }
}

/// A grab point of the selected layer.
enum LayerHandle: Equatable {
    /// Drag the body: move.
    case move
    /// Corner or edge: `x`/`y` are `-1` (left/top), `0` (unchanged axis) or `1` (right/bottom).
    case resize(x: Int, y: Int)
    /// The knob above the top edge (placed images): rotate about the centre.
    case rotate

    static let corners: [LayerHandle] = [.resize(x: -1, y: -1), .resize(x: 1, y: -1), .resize(x: 1, y: 1), .resize(x: -1, y: 1)]
    static let edges: [LayerHandle] = [.resize(x: 0, y: -1), .resize(x: 1, y: 0), .resize(x: 0, y: 1), .resize(x: -1, y: 0)]
}

/// Which handles a layer offers.
struct LayerHandleSet: Equatable {
    var edges: Bool
    var rotate: Bool

    /// Blur regions resize freely (corners & edges); placed images rotate, and only show edge
    /// handles once their aspect lock is off.
    init(layer: LayerDto) {
        switch layer.kind {
        case .blurRegion(let blur):
            edges = blur.shape != .circle && !blur.shape.isBrush
            rotate = false
        case .placedImage(let placed):
            edges = !placed.aspectLocked
            rotate = true
        case .sourcePhoto:
            edges = false
            rotate = false
        }
    }

    init(edges: Bool, rotate: Bool) {
        self.edges = edges
        self.rotate = rotate
    }

    var all: [LayerHandle] {
        LayerHandle.corners + (edges ? LayerHandle.edges : []) + (rotate ? [.rotate] : [])
    }
}

/// Maps `photo-core`'s normalized overlay geometry (relative to the rendered, cropped canvas) to
/// canvas view points and back, and implements the direct-manipulation math (move, handle
/// resize, pinch/rotate, draw) with `photo-core`'s constraints: the unrotated bounds stay
/// inside the photo (`0…1`) and never shrink below a minimum size.
struct LayerSpace {
    /// The displayed photo (the rendered canvas) in view points.
    let imageRect: CGRect

    static let hitRadius: CGFloat = 22
    static let rotateKnobOffset: CGFloat = 30
    /// Smallest side a layer can be dragged to on screen.
    static let minimumSidePoints: CGFloat = 12
    /// `photo-core`'s `MIN_OVERLAY_SIZE`.
    static let minimumNormalizedSide: CGFloat = 0.005

    var isValid: Bool { imageRect.width > 0 && imageRect.height > 0 }

    /// Minimum box size in points (whichever is larger: `photo-core`'s or a usable on-screen size).
    var minimumSize: CGSize {
        CGSize(
            width: min(max(Self.minimumNormalizedSide * imageRect.width, Self.minimumSidePoints), imageRect.width),
            height: min(max(Self.minimumNormalizedSide * imageRect.height, Self.minimumSidePoints), imageRect.height)
        )
    }

    // MARK: Conversion

    func box(bounds: NormalizedRectDto, rotationDeg: Float) -> LayerBox {
        let w = CGFloat(bounds.width) * imageRect.width
        let h = CGFloat(bounds.height) * imageRect.height
        return LayerBox(
            center: CGPoint(
                x: imageRect.minX + (CGFloat(bounds.x) + CGFloat(bounds.width) / 2) * imageRect.width,
                y: imageRect.minY + (CGFloat(bounds.y) + CGFloat(bounds.height) / 2) * imageRect.height
            ),
            size: CGSize(width: w, height: h),
            rotation: CGFloat(rotationDeg) * .pi / 180
        )
    }

    func box(for layer: LayerDto) -> LayerBox? {
        guard let bounds = layer.overlayBounds else { return nil }
        var result = box(bounds: bounds, rotationDeg: layer.overlayRotationDeg)
        if layer.blur?.shape == .circle {
            let side = min(result.size.width, result.size.height)
            result.size = CGSize(width: side, height: side)
        }
        return result
    }

    func bounds(for box: LayerBox) -> NormalizedRectDto {
        let w = box.size.width / imageRect.width
        let h = box.size.height / imageRect.height
        return NormalizedRectDto(
            x: Float((box.center.x - imageRect.minX) / imageRect.width - w / 2),
            y: Float((box.center.y - imageRect.minY) / imageRect.height - h / 2),
            width: Float(w),
            height: Float(h)
        )
    }

    /// `photo-core`'s rotation in degrees, normalized to `-180…180`.
    static func degrees(_ radians: CGFloat) -> Float {
        var degrees = radians * 180 / .pi
        degrees = degrees.truncatingRemainder(dividingBy: 360)
        if degrees > 180 { degrees -= 360 }
        if degrees < -180 { degrees += 360 }
        return Float(degrees)
    }

    /// `true` when the box's unrotated bounds lie inside the photo (what `photo-core` keeps).
    func contains(_ box: LayerBox, tolerance: CGFloat = 0.25) -> Bool {
        let rect = CGRect(x: box.center.x - box.size.width / 2, y: box.center.y - box.size.height / 2, width: box.size.width, height: box.size.height)
        return rect.minX >= imageRect.minX - tolerance && rect.minY >= imageRect.minY - tolerance
            && rect.maxX <= imageRect.maxX + tolerance && rect.maxY <= imageRect.maxY + tolerance
    }

    // MARK: Handles

    func handlePoint(_ handle: LayerHandle, of box: LayerBox) -> CGPoint {
        switch handle {
        case .move:
            return box.center
        case .resize(let x, let y):
            return box.toView(CGPoint(x: CGFloat(x) * box.size.width / 2, y: CGFloat(y) * box.size.height / 2))
        case .rotate:
            return box.toView(CGPoint(x: 0, y: -box.size.height / 2 - Self.rotateKnobOffset))
        }
    }

    /// The handle under `point`, `.move` inside the box, `nil` elsewhere. Handles win near the
    /// edges; on a small box the middle stays grabbable for moving.
    func handle(at point: CGPoint, of box: LayerBox, handles: LayerHandleSet) -> LayerHandle? {
        var best: (handle: LayerHandle, distance: CGFloat)?
        for handle in handles.all {
            let p = handlePoint(handle, of: box)
            let distance = hypot(point.x - p.x, point.y - p.y)
            if distance <= Self.hitRadius, distance < (best?.distance ?? .infinity) {
                best = (handle, distance)
            }
        }
        let inside = box.contains(point)
        if let best {
            if best.handle == .rotate || !inside { return best.handle }
            // Inside the box: a handle only wins close to it (keeps small boxes movable).
            let reach = max(8, min(Self.hitRadius, min(box.size.width, box.size.height) / 4))
            if best.distance <= reach { return best.handle }
        }
        if inside || box.contains(point, slop: 6) { return .move }
        return nil
    }

    // MARK: Manipulation

    /// The box moved by `translation`, kept inside the photo.
    func moved(_ start: LayerBox, by translation: CGVector) -> LayerBox {
        var box = start
        box.center = CGPoint(x: start.center.x + translation.dx, y: start.center.y + translation.dy)
        return clampedCenter(box)
    }

    private func clampedCenter(_ box: LayerBox) -> LayerBox {
        var box = box
        let halfW = box.size.width / 2
        let halfH = box.size.height / 2
        box.center.x = imageRect.width >= box.size.width
            ? box.center.x.clamped(imageRect.minX + halfW, imageRect.maxX - halfW)
            : imageRect.midX
        box.center.y = imageRect.height >= box.size.height
            ? box.center.y.clamped(imageRect.minY + halfH, imageRect.maxY - halfH)
            : imageRect.midY
        return box
    }

    /// Drags a corner/edge handle by a view-space `translation`; the opposite corner/edge holds
    /// still. `aspectLocked` scales both sides together. Never leaves the photo: a drag past an
    /// edge stops there, and the free axis keeps following the finger.
    func resized(_ start: LayerBox, handle: LayerHandle, translation: CGVector, aspectLocked: Bool) -> LayerBox {
        guard case .resize(let x, let y) = handle else { return start }
        let local = start.localVector(translation)
        let candidate = { (delta: CGVector) in self.rawResized(start, x: x, y: y, localDelta: delta, aspectLocked: aspectLocked) }
        // Candidates must fit exactly (photo-core would otherwise shift the anchored side); the
        // start only needs to fit within rounding of what photo-core returned.
        let fits = { (box: LayerBox) in self.contains(box, tolerance: 0.001) }
        let full = candidate(local)
        guard !fits(full), contains(start) else { return full }

        let t = Self.search { fits(candidate(CGVector(dx: local.dx * $0, dy: local.dy * $0))) }
        var best = CGVector(dx: local.dx * t, dy: local.dy * t)
        // Slide: let each axis continue on its own as far as it fits.
        let remainingX = local.dx - best.dx
        let tx = Self.search { fits(candidate(CGVector(dx: best.dx + remainingX * $0, dy: best.dy))) }
        best.dx += remainingX * tx
        let remainingY = local.dy - best.dy
        let ty = Self.search { fits(candidate(CGVector(dx: best.dx, dy: best.dy + remainingY * $0))) }
        best.dy += remainingY * ty
        return candidate(best)
    }

    private func rawResized(_ start: LayerBox, x: Int, y: Int, localDelta d: CGVector, aspectLocked: Bool) -> LayerBox {
        let w0 = start.size.width
        let h0 = start.size.height
        let minimum = minimumSize
        var w = w0
        var h = h0
        if aspectLocked, w0 > 0, h0 > 0 {
            var scale: CGFloat
            if x != 0, y != 0 {
                // Project the dragged corner onto the box's diagonal.
                let v0 = CGVector(dx: CGFloat(x) * w0, dy: CGFloat(y) * h0)
                let v1 = CGVector(dx: v0.dx + d.dx, dy: v0.dy + d.dy)
                scale = (v1.dx * v0.dx + v1.dy * v0.dy) / (v0.dx * v0.dx + v0.dy * v0.dy)
            } else if x != 0 {
                scale = (w0 + CGFloat(x) * d.dx) / w0
            } else {
                scale = (h0 + CGFloat(y) * d.dy) / h0
            }
            scale = max(scale, minimum.width / w0, minimum.height / h0)
            w = w0 * scale
            h = h0 * scale
        } else {
            if x != 0 { w = max(minimum.width, w0 + CGFloat(x) * d.dx) }
            if y != 0 { h = max(minimum.height, h0 + CGFloat(y) * d.dy) }
        }
        // The opposite side is the anchor; a locked edge drag grows symmetrically across it.
        let cx: CGFloat = x != 0 ? -CGFloat(x) * w0 / 2 + CGFloat(x) * w / 2 : 0
        let cy: CGFloat = y != 0 ? -CGFloat(y) * h0 / 2 + CGFloat(y) * h / 2 : 0
        return LayerBox(center: start.toView(CGPoint(x: cx, y: cy)), size: CGSize(width: w, height: h), rotation: start.rotation)
    }

    /// Two-finger manipulation: move by `translation`, scale both sides by `scale` about the
    /// centre and add `rotation` radians. The scale is capped so the box fits the photo.
    func transformed(_ start: LayerBox, translation: CGVector, scale: CGFloat, rotation: CGFloat) -> LayerBox {
        let minimum = minimumSize
        var s = scale.isFinite && scale > 0 ? scale : 1
        if start.size.width > 0, start.size.height > 0 {
            s = max(s, minimum.width / start.size.width, minimum.height / start.size.height)
            s = min(s, max(imageRect.width / start.size.width, 0), max(imageRect.height / start.size.height, 0))
        }
        var box = start
        box.size = CGSize(width: start.size.width * s, height: start.size.height * s)
        box.rotation = start.rotation + rotation
        box.center = CGPoint(x: start.center.x + translation.dx, y: start.center.y + translation.dy)
        return clampedCenter(box)
    }

    /// Rotation that points the knob at `point`, snapped to the nearest quarter turn within
    /// `snapDegrees`. Returns the angle and whether it snapped.
    static func rotation(pointingAt point: CGPoint, center: CGPoint, snapDegrees: CGFloat = 3) -> (angle: CGFloat, snapped: Bool) {
        // The knob sits straight above the centre at rotation 0.
        var angle = atan2(point.y - center.y, point.x - center.x) + .pi / 2
        angle = atan2(sin(angle), cos(angle))
        let quarter = CGFloat.pi / 2
        let nearest = (angle / quarter).rounded() * quarter
        if abs(angle - nearest) <= snapDegrees * .pi / 180 {
            return (atan2(sin(nearest), cos(nearest)), true)
        }
        return (angle, false)
    }

    /// An axis-aligned box spanning two view points, clipped to the photo and at least the
    /// minimum size (grown away from `start`).
    func drawnBox(from start: CGPoint, to end: CGPoint, shape: BlurShapeDto = .rectangle) -> LayerBox {
        if shape == .circle {
            // The drag spans the diameter, with the first touch on the rim.
            let center = CGPoint(x: (start.x + end.x) / 2, y: (start.y + end.y) / 2)
            return circle(at: center, diameter: hypot(end.x - start.x, end.y - start.y))
        }
        let a = CGPoint(x: start.x.clamped(imageRect.minX, imageRect.maxX), y: start.y.clamped(imageRect.minY, imageRect.maxY))
        let b = CGPoint(x: end.x.clamped(imageRect.minX, imageRect.maxX), y: end.y.clamped(imageRect.minY, imageRect.maxY))
        let minimum = minimumSize
        var minX = min(a.x, b.x)
        var maxX = max(a.x, b.x)
        var minY = min(a.y, b.y)
        var maxY = max(a.y, b.y)
        if maxX - minX < minimum.width {
            if b.x >= a.x { maxX = minX + minimum.width } else { minX = maxX - minimum.width }
        }
        if maxY - minY < minimum.height {
            if b.y >= a.y { maxY = minY + minimum.height } else { minY = maxY - minimum.height }
        }
        let box = LayerBox(center: CGPoint(x: (minX + maxX) / 2, y: (minY + maxY) / 2), size: CGSize(width: maxX - minX, height: maxY - minY), rotation: 0)
        return clampedCenter(box)
    }

    func circle(at point: CGPoint, diameter: CGFloat) -> LayerBox {
        let side = min(imageRect.width, imageRect.height, max(diameter, minimumSize.width, minimumSize.height))
        return clampedCenter(LayerBox(center: point, size: CGSize(width: side, height: side), rotation: 0))
    }

    /// Store sizes relative to the short edge so zoom and device orientation don't affect taps.
    func defaultBox(at point: CGPoint, shape: BlurShapeDto = .rectangle, relativeSize: CGSize? = nil) -> LayerBox {
        let edge = min(imageRect.width, imageRect.height)
        let ratio = relativeSize ?? CGSize(width: shape == .ellipse ? 0.35 : 0.25, height: 0.25)
        if shape == .circle { return circle(at: point, diameter: edge * ratio.width) }
        let size = CGSize(width: (edge * ratio.width).clamped(minimumSize.width, imageRect.width),
                          height: (edge * ratio.height).clamped(minimumSize.height, imageRect.height))
        return clampedCenter(LayerBox(center: point, size: size, rotation: 0))
    }

    /// Largest `t ∈ [0, 1]` with `valid(t)`, assuming `valid(0)` (bisection).
    private static func search(_ valid: (CGFloat) -> Bool) -> CGFloat {
        if valid(1) { return 1 }
        var lo: CGFloat = 0
        var hi: CGFloat = 1
        for _ in 0..<24 {
            let mid = (lo + hi) / 2
            if valid(mid) { lo = mid } else { hi = mid }
        }
        return lo
    }
}
