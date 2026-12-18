import UIKit

/// Where a new placed image (logo / overlay) comes from.
enum PlacedImageSource {
    case files, photos
}

/// The **Layers** page: **Add Blur** / **Add Image**, **Detect Faces & Plates**, the unified
/// layer stack (topmost first, the fixed **Source Photo** at the bottom) and the selected layer's
/// controls.
///
/// Rows: tap to select (synced with the canvas), the eye toggles visibility, long-press and
/// drag to reorder, swipe for Duplicate / Delete, context menu for Rename / Duplicate /
/// Show-Hide / Delete. Blur regions get shape, intensity and rectangle corner radius, placed
/// images **Opacity**, **Rotation** and the aspect-ratio lock. Like the other tool panels it only
/// reports intent; `photo-core` owns the stack.
final class LayersPanelView: UIView {
    struct Row: Equatable {
        enum Kind: Equatable { case source, blur, image }
        var id: String
        var name: String
        var kind: Kind
        var visible: Bool
        var assetPath: String?
    }

    var onSelect: ((String?) -> Void)?
    var onToggleVisibility: ((String) -> Void)?
    var onRename: ((String) -> Void)?
    var onDuplicate: ((String) -> Void)?
    var onDelete: ((String) -> Void)?
    /// Move a layer to an overlay index (`0` = directly above the Source Photo).
    var onMove: ((String, Int) -> Void)?
    var onPixelation: ((Bool) -> Void)?
    let stylePicker = UISegmentedControl(items: ["Gaussian", "Pixelated"])
    var onShape: ((BlurShapeDto) -> Void)?
    let shapePicker = UISegmentedControl(items: ["Rectangle", "Circle", "Ellipse"])
    var selectionMenu: UIMenu? { didSet { drawButton.menu = selectionMenu } }
    var onAddImage: ((PlacedImageSource) -> Void)?
    /// Start (`true`) or finish AI detection of faces and license plates.
    var onDetect: ((Bool) -> Void)?
    var onParameterBegin: ((LayerParameter) -> Void)?
    var onParameterChange: ((LayerParameter, Float) -> Void)?
    var onParameterEnd: (() -> Void)?
    /// A discrete (double-tap reset) change with its undo label.
    var onParameterSet: ((LayerParameter, Float, String) -> Void)?
    var onToggleAspectLock: (() -> Void)?
    /// Small thumbnails of placed image assets (by `asset_path`).
    var thumbnailProvider: ((String) -> UIImage?)?

    private(set) var rows: [Row] = []
    private(set) var selectedId: String?
    private(set) var isDetecting = false

    let tableView = UITableView(frame: .zero, style: .plain)
    let scrollView = UIScrollView()
    private var tableHeight: NSLayoutConstraint!
    private let drawButton = UIButton(configuration: .gray())
    private let addImageButton = UIButton(configuration: .gray())
    let detectButton = UIButton(configuration: .gray())
    private let controls = UIStackView()
    private let controlsTitle = UILabel()
    private let duplicateButton = EditChrome.iconButton(systemImage: "plus.square.on.square", accessibilityLabel: "Duplicate Layer")
    private let deleteButton = EditChrome.iconButton(systemImage: "trash", accessibilityLabel: "Delete Layer")
    private let aspectButton = EditChrome.iconButton(systemImage: "lock.fill", accessibilityLabel: "Lock Aspect Ratio")
    private let emptyLabel = UILabel()
    private var sliders: [LayerParameter: AdjustmentSlider] = [:]

