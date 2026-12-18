import UIKit

/// Review's grid of square thumbnails in one section.
///
/// At rest it lays out `ReviewGridZoom` level `level`. During a pinch (`zoom`) it lays out, like
/// Photos, a fractional column count: tiles are `width / fit` wide in rows of `columns`, left
/// aligned, so while `fit` is below `columns` the last column runs off the right edge. Every
/// frame is a real layout (no scaling of a picture); the owner cross-fades when `columns` steps.
final class ReviewGridLayout: UICollectionViewLayout {
    static let spacing: CGFloat = 2
    static let bottomInset: CGFloat = 96

    /// A pinch in progress: rows of `columns` tiles, each sized as if `fit` tiles filled a row.
    struct Zoom: Equatable {
        var columns: Int
        var fit: CGFloat
    }

    /// Resting zoom level (index into `levels`).
    var level = ReviewGridZoom.defaultLevel {
        didSet { if level != oldValue { invalidateLayout() } }
    }

    var zoom: Zoom? {
        didSet { if zoom != oldValue { invalidateLayout() } }
    }

    /// Called from `prepare()` with the resting column count and tile side in points.
    var onMetricsChange: ((_ columns: Int, _ side: CGFloat) -> Void)?

    private(set) var levels: [Int] = [3]
    private var width: CGFloat = 0
    private var leading: CGFloat = 0
    private(set) var itemCount = 0

    /// Resting column count.
    var columns: Int { levels[ReviewGridZoom.clamp(level, levels: levels)] }

    /// What's laid out now: the zoom, or the resting level.
    var current: Zoom { zoom ?? Zoom(columns: columns, fit: CGFloat(columns)) }

    // MARK: - Layout

    override func prepare() {
        super.prepare()
        guard let collectionView else { return }
        let adjusted = collectionView.adjustedContentInset
        let safe = collectionView.safeAreaInsets
        // Keep tiles out of the landscape sensor housing when the scroll view doesn't inset for it.
        leading = max(0, safe.left - adjusted.left)
        let trailing = max(0, safe.right - adjusted.right)
        width = max(0, collectionView.bounds.width - adjusted.left - adjusted.right - leading - trailing)
        levels = ReviewGridZoom.columnLevels(forWidth: width)
        itemCount = collectionView.numberOfSections > 0 ? collectionView.numberOfItems(inSection: 0) : 0
        onMetricsChange?(columns, side(columns: columns))
    }

    override var collectionViewContentSize: CGSize {
        let contentWidth = collectionView.map { $0.bounds.width - $0.adjustedContentInset.left - $0.adjustedContentInset.right } ?? width
        return CGSize(width: contentWidth, height: contentHeight(current))
    }

    override func layoutAttributesForElements(in rect: CGRect) -> [UICollectionViewLayoutAttributes]? {
        guard itemCount > 0, width > 0 else { return [] }
        // Only the rows that cross `rect`.
        let geometry = current
        let pitch = side(geometry) + Self.spacing
        let firstRow = max(0, Int(floor(rect.minY / pitch)))
        let lastRow = max(firstRow, Int(floor(rect.maxY / pitch)))
        let indices = min(itemCount, firstRow * geometry.columns)..<min(itemCount, (lastRow + 1) * geometry.columns)
        var result: [UICollectionViewLayoutAttributes] = []
        for index in indices {
            let frame = frame(at: index, geometry)
            guard frame.intersects(rect) else { continue }
            let attributes = UICollectionViewLayoutAttributes(forCellWith: IndexPath(item: index, section: 0))
            attributes.frame = frame
            result.append(attributes)
        }
        return result
    }

    override func layoutAttributesForItem(at indexPath: IndexPath) -> UICollectionViewLayoutAttributes? {
        guard indexPath.section == 0, indexPath.item < itemCount else { return nil }
        let attributes = UICollectionViewLayoutAttributes(forCellWith: indexPath)
        attributes.frame = frame(at: indexPath.item)
        return attributes
    }

    override func shouldInvalidateLayout(forBoundsChange newBounds: CGRect) -> Bool {
        newBounds.width != collectionView?.bounds.width
    }

