import CoreGraphics
import Foundation

// MARK: - Aspect presets

/// Crop aspect ratio presets offered by the Crop tool. Fixed ratios come in a landscape and a
/// portrait orientation (`AspectRatioLockDto` presets, or a transposed `custom` lock — which is
/// what `photo-core` produces when the photo turns 90°).
enum CropAspectPreset: CaseIterable, Equatable {
    case free, original, square, ratio3x2, ratio4x3, ratio16x9

    var title: String {
        switch self {
        case .free: return "Free"
        case .original: return "Original"
        case .square: return "1:1"
        case .ratio3x2: return "3:2"
        case .ratio4x3: return "4:3"
        case .ratio16x9: return "16:9"
        }
    }

    /// Fixed ratios that can be flipped between landscape and portrait.
    var hasOrientation: Bool {
        switch self {
        case .ratio3x2, .ratio4x3, .ratio16x9: return true
        case .free, .original, .square: return false
        }
    }

    /// The lock to send to `photo-core` (`nil` = Free).
    func lock(portrait: Bool) -> AspectRatioLockDto? {
        switch self {
        case .free: return nil
        case .original: return .original
        case .square: return .square
        case .ratio3x2: return portrait ? .custom(width: 2, height: 3) : .ratio3x2
        case .ratio4x3: return portrait ? .custom(width: 3, height: 4) : .ratio4x3
        case .ratio16x9: return portrait ? .ratio9x16 : .ratio16x9
        }
    }

    /// The preset (and orientation) a stored lock corresponds to; `preset == nil` for a lock no
    /// preset matches (e.g. 4:5 from another device).
    static func identify(_ lock: AspectRatioLockDto?) -> (preset: CropAspectPreset?, portrait: Bool) {
        guard let lock else { return (.free, false) }
        switch lock {
        case .original: return (.original, false)
        case .square: return (.square, false)
        case .ratio3x2: return (.ratio3x2, false)
        case .ratio4x3: return (.ratio4x3, false)
        case .ratio16x9: return (.ratio16x9, false)
        case .ratio9x16: return (.ratio16x9, true)
        case .ratio4x5: return (nil, true)
        case .custom(let width, let height):
            guard width > 0, height > 0 else { return (nil, false) }
            let long = max(width, height) / min(width, height)
            let portrait = height > width
            for preset in [CropAspectPreset.ratio3x2, .ratio4x3, .ratio16x9] where abs(preset.landscapeRatio - CGFloat(long)) < 1e-3 {
                return (preset, portrait)
            }
            if abs(width - height) < 1e-4 { return (.square, false) }
            return (nil, portrait)
        }
    }

    private var landscapeRatio: CGFloat {
        switch self {
        case .ratio3x2: return 3.0 / 2.0
        case .ratio4x3: return 4.0 / 3.0
        case .ratio16x9: return 16.0 / 9.0
        case .square: return 1
        case .free, .original: return 0
        }
    }
}

extension AspectRatioLockDto {
    /// Target width / height in pixels (`photo-core`'s `pixel_ratio`).
    func pixelRatio(orientedAspect: CGFloat) -> CGFloat {
        switch self {
        case .original: return orientedAspect > 0 ? orientedAspect : 1
        case .square: return 1
        case .ratio3x2: return 3.0 / 2.0
        case .ratio4x3: return 4.0 / 3.0
        case .ratio16x9: return 16.0 / 9.0
        case .ratio4x5: return 4.0 / 5.0
        case .ratio9x16: return 9.0 / 16.0
        case .custom(let width, let height): return height > 0 ? CGFloat(width / height) : 1
        }
    }
}

// MARK: - Handles

/// Which crop frame edges a drag moves. No edges = moving the photo under the frame.
struct CropHandle: Equatable, Hashable {
    var left = false
    var right = false
    var top = false
    var bottom = false

    static let move = CropHandle()
    static let topLeft = CropHandle(left: true, top: true)
    static let topRight = CropHandle(right: true, top: true)
    static let bottomLeft = CropHandle(left: true, bottom: true)
    static let bottomRight = CropHandle(right: true, bottom: true)
    static let leftEdge = CropHandle(left: true)
    static let rightEdge = CropHandle(right: true)
    static let topEdge = CropHandle(top: true)
    static let bottomEdge = CropHandle(bottom: true)

    static let all: [CropHandle] = [.topLeft, .topRight, .bottomLeft, .bottomRight, .leftEdge, .rightEdge, .topEdge, .bottomEdge]

    var isMove: Bool { !left && !right && !top && !bottom }
    var isCorner: Bool { (left || right) && (top || bottom) }
    var movesX: Bool { left || right }
    var movesY: Bool { top || bottom }
}

