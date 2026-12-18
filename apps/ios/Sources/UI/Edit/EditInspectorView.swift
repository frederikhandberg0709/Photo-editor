import UIKit

/// The active photo's file info, its current Light & Color / Crop values, the layer stack and
/// history depth (read-only; the interactive tool panels plug into this container).
///
/// `floating`: the iPad Liquid Glass panel. Otherwise a plain view for the iPhone Info sheet.
final class EditInspectorView: UIView {
    private let surface: UIVisualEffectView
    private let scrollView = UIScrollView()
    private let stack = UIStackView()

    init(floating: Bool = true) {
        surface = floating ? Glass.makeSurface(cornerRadius: AppTheme.Radius.panel) : UIVisualEffectView(effect: nil)
        super.init(frame: .zero)
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        scrollView.alwaysBounceVertical = true
        surface.contentView.addSubview(scrollView)
        stack.axis = .vertical
        stack.spacing = AppTheme.Spacing.l
        stack.translatesAutoresizingMaskIntoConstraints = false
        scrollView.addSubview(stack)
        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            scrollView.topAnchor.constraint(equalTo: surface.contentView.topAnchor),
            scrollView.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor),
            scrollView.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scrollView.contentLayoutGuide.topAnchor, constant: AppTheme.Spacing.l),
            stack.bottomAnchor.constraint(equalTo: scrollView.contentLayoutGuide.bottomAnchor, constant: -AppTheme.Spacing.l),
            stack.leadingAnchor.constraint(equalTo: scrollView.frameLayoutGuide.leadingAnchor, constant: AppTheme.Spacing.l),
            stack.trailingAnchor.constraint(equalTo: scrollView.frameLayoutGuide.trailingAnchor, constant: -AppTheme.Spacing.l),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func configure(photo: PhotoItemDto?, graph: PhotoEditGraphDto?, history: HistoryStateDto?) {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        guard let photo else { return }

        var info: [(String, String)] = [
            ("Format", photo.format.badgeTitle),
            ("Size", "\(photo.width) × \(photo.height)"),
        ]
        if let captured = photo.capturedUnixSecs {
            info.append(("Captured", Date(timeIntervalSince1970: TimeInterval(captured)).formatted(date: .abbreviated, time: .shortened)))
        }
        info.append(("Select", photo.isFlagged ? "Flagged" : "—"))
        addSection(title: photo.fileName, rows: info)

        let adjustments = graph?.sourceAdjustments
        if let light = adjustments?.lightAndColor {
            addSection(title: "Light & Color", rows: [
                ("Exposure", Self.signed(light.exposureEv, suffix: " EV")),
                ("Contrast", Self.signed(light.contrast * 100, digits: 0)),
                ("Highlights", Self.signed(light.highlights * 100, digits: 0)),
                ("Shadows", Self.signed(light.shadows * 100, digits: 0)),
                ("Temperature", Self.signed(light.temperature * 100, digits: 0)),
                ("Tint", Self.signed(light.tint * 100, digits: 0)),
            ])
        }
        if let geometry = adjustments?.geometry {
            let crop = geometry.crop
            addSection(title: "Crop & Straighten", rows: [
                ("Crop", geometry.isIdentity && crop.width >= 0.9999 ? "Original" : "\(Int((crop.width * 100).rounded()))% × \(Int((crop.height * 100).rounded()))%"),
                ("Straighten", String(format: "%+.1f°", geometry.straightenDeg)),
                ("Rotation", "\(Int(geometry.quarterTurns % 4) * 90)°"),
            ])
        }
        if let graph {
            let rows: [(String, String)] = graph.layers.reversed().map { layer in
                let kind: String
                switch layer.kind {
                case .sourcePhoto: kind = "Photo"
                case .blurRegion: kind = "Blur"
                case .placedImage: kind = "Image"
                }
                return ("\(layer.visible ? "●" : "○")  \(layer.name)", kind)
            }
            addSection(title: "Layers", rows: rows)
        }
        if let history {
            addSection(title: "History", rows: [
                ("Undo", history.nextUndoLabel ?? "—"),
                ("Steps", "\(history.undoCount)"),
            ])
        }
    }

    private func addSection(title: String, rows: [(String, String)]) {
        let section = UIStackView()
        section.axis = .vertical
        section.spacing = 6
        let header = UILabel()
        header.font = AppTheme.Font.sectionTitle
        header.textColor = AppTheme.textPrimary
        header.text = title
        header.lineBreakMode = .byTruncatingMiddle
        header.adjustsFontForContentSizeCategory = true
        header.accessibilityTraits = .header
        section.addArrangedSubview(header)
        for (label, value) in rows {
            let name = UILabel()
            name.font = AppTheme.Font.control
            name.textColor = AppTheme.textSecondary
            name.text = label
            name.adjustsFontForContentSizeCategory = true
            let valueLabel = UILabel()
            valueLabel.font = AppTheme.Font.readoutMedium
            valueLabel.textColor = AppTheme.textPrimary
            valueLabel.text = value
            valueLabel.textAlignment = .right
            valueLabel.adjustsFontForContentSizeCategory = true
            valueLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
            let row = UIStackView(arrangedSubviews: [name, valueLabel])
            row.axis = .horizontal
            row.spacing = AppTheme.Spacing.s
            row.isAccessibilityElement = true
            row.accessibilityLabel = "\(label), \(value)"
            section.addArrangedSubview(row)
        }
        stack.addArrangedSubview(section)
    }

    private static func signed(_ value: Float, digits: Int = 2, suffix: String = "") -> String {
        let rounded = (value * powf(10, Float(digits))).rounded() / powf(10, Float(digits))
        if rounded == 0 { return String(format: "%.\(digits)f", 0.0) + suffix }
        return String(format: "%+.\(digits)f", rounded) + suffix
    }
}

/// iPhone Info sheet hosting the inspector content.
final class EditInfoViewController: UIViewController {
    private let inspector = EditInspectorView(floating: false)

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Info"
        view.backgroundColor = .clear
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        inspector.frame = view.bounds
        inspector.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(inspector)
    }

    func configure(photo: PhotoItemDto?, graph: PhotoEditGraphDto?, history: HistoryStateDto?) {
        loadViewIfNeeded()
        inspector.configure(photo: photo, graph: graph, history: history)
    }
}
