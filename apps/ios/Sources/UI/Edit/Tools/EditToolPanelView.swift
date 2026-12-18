import UIKit

/// A page of the adaptive Edit inspector.
enum EditPanelPage: String, CaseIterable {
    case light, crop, layers, info

    var title: String {
        switch self {
        case .light: return "Light"
        case .crop: return "Crop"
        case .layers: return "Layers"
        case .info: return "Info"
        }
    }

    var accessibilityName: String {
        switch self {
        case .light: return "Light & Color"
        case .crop: return "Crop & Straighten"
        case .layers: return "Layers"
        case .info: return "Info"
        }
    }

    /// The tab tool this page edits (`nil` for Info, which is not a tool). Layers records
    /// `.placedImage` instead while a placed image is selected.
    var tool: EditToolDto? {
        switch self {
        case .light: return .lightAndColor
        case .crop: return .cropAndStraighten
        case .layers: return .blur
        case .info: return nil
        }
    }

    /// The page showing a tab's saved tool (tools without a page yet open Light & Color).
    init(tool: EditToolDto) {
        switch tool {
        case .cropAndStraighten: self = .crop
        case .blur, .placedImage, .aiDetect: self = .layers
        default: self = .light
        }
    }
}

/// Which side the iPad inspector docks to.
enum EditPanelSide: String {
    case leading, trailing
}

/// The adaptive inspector container: a page switcher (Light & Color · Crop & Straighten ·
/// Layers · Info) above the active tool.
///
/// - `floating` (iPad / regular width): a Liquid Glass panel with **dock left/right** and
///   **collapse** buttons.
/// - Otherwise a plain view hosted by the iPhone's detent bottom sheet (whose own glass
///   background shows through).
final class EditToolPanelView: UIView {
    let pages: [EditPanelPage]
    let lightPanel = LightColorPanelView()
    let cropPanel = CropPanelView()
    let layersPanel = LayersPanelView()
    let infoView = EditInspectorView(floating: false)

    var onSelectPage: ((EditPanelPage) -> Void)?
    var onToggleSide: (() -> Void)?
    var onCollapse: (() -> Void)?

    private(set) var page: EditPanelPage
    private let surface: UIVisualEffectView
    private let heading = UILabel()
    private let segments: UISegmentedControl
    private let sideButton = EditChrome.iconButton(systemImage: "rectangle.lefthalf.inset.filled", accessibilityLabel: "Dock Left")
    private let collapseButton = EditChrome.iconButton(systemImage: "xmark", accessibilityLabel: "Hide Inspector")
    private let content = UIView()

    init(floating: Bool, pages: [EditPanelPage] = EditPanelPage.allCases) {
        self.pages = pages
        page = pages.first ?? .light
        surface = floating ? Glass.makeSurface(cornerRadius: AppTheme.Radius.panel) : UIVisualEffectView(effect: nil)
        segments = UISegmentedControl(items: pages.map(\.title))
        super.init(frame: .zero)

        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)
        segments.selectedSegmentIndex = 0
        segments.translatesAutoresizingMaskIntoConstraints = false
        segments.addAction(UIAction { [weak self] _ in
            guard let self, self.pages.indices.contains(self.segments.selectedSegmentIndex) else { return }
            self.onSelectPage?(self.pages[self.segments.selectedSegmentIndex])
        }, for: .valueChanged)
        segments.accessibilityLabel = "Inspector Tool"

        heading.font = .preferredFont(forTextStyle: .headline)
        heading.adjustsFontForContentSizeCategory = true
        heading.accessibilityTraits = .header
        heading.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let header = UIStackView(arrangedSubviews: [floating ? heading : segments])
        header.axis = .horizontal
        header.alignment = .center
        header.spacing = AppTheme.Spacing.xs
        header.translatesAutoresizingMaskIntoConstraints = false
        if floating {
            sideButton.addAction(UIAction { [weak self] _ in self?.onToggleSide?() }, for: .primaryActionTriggered)
            collapseButton.addAction(UIAction { [weak self] _ in self?.onCollapse?() }, for: .primaryActionTriggered)
            let info = EditChrome.iconButton(systemImage: "info.circle", accessibilityLabel: "Photo Info")
            info.addAction(UIAction { [weak self] _ in self?.onSelectPage?(.info) }, for: .primaryActionTriggered)
            header.addArrangedSubview(info)
            header.addArrangedSubview(sideButton)
            header.addArrangedSubview(collapseButton)
        }

        content.translatesAutoresizingMaskIntoConstraints = false
        surface.contentView.addSubview(header)
        surface.contentView.addSubview(content)
        for view in [lightPanel, cropPanel, layersPanel, infoView] as [UIView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(view)
            NSLayoutConstraint.activate([
                view.topAnchor.constraint(equalTo: content.topAnchor),
                view.bottomAnchor.constraint(equalTo: content.bottomAnchor),
                view.leadingAnchor.constraint(equalTo: content.leadingAnchor),
                view.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            ])
        }
        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            header.topAnchor.constraint(equalTo: surface.contentView.topAnchor, constant: floating ? AppTheme.Spacing.s : AppTheme.Spacing.l),
            header.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            header.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: floating ? -AppTheme.Spacing.xs : -AppTheme.Spacing.l),
            header.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            content.topAnchor.constraint(equalTo: header.bottomAnchor, constant: AppTheme.Spacing.m),
            content.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor),
            content.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor),
        ])
        show(page: page)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Shows `page` (no callback).
    func show(page newPage: EditPanelPage) {
        let target = pages.contains(newPage) ? newPage : (pages.first ?? .light)
        page = target
        heading.text = target.accessibilityName
        segments.selectedSegmentIndex = pages.firstIndex(of: target) ?? 0
        lightPanel.isHidden = target != .light
        cropPanel.isHidden = target != .crop
        layersPanel.isHidden = target != .layers
        infoView.isHidden = target != .info
    }

    func setSide(_ side: EditPanelSide) {
        let next: EditPanelSide = side == .leading ? .trailing : .leading
        EditChrome.setIcon(sideButton, systemImage: next == .leading ? "rectangle.lefthalf.inset.filled" : "rectangle.righthalf.inset.filled")
        sideButton.accessibilityLabel = next == .leading ? "Dock Left" : "Dock Right"
    }

    /// Fills every page from the active photo's state.
    func configure(photo: PhotoItemDto?, graph: PhotoEditGraphDto?, history: HistoryStateDto?, cropFrameIsPortrait: Bool, selectedLayerId: String?, isDetecting: Bool = false) {
        let adjustments = graph?.sourceAdjustments
        layersPanel.apply(graph: graph, selectedId: selectedLayerId, isDetecting: isDetecting)
        if let light = adjustments?.lightAndColor { lightPanel.apply(light) }
        cropPanel.apply(geometry: adjustments?.geometry, frameIsPortrait: cropFrameIsPortrait)
        if !infoView.isHidden || pages.contains(.info) {
            infoView.configure(photo: photo, graph: graph, history: history)
        }
    }
}