// MARK: - Crop space

/// Geometry of the Crop tool, following `RENDER_MATH.md` §1.
///
/// - **Q**: the quarter-turned photo in full-resolution pixels, top-left origin, y down.
/// - **Frame space (D)**: Q rotated so the (straightened) crop box is axis-aligned —
///   `d = Mᵀ (q − Q_center)` with `M = [[cos θ, sin θ], [−sin θ, cos θ]]`, the same matrix
///   `photo-core` samples with (`s = C + M d`). On screen the crop frame is always an upright
///   rectangle and the photo turns underneath it.
///
/// The crop frame is the *effective* (safe-clamped) crop box from `compute_safe_crop_transform`.
/// Frames written back are kept fully inside the photo, so `photo-core` frames them exactly.
struct CropSpace {
    /// Oriented photo size in pixels (before quarter turns).
    let sourceSize: CGSize
    let quarterTurns: UInt8
    let straightenDeg: CGFloat

    init(sourceSize: CGSize, quarterTurns: UInt8, straightenDeg: CGFloat) {
        self.sourceSize = CGSize(width: max(1, sourceSize.width.rounded()), height: max(1, sourceSize.height.rounded()))
        self.quarterTurns = quarterTurns % 4
        self.straightenDeg = straightenDeg
    }

    init(sourceSize: CGSize, geometry: CropAndStraightenDto) {
        self.init(sourceSize: sourceSize, quarterTurns: geometry.quarterTurns, straightenDeg: CGFloat(geometry.straightenDeg))
    }

    /// Q size (`W_q`, `H_q`).
    var turnedSize: CGSize {
        quarterTurns % 2 == 1 ? CGSize(width: sourceSize.height, height: sourceSize.width) : sourceSize
    }

    /// Oriented aspect after quarter turns (what `AspectRatioLock::Original` follows).
    var turnedAspect: CGFloat { turnedSize.width / max(turnedSize.height, 1) }

    private var theta: CGFloat { straightenDeg * .pi / 180 }
    private var turnedCenter: CGPoint { CGPoint(x: turnedSize.width / 2, y: turnedSize.height / 2) }

    /// Q → D.
    func toFrameSpace(_ q: CGPoint) -> CGPoint {
        let c = cos(theta), s = sin(theta)
        let u = CGPoint(x: q.x - turnedCenter.x, y: q.y - turnedCenter.y)
        return CGPoint(x: c * u.x - s * u.y, y: s * u.x + c * u.y)
    }

    /// D → Q.
    func toTurned(_ d: CGPoint) -> CGPoint {
        let c = cos(theta), s = sin(theta)
        return CGPoint(x: turnedCenter.x + c * d.x + s * d.y, y: turnedCenter.y - s * d.x + c * d.y)
    }

    /// The effective crop frame (in D) that `photo-core` renders for `geometry`.
    func frame(for geometry: CropAndStraightenDto) -> CGRect {
        let safe = computeSafeCropTransform(
            sourceWidth: UInt32(sourceSize.width),
            sourceHeight: UInt32(sourceSize.height),
            geometry: geometry
        )
        let center = toFrameSpace(CGPoint(x: CGFloat(safe.centerX), y: CGFloat(safe.centerY)))
        let size = CGSize(width: CGFloat(safe.cropWidth), height: CGFloat(safe.cropHeight))
        return CGRect(x: center.x - size.width / 2, y: center.y - size.height / 2, width: size.width, height: size.height)
    }

    /// The normalized crop rectangle that makes `photo-core` render exactly `frame`.
    func requestedCrop(for frame: CGRect) -> NormalizedRectDto {
        let center = toTurned(CGPoint(x: frame.midX, y: frame.midY))
        let size = turnedSize
        let width = frame.width / size.width
        let height = frame.height / size.height
        return NormalizedRectDto(
            x: Float(center.x / size.width - width / 2),
            y: Float(center.y / size.height - height / 2),
            width: Float(width),
            height: Float(height)
        )
    }

    /// `true` when the frame lies inside the photo (no empty corners) and its normalized rect
    /// passes `photo-core`'s sanitizing unchanged.
    func isValid(_ frame: CGRect, tolerance: CGFloat = 0.05) -> Bool {
        let size = turnedSize
        let corners = [
            CGPoint(x: frame.minX, y: frame.minY), CGPoint(x: frame.maxX, y: frame.minY),
            CGPoint(x: frame.minX, y: frame.maxY), CGPoint(x: frame.maxX, y: frame.maxY),
        ]
        for corner in corners {
            let q = toTurned(corner)
            if q.x < -tolerance || q.y < -tolerance || q.x > size.width + tolerance || q.y > size.height + tolerance { return false }
        }
        let center = toTurned(CGPoint(x: frame.midX, y: frame.midY))
        return frame.width <= size.width + tolerance
            && frame.height <= size.height + tolerance
            && center.x - frame.width / 2 >= -tolerance
            && center.y - frame.height / 2 >= -tolerance
            && center.x + frame.width / 2 <= size.width + tolerance
            && center.y + frame.height / 2 <= size.height + tolerance
    }