    override init(frame: CGRect) {
        super.init(frame: frame)

        configureActionButton(drawButton, title: "Add Blur", systemImage: "rectangle.dashed")
        drawButton.showsMenuAsPrimaryAction = true
        configureActionButton(addImageButton, title: "Add Image", systemImage: "photo.badge.plus")
        addImageButton.accessibilityHint = "Places a logo or overlay from Files or Photos"
        addImageButton.showsMenuAsPrimaryAction = true
        addImageButton.menu = UIMenu(title: "Add Image", children: [
            UIAction(title: "Choose from Files", subtitle: "Transparent PNG or JPEG", image: UIImage(systemName: "folder")) { [weak self] _ in
                self?.onAddImage?(.files)
            },
            UIAction(title: "Choose from Photos", image: UIImage(systemName: "photo.on.rectangle")) { [weak self] _ in
                self?.onAddImage?(.photos)
            },
        ])
        let actionRow = UIStackView(arrangedSubviews: [drawButton, addImageButton])
        actionRow.axis = .horizontal
        actionRow.spacing = AppTheme.Spacing.s
        actionRow.distribution = .fillEqually
        configureActionButton(detectButton, title: "Detect Faces & Plates", systemImage: "sparkles")
        detectButton.accessibilityHint = "Finds faces and license plates on device to blur"
        detectButton.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.onDetect?(!self.isDetecting)
        }, for: .primaryActionTriggered)
        stylePicker.accessibilityLabel = "Blur style"
        stylePicker.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.onPixelation?(self.stylePicker.selectedSegmentIndex == 1)
        }, for: .valueChanged)
        shapePicker.addAction(UIAction { [weak self] _ in
            guard let self, LayerToolController.shapes.indices.contains(self.shapePicker.selectedSegmentIndex) else { return }
            self.onShape?(LayerToolController.shapes[self.shapePicker.selectedSegmentIndex])
        }, for: .valueChanged)
        let actions = UIStackView(arrangedSubviews: [actionRow, detectButton])
        actions.axis = .vertical
        actions.spacing = AppTheme.Spacing.s
        actions.translatesAutoresizingMaskIntoConstraints = false

        tableView.backgroundColor = .clear
        tableView.separatorStyle = .none
        tableView.rowHeight = 48
        tableView.dataSource = self
        tableView.delegate = self
        tableView.dragDelegate = self
        tableView.dropDelegate = self
        tableView.dragInteractionEnabled = true
        tableView.showsVerticalScrollIndicator = false
        // The whole page scrolls as one (short iPhone sheet detents); the list sizes to its rows.
        tableView.isScrollEnabled = false
        tableView.register(LayerRowCell.self, forCellReuseIdentifier: LayerRowCell.reuseIdentifier)
        tableView.translatesAutoresizingMaskIntoConstraints = false
        tableView.accessibilityLabel = "Layers"

        emptyLabel.text = "Use Add Blur to draw or paint with one finger. Pan and zoom with two fingers."
        emptyLabel.font = AppTheme.Font.readout
        emptyLabel.textColor = AppTheme.textSecondary
        emptyLabel.numberOfLines = 0
        emptyLabel.adjustsFontForContentSizeCategory = true

        configureControls()

        // One scrolling column: actions, the selected layer's controls (first, so its sliders
        // are in reach even at the iPhone sheet's short detent), then the stack.
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        scrollView.alwaysBounceVertical = true
        scrollView.showsVerticalScrollIndicator = false
        addSubview(scrollView)
        let column = UIStackView(arrangedSubviews: [actions, controls, tableView, emptyLabel])
        column.axis = .vertical
        column.spacing = AppTheme.Spacing.m
        column.isLayoutMarginsRelativeArrangement = true
        column.directionalLayoutMargins = NSDirectionalEdgeInsets(top: AppTheme.Spacing.xs, leading: AppTheme.Spacing.l, bottom: AppTheme.Spacing.l, trailing: AppTheme.Spacing.l)
        column.translatesAutoresizingMaskIntoConstraints = false
        scrollView.addSubview(column)
        tableHeight = tableView.heightAnchor.constraint(equalToConstant: 48)
        let detectHeight = detectButton.heightAnchor.constraint(greaterThanOrEqualToConstant: AppTheme.minimumTouchTarget)
        NSLayoutConstraint.activate([
            scrollView.topAnchor.constraint(equalTo: topAnchor),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor),
            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: trailingAnchor),
            column.topAnchor.constraint(equalTo: scrollView.contentLayoutGuide.topAnchor),
            column.bottomAnchor.constraint(equalTo: scrollView.contentLayoutGuide.bottomAnchor),
            column.leadingAnchor.constraint(equalTo: scrollView.frameLayoutGuide.leadingAnchor),
            column.trailingAnchor.constraint(equalTo: scrollView.frameLayoutGuide.trailingAnchor),
            actionRow.heightAnchor.constraint(greaterThanOrEqualToConstant: AppTheme.minimumTouchTarget),
            detectHeight,
            tableHeight,
        ])
        updateControls()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private func configureActionButton(_ button: UIButton, title: String, systemImage: String) {
        var config = UIButton.Configuration.gray()
        config.title = title
        config.image = UIImage(systemName: systemImage)
        config.imagePadding = 6
        config.cornerStyle = .capsule
        config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 13, weight: .medium)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = AppTheme.Font.control
            return attrs
        }
        config.titleLineBreakMode = .byTruncatingTail
        button.configuration = config
    }

    private func configureControls() {
        controls.axis = .vertical
        controls.spacing = AppTheme.Spacing.s

        controlsTitle.font = AppTheme.Font.sectionTitle
        controlsTitle.textColor = AppTheme.textPrimary
        controlsTitle.lineBreakMode = .byTruncatingTail
        controlsTitle.adjustsFontForContentSizeCategory = true
        controlsTitle.accessibilityTraits = .header
        duplicateButton.addAction(UIAction { [weak self] _ in
            guard let id = self?.selectedId else { return }
            self?.onDuplicate?(id)
        }, for: .primaryActionTriggered)
        deleteButton.addAction(UIAction { [weak self] _ in
            guard let id = self?.selectedId else { return }
            self?.onDelete?(id)
        }, for: .primaryActionTriggered)
        EditChrome.setIcon(deleteButton, systemImage: "trash", color: AppTheme.destructive)
        aspectButton.addAction(UIAction { [weak self] _ in self?.onToggleAspectLock?() }, for: .primaryActionTriggered)
        let header = UIStackView(arrangedSubviews: [controlsTitle, aspectButton, duplicateButton, deleteButton])
        header.axis = .horizontal
        header.alignment = .center
        header.spacing = 0
        controls.addArrangedSubview(header)
        controls.addArrangedSubview(stylePicker)
        controls.addArrangedSubview(shapePicker)

        let percent = { (value: Float) in "\(Int((value * 100).rounded()))%" }
        let spokenPercent = { (value: Float) in "\(Int((value * 100).rounded())) percent" }
        let specs: [(LayerParameter, AdjustmentSlider.Spec)] = [
            (.borderRadius, AdjustmentSlider.Spec(title: "Corner Radius", range: 0...1, defaultValue: 0.35, format: percent, spokenFormat: spokenPercent, step: 0.05, fillOrigin: 0)),
            (.intensity, AdjustmentSlider.Spec(title: "Blur Intensity", range: 0...1, defaultValue: 0.75, format: percent, spokenFormat: spokenPercent, step: 0.05, fillOrigin: 0)),
            (.opacity, AdjustmentSlider.Spec(title: "Opacity", range: 0...1, defaultValue: 1, format: percent, spokenFormat: spokenPercent, step: 0.05, fillOrigin: 0)),
            (.rotation, AdjustmentSlider.Spec(
                title: "Rotation",
                range: -180...180,
                format: AdjustmentFormat.degrees,
                spokenFormat: { AdjustmentFormat.spoken($0, digits: 1, suffix: " degrees") },
                step: 1
            )),
        ]
        for (parameter, spec) in specs {
            let slider = AdjustmentSlider(spec: spec)
            slider.onBegin = { [weak self] in self?.onParameterBegin?(parameter) }
            slider.onChange = { [weak self] value in self?.onParameterChange?(parameter, value) }
            slider.onEnd = { [weak self] in self?.onParameterEnd?() }
            slider.onReset = { [weak self] in self?.onParameterSet?(parameter, spec.defaultValue, "Reset \(spec.title)") }
            sliders[parameter] = slider
            controls.addArrangedSubview(slider)
        }

    }

    // MARK: - State

    /// Shows `photo-core`'s stack (sliders mid-drag keep their own values).
    func apply(graph: PhotoEditGraphDto?, selectedId: String?, isDetecting: Bool = false) {
        let layers = graph?.layers ?? []
        let newRows: [Row] = layers.reversed().map { layer in
            switch layer.kind {
            case .sourcePhoto:
                return Row(id: layer.id, name: layer.name, kind: .source, visible: true, assetPath: nil)
            case .blurRegion:
                return Row(id: layer.id, name: layer.name, kind: .blur, visible: layer.visible, assetPath: nil)
            case .placedImage(let placed):
                return Row(id: layer.id, name: layer.name, kind: .image, visible: layer.visible, assetPath: placed.assetPath)
            }
        }
        let selectionChanged = selectedId != self.selectedId
        self.selectedId = selectedId
        if newRows != rows {
            rows = newRows
            tableView.reloadData()
            tableHeight.constant = CGFloat(rows.count) * tableView.rowHeight
        } else if selectionChanged {
            for cell in tableView.visibleCells {
                guard let cell = cell as? LayerRowCell, let indexPath = tableView.indexPath(for: cell) else { continue }
                cell.setCurrent(rows[indexPath.row].id == selectedId)
            }
        }
        emptyLabel.isHidden = rows.count > 1
        setDetecting(isDetecting)
        updateControls(layer: selectedId.flatMap { id in layers.first { $0.id == id } })
    }

    private func setDetecting(_ detecting: Bool) {
        isDetecting = detecting
        guard var config = detectButton.configuration else { return }
        config.baseBackgroundColor = detecting ? AppTheme.accentPrimary : nil
        config.baseForegroundColor = detecting ? .white : AppTheme.textPrimary
        config.title = detecting ? "Done Detecting" : "Detect Faces & Plates"
        config.image = UIImage(systemName: detecting ? "checkmark" : "sparkles")
        detectButton.configuration = config
        detectButton.accessibilityValue = detecting ? "On" : "Off"
    }

    private func updateControls(layer: LayerDto? = nil) {
        stylePicker.isHidden = layer?.blur == nil
        stylePicker.selectedSegmentIndex = layer?.blur?.pixelated == true ? 1 : 0
        let shape = layer?.blur?.shape
        shapePicker.isHidden = shape == nil || shape?.isBrush == true
        shapePicker.accessibilityLabel = "Selected blur shape"
        shapePicker.selectedSegmentIndex = shape.flatMap { LayerToolController.shapes.firstIndex(of: $0) } ?? UISegmentedControl.noSegment
        controls.isHidden = layer == nil
        guard let layer else { return }
        controlsTitle.text = layer.name
        let blur = layer.blur
        let placed = layer.placed
        sliders[.borderRadius]?.isHidden = blur?.shape != .rectangle
        sliders[.intensity]?.isHidden = blur == nil
        sliders[.opacity]?.isHidden = placed == nil
        sliders[.rotation]?.isHidden = placed == nil
        aspectButton.isHidden = placed == nil
        if let blur {
            sliders[.borderRadius]?.setValue(blur.borderRadius)
            sliders[.intensity]?.setValue(blur.intensity)
        }
        if let placed {
            sliders[.opacity]?.setValue(placed.opacity)
            sliders[.rotation]?.setValue(placed.rotationDeg)
            EditChrome.setIcon(aspectButton, systemImage: placed.aspectLocked ? "lock.fill" : "lock.open", color: placed.aspectLocked ? AppTheme.accentPrimary : AppTheme.textSecondary)
            aspectButton.accessibilityValue = placed.aspectLocked ? "On" : "Off"
            aspectButton.accessibilityTraits = placed.aspectLocked ? [.button, .selected] : .button
            aspectButton.accessibilityHint = "Keeps the image's proportions while resizing"
        }
    }

    var isDraggingSlider: Bool { sliders.values.contains(where: \.isDragging) }

    func slider(_ parameter: LayerParameter) -> AdjustmentSlider? { sliders[parameter] }

    /// Number of overlay rows (everything above the Source Photo).
    private var overlayCount: Int { rows.filter { $0.kind != .source }.count }

    /// Row → overlay index (`0` = bottom overlay).
    private func overlayIndex(forRow row: Int) -> Int { overlayCount - 1 - row }

    private func contextMenu(for row: Row) -> UIMenu {
        UIMenu(children: [
            UIAction(title: "Rename…", image: UIImage(systemName: "pencil")) { [weak self] _ in self?.onRename?(row.id) },
            UIAction(title: "Duplicate", image: UIImage(systemName: "plus.square.on.square")) { [weak self] _ in self?.onDuplicate?(row.id) },
            UIAction(title: row.visible ? "Hide" : "Show", image: UIImage(systemName: row.visible ? "eye.slash" : "eye")) { [weak self] _ in
                self?.onToggleVisibility?(row.id)
            },
            UIAction(title: "Delete", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in self?.onDelete?(row.id) },
        ])
    }
}