    // MARK: - Geometry

    func frame(at index: Int) -> CGRect {
        frame(at: index, current)
    }

    func frame(at index: Int, columns: Int) -> CGRect {
        frame(at: index, Zoom(columns: columns, fit: CGFloat(columns)))
    }

    func frame(at index: Int, _ geometry: Zoom) -> CGRect {
        let side = side(geometry)
        let pitch = side + Self.spacing
        return CGRect(
            x: leading + CGFloat(index % geometry.columns) * pitch,
            y: CGFloat(index / geometry.columns) * pitch,
            width: side,
            height: side
        )
    }

    func side(columns: Int) -> CGFloat {
        side(Zoom(columns: columns, fit: CGFloat(columns)))
    }

    func side(_ geometry: Zoom) -> CGFloat {
        let fit = max(geometry.fit, 0.25)
        return max(1, (width - (fit - 1) * Self.spacing) / fit)
    }

    func contentHeight(columns: Int) -> CGFloat {
        contentHeight(Zoom(columns: columns, fit: CGFloat(columns)))
    }

    func contentHeight(_ geometry: Zoom) -> CGFloat {
        guard itemCount > 0 else { return 0 }
        let rows = (itemCount + geometry.columns - 1) / geometry.columns
        return CGFloat(rows) * (side(geometry) + Self.spacing) - Self.spacing + Self.bottomInset
    }
}

/// Review grid zoom levels: a few column counts per width, from big thumbnails to a dense
/// overview, like Photos. The chosen level is an index so it carries across widths (rotation,
/// iPad multitasking).
enum ReviewGridZoom {
    static let defaultLevel = 2
    /// v2: levels gained a 1-column grid in front, so old saved indexes no longer apply.
    private static let defaultsKey = "ReviewGrid.zoomLevel.v2"

    /// Column counts for `width`, sparsest first; `defaultLevel` matches the original grid.
    static func columnLevels(forWidth width: CGFloat) -> [Int] {
        let raw: [Int]
        if width < 500 {
            raw = [1, 2, 3, 5, 7]
        } else {
            raw = [440, 220, 150, 95, 65].map { max(1, Int(width / $0)) }
        }
        var levels: [Int] = []
        for columns in raw where columns > (levels.last ?? 0) { levels.append(columns) }
        return levels
    }

    static func clamp(_ level: Int, levels: [Int]) -> Int {
        min(max(level, 0), max(levels.count - 1, 0))
    }

    /// The level whose column count is nearest `columns` (compared by tile size, so on a log scale).
    static func nearestLevel(toColumns columns: CGFloat, levels: [Int]) -> Int {
        let target = log(max(columns, 0.1))
        return levels.indices.min { abs(log(CGFloat(levels[$0])) - target) < abs(log(CGFloat(levels[$1])) - target) } ?? 0
    }

    /// How many columns a pinch at the continuous column count `columns` lays out, like Photos:
    /// enough for a row of tiles `width / columns` wide (`ceil`), so a partial column overflows
    /// the right edge. A step re-wraps the rows, so near a boundary it holds `current` until the
    /// pinch is `margin` past it, rather than flicking back and forth.
    static func zoomColumnCount(forColumns columns: CGFloat, current: Int, margin: CGFloat = 0) -> Int {
        let exact = max(1, Int(ceil(columns - 1e-6)))
        guard margin > 0, exact != current else { return exact }
        if exact > current { return columns > CGFloat(current) + margin ? exact : current }
        return columns < CGFloat(current - 1) - margin ? exact : current
    }

    /// `value` inside `min...max`, resisting progressively beyond either end.
    static func rubberBand(_ value: CGFloat, min lower: CGFloat, max upper: CGFloat, stiffness: CGFloat = 0.25) -> CGFloat {
        if value > upper { return upper * pow(value / upper, stiffness) }
        if value < lower { return lower * pow(value / lower, stiffness) }
        return value
    }

    static var savedLevel: Int {
        get { UserDefaults.standard.object(forKey: defaultsKey) as? Int ?? defaultLevel }
        set { UserDefaults.standard.set(newValue, forKey: defaultsKey) }
    }
}