    /// The photo's outline (Q corners) in D.
    var photoOutline: [CGPoint] {
        let size = turnedSize
        return [CGPoint.zero, CGPoint(x: size.width, y: 0), CGPoint(x: size.width, y: size.height), CGPoint(x: 0, y: size.height)].map(toFrameSpace)
    }

    /// Maps a source image (CI y-up, extent at the origin, any resolution of this photo) into D.
    func sourceToFrameSpace(imageSize: CGSize) -> CGAffineTransform {
        let w0 = sourceSize.width
        let h0 = sourceSize.height
        let toFull = CGAffineTransform(scaleX: w0 / max(imageSize.width, 1), y: h0 / max(imageSize.height, 1))
        let flip = CGAffineTransform(a: 1, b: 0, c: 0, d: -1, tx: 0, ty: h0)
        let quarter: CGAffineTransform
        switch quarterTurns {
        case 1: quarter = CGAffineTransform(a: 0, b: 1, c: -1, d: 0, tx: h0, ty: 0)
        case 2: quarter = CGAffineTransform(a: -1, b: 0, c: 0, d: -1, tx: w0, ty: h0)
        case 3: quarter = CGAffineTransform(a: 0, b: -1, c: 1, d: 0, tx: 0, ty: w0)
        default: quarter = .identity
        }
        let c = cos(theta), s = sin(theta)
        let rotate = CGAffineTransform(translationX: -turnedCenter.x, y: -turnedCenter.y)
            .concatenating(CGAffineTransform(a: c, b: s, c: -s, d: c, tx: 0, ty: 0))
        return toFull.concatenating(flip).concatenating(quarter).concatenating(rotate)
    }

    // MARK: Editing

    /// Smallest frame side (pixels) the tool allows.
    func minimumSide(displayScale: CGFloat, minimumPoints: CGFloat = 56) -> CGFloat {
        let size = turnedSize
        let core = 0.011 * max(size.width, size.height) // photo-core MIN_CROP_SIZE (0.01) + margin
        return min(max(core, minimumPoints / max(displayScale, 1e-6)), min(size.width, size.height))
    }

    /// The frame after dragging `handle` by `delta` (D units) from `start`, honouring an aspect
    /// lock (`ratio` = width / height in pixels), the minimum size and the photo bounds.
    func resized(_ start: CGRect, handle: CropHandle, delta: CGVector, ratio: CGFloat?, minimumSide: CGFloat) -> CGRect {
        if handle.isMove {
            return moved(start, by: CGVector(dx: -delta.dx, dy: -delta.dy))
        }
        if let ratio, ratio > 0 {
            let candidate = Self.lockedCandidate(start, handle: handle, delta: delta, ratio: ratio, minimumSide: minimumSide)
            return constrain(from: start, to: candidate)
        }
        // Free: each axis slides independently so a diagonal drag against an edge keeps going.
        var frame = start
        if handle.movesX {
            frame = constrain(from: frame, to: Self.freeCandidate(frame, handle: CropHandle(left: handle.left, right: handle.right), delta: delta, minimumSide: minimumSide))
        }
        if handle.movesY {
            frame = constrain(from: frame, to: Self.freeCandidate(frame, handle: CropHandle(top: handle.top, bottom: handle.bottom), delta: delta, minimumSide: minimumSide))
        }
        return frame
    }

    /// Moves the frame over the photo (per axis, stopping at the photo's edges).
    func moved(_ start: CGRect, by delta: CGVector) -> CGRect {
        var frame = constrain(from: start, to: start.offsetBy(dx: delta.dx, dy: 0))
        frame = constrain(from: frame, to: frame.offsetBy(dx: 0, dy: delta.dy))
        return frame
    }

    /// The furthest valid frame on the straight path from `start` towards `candidate`.
    func constrain(from start: CGRect, to candidate: CGRect) -> CGRect {
        if isValid(candidate) { return candidate }
        var lo: CGFloat = 0
        var hi: CGFloat = 1
        for _ in 0..<20 {
            let mid = (lo + hi) / 2
            if isValid(Self.interpolate(start, candidate, mid)) { lo = mid } else { hi = mid }
        }
        return Self.interpolate(start, candidate, lo)
    }

