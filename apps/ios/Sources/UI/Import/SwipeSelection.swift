import UIKit

/// Pure range-selection model behind swipe-to-multi-select (Photos-app style).
///
/// The gesture starts on an anchor item; every item between the anchor and the finger takes the
/// anchor's *toggled* state. Items that leave the range again revert to their original state.
struct SwipeSelectionModel {
    let anchor: Int
    /// State applied to every item inside the swept range.
    let targetState: Bool
    private(set) var range: ClosedRange<Int>
    private var originalStates: [Int: Bool] = [:]

    /// - Parameters:
    ///   - anchor: Flattened index where the swipe began.
    ///   - isSelected: Current selection state lookup.
    init(anchor: Int, isSelected: (Int) -> Bool) {
        self.anchor = anchor
        self.targetState = !isSelected(anchor)
        self.range = anchor...anchor
        originalStates[anchor] = isSelected(anchor)
    }

    /// Changes required to apply the initial anchor toggle.
    var initialChanges: [(index: Int, selected: Bool)] {
        [(anchor, targetState)]
    }

    /// Extends/shrinks the swept range to `index`, returning only the items whose state must change.
    mutating func update(to index: Int, isSelected: (Int) -> Bool) -> [(index: Int, selected: Bool)] {
        let newRange = min(anchor, index)...max(anchor, index)
        guard newRange != range else { return [] }
        var changes: [(index: Int, selected: Bool)] = []
        // Items leaving the range revert to the state they had before the swipe.
        for i in range where !newRange.contains(i) {
            let original = originalStates[i] ?? isSelected(i)
            if isSelected(i) != original { changes.append((i, original)) }
        }
        for i in newRange where !range.contains(i) {
            if originalStates[i] == nil { originalStates[i] = isSelected(i) }
            if isSelected(i) != targetState { changes.append((i, targetState)) }
        }
        range = newRange
        return changes
    }
}

/// Drives `SwipeSelectionModel` from a one-finger horizontal-start pan over a grid, with edge
/// auto-scrolling. Vertical pans still scroll the grid normally.
final class SwipeSelectionController: NSObject, UIGestureRecognizerDelegate {
    /// Maps between flattened indexes and index paths, and reads/writes selection.
    struct Hooks {
        var index: (IndexPath) -> Int?
        var indexPath: (Int) -> IndexPath?
        var isSelected: (Int) -> Bool
        var setSelected: (Int, Bool) -> Void
        var didFinish: () -> Void
    }

    private weak var collectionView: UICollectionView?
    private let hooks: Hooks
    private let pan = UIPanGestureRecognizer()
    private var model: SwipeSelectionModel?
    private var displayLink: CADisplayLink?
    private var lastLocationInView: CGPoint = .zero
    private let feedback = UISelectionFeedbackGenerator()

    init(collectionView: UICollectionView, hooks: Hooks) {
        self.collectionView = collectionView
        self.hooks = hooks
        super.init()
        pan.addTarget(self, action: #selector(handlePan(_:)))
        pan.delegate = self
        pan.maximumNumberOfTouches = 1
        collectionView.addGestureRecognizer(pan)
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard gestureRecognizer === pan, let collectionView else { return true }
        let velocity = pan.velocity(in: collectionView)
        // Only a predominantly horizontal start begins selection; vertical drags scroll.
        guard abs(velocity.x) > abs(velocity.y) * 1.2 else { return false }
        return collectionView.indexPathForItem(at: pan.location(in: collectionView)) != nil
    }

    @objc private func handlePan(_ gesture: UIPanGestureRecognizer) {
        guard let collectionView else { return }
        switch gesture.state {
        case .began:
            let location = gesture.location(in: collectionView)
            guard let indexPath = collectionView.indexPathForItem(at: location), let anchor = hooks.index(indexPath) else {
                gesture.isEnabled = false
                gesture.isEnabled = true
                return
            }
            collectionView.isScrollEnabled = false
            let model = SwipeSelectionModel(anchor: anchor, isSelected: hooks.isSelected)
            model.initialChanges.forEach { hooks.setSelected($0.index, $0.selected) }
            self.model = model
            feedback.prepare()
            feedback.selectionChanged()
            lastLocationInView = gesture.location(in: collectionView.superview)
            startAutoScroll()
        case .changed:
            lastLocationInView = gesture.location(in: collectionView.superview)
            extendSelection(to: gesture.location(in: collectionView))
        default:
            stopAutoScroll()
            collectionView.isScrollEnabled = true
            if model != nil { hooks.didFinish() }
            model = nil
        }
    }

    private func extendSelection(to location: CGPoint) {
        guard let collectionView, var model else { return }
        guard let indexPath = collectionView.indexPathForItem(at: location) ?? nearestIndexPath(to: location),
              let index = hooks.index(indexPath)
        else { return }
        let changes = model.update(to: index, isSelected: hooks.isSelected)
        self.model = model
        guard !changes.isEmpty else { return }
        changes.forEach { hooks.setSelected($0.index, $0.selected) }
        feedback.selectionChanged()
    }

    /// Finger in a gutter between cells: use the closest visible cell on the same row band.
    private func nearestIndexPath(to location: CGPoint) -> IndexPath? {
        guard let collectionView else { return nil }
        return collectionView.indexPathsForVisibleItems
            .compactMap { path -> (IndexPath, CGFloat)? in
                guard let frame = collectionView.layoutAttributesForItem(at: path)?.frame else { return nil }
                let dx = max(frame.minX - location.x, 0, location.x - frame.maxX)
                let dy = max(frame.minY - location.y, 0, location.y - frame.maxY)
                return (path, dx * dx + dy * dy)
            }
            .min { $0.1 < $1.1 }?
            .0
    }

    // MARK: - Auto-scroll near the top/bottom edges

    private func startAutoScroll() {
        guard displayLink == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(autoScrollTick(_:)))
        link.add(to: .main, forMode: .common)
        displayLink = link
    }

    private func stopAutoScroll() {
        displayLink?.invalidate()
        displayLink = nil
    }

    @objc private func autoScrollTick(_ link: CADisplayLink) {
        guard let collectionView, let container = collectionView.superview, model != nil else { return }
        let frame = collectionView.frame.inset(by: collectionView.adjustedContentInset)
        let edge: CGFloat = 72
        let y = lastLocationInView.y
        var speed: CGFloat = 0
        if y < frame.minY + edge {
            speed = -((frame.minY + edge - y) / edge)
        } else if y > frame.maxY - edge {
            speed = (y - (frame.maxY - edge)) / edge
        }
        guard speed != 0 else { return }
        let delta = speed.clamped(to: -1.5...1.5) * 900 * CGFloat(link.targetTimestamp - link.timestamp)
        let minY = -collectionView.adjustedContentInset.top
        let maxY = max(minY, collectionView.contentSize.height + collectionView.adjustedContentInset.bottom - collectionView.bounds.height)
        let newY = (collectionView.contentOffset.y + delta).clamped(to: minY...maxY)
        guard newY != collectionView.contentOffset.y else { return }
        collectionView.contentOffset.y = newY
        extendSelection(to: container.convert(lastLocationInView, to: collectionView))
    }
}

extension Comparable {
    func clamped(to range: ClosedRange<Self>) -> Self {
        min(max(self, range.lowerBound), range.upperBound)
    }
}
