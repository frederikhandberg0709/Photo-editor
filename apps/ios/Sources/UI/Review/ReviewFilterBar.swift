import UIKit

/// Review's photo filter (`photo-core` `PhotoFilter`).
enum ReviewFilter: Int, CaseIterable {
    case all
    case selects

    var dto: PhotoFilterDto {
        switch self {
        case .all: return .all
        case .selects: return .selects
        }
    }

    var title: String {
        switch self {
        case .all: return "All Photos"
        case .selects: return "Selects"
        }
    }

    /// Segment label with a live count, e.g. `All Photos  1,204`.
    func segmentTitle(count: UInt32) -> String {
        "\(title)  \(count.formatted())"
    }
}

/// Floating Liquid Glass segmented control: **All Photos** | **Selects** with live counts.
final class ReviewFilterBar: UIView {
    static let height: CGFloat = 44

    var onChange: ((ReviewFilter) -> Void)?

    private let surface = Glass.makeSurface(cornerRadius: ReviewFilterBar.height / 2)
    private let control = UISegmentedControl(items: ReviewFilter.allCases.map(\.title))
    private var counts: [ReviewFilter: UInt32] = [:]

    var filter: ReviewFilter {
        get { ReviewFilter(rawValue: control.selectedSegmentIndex) ?? .all }
        set { control.selectedSegmentIndex = newValue.rawValue }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)

        control.selectedSegmentIndex = ReviewFilter.all.rawValue
        let font = UIFontMetrics(forTextStyle: .subheadline).scaledFont(
            for: .monospacedDigitSystemFont(ofSize: 13, weight: .medium),
            maximumPointSize: 17
        )
        control.setTitleTextAttributes([.font: font, .foregroundColor: AppTheme.textSecondary], for: .normal)
        control.setTitleTextAttributes([.font: font, .foregroundColor: AppTheme.textPrimary], for: .selected)
        control.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            UISelectionFeedbackGenerator().selectionChanged()
            self.onChange?(self.filter)
        }, for: .valueChanged)
        control.translatesAutoresizingMaskIntoConstraints = false
        surface.contentView.addSubview(control)

        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            surface.heightAnchor.constraint(equalToConstant: Self.height),
            control.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: AppTheme.Spacing.xs),
            control.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -AppTheme.Spacing.xs),
            control.centerYAnchor.constraint(equalTo: surface.contentView.centerYAnchor),
            control.heightAnchor.constraint(equalToConstant: Self.height - 2 * AppTheme.Spacing.xs),
            control.widthAnchor.constraint(greaterThanOrEqualToConstant: 260),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func setCounts(all: UInt32, selects: UInt32) {
        let next: [ReviewFilter: UInt32] = [.all: all, .selects: selects]
        guard next != counts else { return }
        counts = next
        for filter in ReviewFilter.allCases {
            let count = next[filter] ?? 0
            control.setTitle(filter.segmentTitle(count: count), forSegmentAt: filter.rawValue)
        }
    }
}

extension ReviewFilter {
    /// Posted when Review's filter changes in Review or from the Edit filmstrip, so both stay in
    /// sync. `userInfo[userInfoKey]` is the new `ReviewFilter`; `object` is the sender.
    static let didChangeNotification = Notification.Name("ReviewFilter.didChange")
    static let userInfoKey = "filter"
}