    static func interpolate(_ a: CGRect, _ b: CGRect, _ t: CGFloat) -> CGRect {
        CGRect(
            x: a.minX + (b.minX - a.minX) * t,
            y: a.minY + (b.minY - a.minY) * t,
            width: a.width + (b.width - a.width) * t,
            height: a.height + (b.height - a.height) * t
        )
    }

    private static func freeCandidate(_ start: CGRect, handle: CropHandle, delta: CGVector, minimumSide: CGFloat) -> CGRect {
        var minX = start.minX, maxX = start.maxX, minY = start.minY, maxY = start.maxY
        if handle.left { minX = min(start.minX + delta.dx, maxX - minimumSide) }
        if handle.right { maxX = max(start.maxX + delta.dx, minX + minimumSide) }
        if handle.top { minY = min(start.minY + delta.dy, maxY - minimumSide) }
        if handle.bottom { maxY = max(start.maxY + delta.dy, minY + minimumSide) }
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }

    private static func lockedCandidate(_ start: CGRect, handle: CropHandle, delta: CGVector, ratio: CGFloat, minimumSide: CGFloat) -> CGRect {
        // Start from the lock's exact shape (same area) so the ratio never drifts.
        let area = max(start.width * start.height, 1)
        let baseW = sqrt(area * ratio)
        let baseH = baseW / ratio
        let minScale = max(minimumSide / baseW, minimumSide / baseH)
        var width: CGFloat
        var height: CGFloat
        if handle.isCorner {
            let w = start.width + (handle.right ? delta.dx : -delta.dx)
            let h = start.height + (handle.bottom ? delta.dy : -delta.dy)
            let scale = max(max(w / baseW, h / baseH), minScale)
            width = baseW * scale
            height = baseH * scale
            let x = handle.right ? start.minX : start.maxX - width
            let y = handle.bottom ? start.minY : start.maxY - height
            return CGRect(x: x, y: y, width: width, height: height)
        }
        if handle.movesX {
            let w = start.width + (handle.right ? delta.dx : -delta.dx)
            let scale = max(w / baseW, minScale)
            width = baseW * scale
            height = baseH * scale
            let x = handle.right ? start.minX : start.maxX - width
            return CGRect(x: x, y: start.midY - height / 2, width: width, height: height)
        }
        let h = start.height + (handle.bottom ? delta.dy : -delta.dy)
        let scale = max(h / baseH, minScale)
        width = baseW * scale
        height = baseH * scale
        let y = handle.bottom ? start.minY : start.maxY - height
        return CGRect(x: start.midX - width / 2, y: y, width: width, height: height)
    }
}

// MARK: - Display

/// Maps frame space (D) to canvas points: `view = offset + scale · d`.
struct CropDisplay: Equatable {
    var scale: CGFloat
    var offset: CGPoint

    static let identity = CropDisplay(scale: 1, offset: .zero)

    func toView(_ d: CGPoint) -> CGPoint {
        CGPoint(x: offset.x + scale * d.x, y: offset.y + scale * d.y)
    }

    func toView(_ rect: CGRect) -> CGRect {
        CGRect(origin: toView(rect.origin), size: CGSize(width: rect.width * scale, height: rect.height * scale))
    }

    var transform: CGAffineTransform {
        CGAffineTransform(a: scale, b: 0, c: 0, d: scale, tx: offset.x, ty: offset.y)
    }

    /// Centres `frame` in `area` at the largest size that fits.
    static func fit(_ frame: CGRect, in area: CGRect) -> CropDisplay {
        guard frame.width > 0, frame.height > 0, area.width > 0, area.height > 0 else { return .identity }
        let scale = min(area.width / frame.width, area.height / frame.height)
        return CropDisplay(scale: scale, offset: CGPoint(x: area.midX - scale * frame.midX, y: area.midY - scale * frame.midY))
    }

    /// Glides `frame` from where `from` shows it to where `to` shows it (geometric zoom).
    static func interpolate(_ from: CropDisplay, _ to: CropDisplay, frame: CGRect, progress: CGFloat) -> CropDisplay {
        let scale = exp(log(from.scale) + (log(to.scale) - log(from.scale)) * progress)
        let center = CGPoint(x: frame.midX, y: frame.midY)
        let a = from.toView(center)
        let b = to.toView(center)
        let screen = CGPoint(x: a.x + (b.x - a.x) * progress, y: a.y + (b.y - a.y) * progress)
        return CropDisplay(scale: scale, offset: CGPoint(x: screen.x - scale * center.x, y: screen.y - scale * center.y))
    }
}
