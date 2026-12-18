import UIKit

/// Review's photo filter (`photo-core` `PhotoFilter`).
enum ReviewFilter: Int, CaseIterable {
    case all
    case selects
    case completed

    var dto: PhotoFilterDto {
        switch self {
        case .all: return .all
        case .selects: return .selects
        case .completed: return .completed
        }
    }

    var title: String {
        switch self {
        case .all: return "All Photos"
        case .selects: return "Selects"
        case .completed: return "Completed"
        }
    }

    /// The filter one segment to the left (`-1`) or right (`+1`), or `nil` past either end.
    func neighbor(_ step: Int) -> ReviewFilter? {
        ReviewFilter(rawValue: rawValue + step)
    }

    /// This filter's photo count from the catalog counts.
    func count(in counts: Counts) -> UInt32 {
        switch self {
        case .all: return counts.all
        case .selects: return counts.selects
        case .completed: return counts.completed
        }
    }

    struct Counts: Equatable {
        var all: UInt32 = 0
        var selects: UInt32 = 0
        var completed: UInt32 = 0

        /// `all` defaults to `fallbackTotal` when the catalog can't be counted.
        init(_ dto: CatalogCountsDto?, fallbackTotal: UInt32 = 0, extraAll: UInt32 = 0) {
            all = (dto?.total ?? fallbackTotal) + extraAll
            selects = dto?.selects ?? 0
            completed = dto?.completed ?? 0
        }

        init() {}
    }

    /// Segment label with a live count, e.g. `All Photos  1,204`.
    func segmentTitle(count: UInt32) -> String {
        "\(title)  \(count.formatted())"
    }
}

/// Native iOS 26 segmented control: **All Photos** | **Selects** | **Completed** with live counts. The system
/// draws the track and the Liquid Glass thumb itself, so it isn't wrapped in a glass surface
/// (that shows as a second background around the track) and keeps the system title colours.
final class ReviewFilterBar: UIView {
    static let height: CGFloat = 36

    var onChange: ((ReviewFilter) -> Void)?

    private let control = UISegmentedControl(items: ReviewFilter.allCases.map(\.title))
    private let swipeThumb = UIView()
    private var swipeOrigin: ReviewFilter?
    private var counts: ReviewFilter.Counts?

    var filter: ReviewFilter {
        get { swipeOrigin ?? ReviewFilter(rawValue: control.selectedSegmentIndex) ?? .all }
        set { control.selectedSegmentIndex = newValue.rawValue }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        control.selectedSegmentIndex = ReviewFilter.all.rawValue
        // Three labels with counts: size segments to their titles so long counts don't truncate.
        control.apportionsSegmentWidthsByContent = false
        // Monospaced digits so the counts don't jiggle the segment widths as they change.
        let font = UIFontMetrics(forTextStyle: .subheadline).scaledFont(
            for: .monospacedDigitSystemFont(ofSize: 13, weight: .medium),
            maximumPointSize: 17
        )
        control.setTitleTextAttributes([.font: font], for: .normal)
        control.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            UISelectionFeedbackGenerator().selectionChanged()
            self.onChange?(self.filter)
        }, for: .valueChanged)
        control.translatesAutoresizingMaskIntoConstraints = false
        addSubview(control)
        swipeThumb.isUserInteractionEnabled = false
        swipeThumb.backgroundColor = UIColor { traits in
            traits.userInterfaceStyle == .dark ? .white.withAlphaComponent(0.20) : .black.withAlphaComponent(0.10)
        }
        swipeThumb.layer.cornerCurve = .continuous
        swipeThumb.isHidden = true
        addSubview(swipeThumb)

        NSLayoutConstraint.activate([
            control.topAnchor.constraint(equalTo: topAnchor),
            control.bottomAnchor.constraint(equalTo: bottomAnchor),
            control.leadingAnchor.constraint(equalTo: leadingAnchor),
            control.trailingAnchor.constraint(equalTo: trailingAnchor),
            control.heightAnchor.constraint(equalToConstant: Self.height),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    // Give UIKit and the interactive thumb the same content-aware segment boundaries.
    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width > 0 else { return }
        let attributes = control.titleTextAttributes(for: .normal)
        let widths = ReviewFilter.allCases.map {
            ceil(((control.titleForSegment(at: $0.rawValue) ?? "") as NSString).size(withAttributes: attributes).width)
        }
        let padding = (bounds.width - widths.reduce(0, +)) / CGFloat(widths.count)
        for (index, width) in widths.enumerated() {
            let value = max(1, width + padding)
            if control.widthForSegment(at: index) != value {
                control.setWidth(value, forSegmentAt: index)
            }
        }
    }

    private func segmentFrame(_ filter: ReviewFilter) -> CGRect {
        let index = filter.rawValue
        let leading = (0..<index).reduce(CGFloat.zero) { $0 + control.widthForSegment(at: $1) }
        let width = control.widthForSegment(at: index)
        let x = effectiveUserInterfaceLayoutDirection == .rightToLeft ? bounds.width - leading - width : leading
        return CGRect(x: x, y: 0, width: width, height: bounds.height).insetBy(dx: 2, dy: 2)
    }

    // UISegmentedControl has no fractional selection. Hand the highlight back to UIKit at rest.
    func trackSwipe(to target: ReviewFilter, progress: CGFloat) {
        if swipeOrigin == nil {
            layoutIfNeeded()
            swipeOrigin = filter
            control.isUserInteractionEnabled = false
            UIView.performWithoutAnimation {
                control.selectedSegmentIndex = UISegmentedControl.noSegment
                control.layoutIfNeeded()
            }
            swipeThumb.isHidden = false
        }
        let start = segmentFrame(filter)
        let end = segmentFrame(target)
        swipeThumb.layer.cornerRadius = start.height / 2
        swipeThumb.frame = CGRect(x: start.minX + (end.minX - start.minX) * progress,
                                  y: start.minY, width: start.width + (end.width - start.width) * progress,
                                  height: start.height)
    }

    func finishSwipe(at selection: ReviewFilter) {
        guard swipeOrigin != nil else { return }
        swipeOrigin = nil
        swipeThumb.isHidden = true
        control.isUserInteractionEnabled = true
        UIView.performWithoutAnimation {
            filter = selection
            control.layoutIfNeeded()
        }
    }

    func setCounts(_ next: ReviewFilter.Counts) {
        guard next != counts else { return }
        counts = next
        setNeedsLayout()
        for filter in ReviewFilter.allCases {
            control.setTitle(filter.segmentTitle(count: filter.count(in: next)), forSegmentAt: filter.rawValue)
        }
    }
}

extension ReviewFilter {
    /// Posted when Review's filter changes in Review or from the Edit filmstrip, so both stay in
    /// sync. `userInfo[userInfoKey]` is the new `ReviewFilter`; `object` is the sender.
    static let didChangeNotification = Notification.Name("ReviewFilter.didChange")
    static let userInfoKey = "filter"
}