// MARK: - Table

extension LayersPanelView: UITableViewDataSource, UITableViewDelegate, UITableViewDragDelegate, UITableViewDropDelegate {
    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        rows.count
    }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: LayerRowCell.reuseIdentifier, for: indexPath) as! LayerRowCell
        let row = rows[indexPath.row]
        cell.configure(row: row, thumbnail: row.assetPath.flatMap { thumbnailProvider?($0) }, isCurrent: row.id == selectedId)
        cell.onToggleVisibility = { [weak self] in self?.onToggleVisibility?(row.id) }
        return cell
    }

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: false)
        let row = rows[indexPath.row]
        UISelectionFeedbackGenerator().selectionChanged()
        onSelect?(row.kind == .source ? nil : row.id)
    }

    func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        let row = rows[indexPath.row]
        guard row.kind != .source else { return nil }
        let delete = UIContextualAction(style: .destructive, title: "Delete") { [weak self] _, _, done in
            self?.onDelete?(row.id)
            done(true)
        }
        delete.image = UIImage(systemName: "trash")
        let duplicate = UIContextualAction(style: .normal, title: "Duplicate") { [weak self] _, _, done in
            self?.onDuplicate?(row.id)
            done(true)
        }
        duplicate.image = UIImage(systemName: "plus.square.on.square")
        duplicate.backgroundColor = AppTheme.accentPrimary
        return UISwipeActionsConfiguration(actions: [delete, duplicate])
    }

    func tableView(_ tableView: UITableView, contextMenuConfigurationForRowAt indexPath: IndexPath, point: CGPoint) -> UIContextMenuConfiguration? {
        let row = rows[indexPath.row]
        guard row.kind != .source else { return nil }
        return UIContextMenuConfiguration(identifier: row.id as NSString, previewProvider: nil) { [weak self] _ in
            self?.contextMenu(for: row)
        }
    }

    // Reordering: long-press and drag a row (the Source Photo stays at the bottom).

    func tableView(_ tableView: UITableView, canMoveRowAt indexPath: IndexPath) -> Bool {
        rows[indexPath.row].kind != .source
    }

    func tableView(_ tableView: UITableView, targetIndexPathForMoveFromRowAt source: IndexPath, toProposedIndexPath proposed: IndexPath) -> IndexPath {
        IndexPath(row: min(proposed.row, max(overlayCount - 1, 0)), section: 0)
    }

    func tableView(_ tableView: UITableView, moveRowAt source: IndexPath, to destination: IndexPath) {
        guard source != destination else { return }
        let row = rows.remove(at: source.row)
        let target = min(destination.row, overlayCount)
        rows.insert(row, at: target)
        tableHeight.constant = CGFloat(rows.count) * tableView.rowHeight
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
        onMove?(row.id, overlayIndex(forRow: target))
    }

    func tableView(_ tableView: UITableView, itemsForBeginning session: UIDragSession, at indexPath: IndexPath) -> [UIDragItem] {
        let row = rows[indexPath.row]
        guard row.kind != .source else { return [] }
        let item = UIDragItem(itemProvider: NSItemProvider())
        item.localObject = row.id
        return [item]
    }

    func tableView(_ tableView: UITableView, dropSessionDidUpdate session: UIDropSession, withDestinationIndexPath destinationIndexPath: IndexPath?) -> UITableViewDropProposal {
        guard session.localDragSession != nil else { return UITableViewDropProposal(operation: .forbidden) }
        return UITableViewDropProposal(operation: .move, intent: .insertAtDestinationIndexPath)
    }

    func tableView(_ tableView: UITableView, performDropWith coordinator: UITableViewDropCoordinator) {
        // Local moves are delivered through `moveRowAt`.
    }
}

/// One row of the layer stack: icon or logo thumbnail, name and the eye toggle.
final class LayerRowCell: UITableViewCell {
    static let reuseIdentifier = "LayerRowCell"

    var onToggleVisibility: (() -> Void)?

    private let iconView = UIImageView()
    private let nameLabel = UILabel()
    private let eyeButton = UIButton(configuration: .plain())
    private let lockView = UIImageView(image: UIImage(systemName: "lock.fill"))
    private let highlight = UIView()
    private var row: LayersPanelView.Row?

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none

        highlight.layer.cornerRadius = AppTheme.Radius.row
        highlight.layer.cornerCurve = .continuous
        highlight.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(highlight)

        iconView.contentMode = .scaleAspectFit
        iconView.tintColor = AppTheme.textSecondary
        iconView.layer.cornerRadius = 6
        iconView.layer.cornerCurve = .continuous
        iconView.clipsToBounds = true
        iconView.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 15, weight: .medium)
        nameLabel.font = AppTheme.Font.control
        nameLabel.textColor = AppTheme.textPrimary
        nameLabel.lineBreakMode = .byTruncatingMiddle
        nameLabel.adjustsFontForContentSizeCategory = true

        var config = UIButton.Configuration.plain()
        config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 14, weight: .medium)
        config.contentInsets = .zero
        eyeButton.configuration = config
        eyeButton.addAction(UIAction { [weak self] _ in
            UISelectionFeedbackGenerator().selectionChanged()
            self?.onToggleVisibility?()
        }, for: .primaryActionTriggered)
        lockView.tintColor = AppTheme.textMuted
        lockView.contentMode = .center
        lockView.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 11, weight: .medium)

        for view in [iconView, nameLabel, eyeButton, lockView] as [UIView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview(view)
        }
        NSLayoutConstraint.activate([
            highlight.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 2),
            highlight.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -2),
            highlight.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            highlight.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            iconView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: AppTheme.Spacing.s),
            iconView.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            iconView.widthAnchor.constraint(equalToConstant: 30),
            iconView.heightAnchor.constraint(equalToConstant: 30),
            nameLabel.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: AppTheme.Spacing.m),
            nameLabel.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            nameLabel.trailingAnchor.constraint(lessThanOrEqualTo: eyeButton.leadingAnchor, constant: -AppTheme.Spacing.s),
            eyeButton.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            eyeButton.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            eyeButton.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            eyeButton.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            lockView.centerXAnchor.constraint(equalTo: eyeButton.centerXAnchor),
            lockView.centerYAnchor.constraint(equalTo: eyeButton.centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func configure(row: LayersPanelView.Row, thumbnail: UIImage?, isCurrent: Bool) {
        self.row = row
        nameLabel.text = row.name
        nameLabel.textColor = row.visible ? AppTheme.textPrimary : AppTheme.textMuted
        switch row.kind {
        case .source:
            iconView.image = UIImage(systemName: "photo")
            iconView.backgroundColor = .clear
        case .blur:
            iconView.image = UIImage(systemName: "rectangle.dashed")
            iconView.backgroundColor = .clear
        case .image:
            iconView.image = thumbnail ?? UIImage(systemName: "photo.artframe")
            iconView.backgroundColor = thumbnail == nil ? .clear : AppTheme.borderHairline
        }
        iconView.alpha = row.visible ? 1 : 0.45
        let isSource = row.kind == .source
        eyeButton.isHidden = isSource
        lockView.isHidden = !isSource
        EditChrome.setIcon(eyeButton, systemImage: row.visible ? "eye" : "eye.slash", color: row.visible ? AppTheme.textSecondary : AppTheme.textMuted)
        eyeButton.accessibilityLabel = row.visible ? "Hide \(row.name)" : "Show \(row.name)"
        setCurrent(isCurrent)

        let kind: String
        switch row.kind {
        case .source: kind = "Source photo, fixed bottom layer"
        case .blur: kind = "Blur region"
        case .image: kind = "Placed image"
        }
        accessibilityLabel = row.name
        accessibilityValue = [kind, row.visible ? nil : "Hidden"].compactMap { $0 }.joined(separator: ", ")
        accessibilityCustomActions = isSource ? nil : [UIAccessibilityCustomAction(name: row.visible ? "Hide" : "Show") { [weak self] _ in
            self?.onToggleVisibility?()
            return true
        }]
    }

    func setCurrent(_ isCurrent: Bool) {
        highlight.backgroundColor = isCurrent ? AppTheme.accentPrimary.withAlphaComponent(0.22) : .clear
        accessibilityTraits = isCurrent ? [.button, .selected] : .button
    }
}
