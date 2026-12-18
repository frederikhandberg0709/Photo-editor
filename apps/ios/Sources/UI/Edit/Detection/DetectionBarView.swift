import UIKit

/// The floating Liquid Glass bar of **Detect Faces & Plates**.
///
/// - Header: what was found ("3 faces · 1 plate", a spinner while detecting), **Scan Again**
///   and **Done**.
/// - Quick chips: **All Faces**, **All Plates**, **Clear**.
/// - While detections are selected: live **Corner Radius** and **Blur Intensity** sliders and
///   the screen's one prominent action, **Apply Blur (N)**.
///
/// Like the tool panels it only reports intent; `DetectionToolController` does the work.
final class DetectionBarView: UIView {
    struct State: Equatable {
        var isDetecting = false
        var failure: String?
        var faces = 0
        var plates = 0
        var selected = 0
        var borderRadius: Float = 0.35
        var intensity: Float = 0.75
    }

    var onSelectAll: ((DetectedObjectKindDto) -> Void)?
    var onClear: (() -> Void)?
    var onBorderRadius: ((Float) -> Void)?
    var onIntensity: ((Float) -> Void)?
    var onApply: (() -> Void)?
    var onRescan: (() -> Void)?
    var onDone: (() -> Void)?

    private(set) var state = State()

    private let surface = Glass.makeSurface(cornerRadius: AppTheme.Radius.panel)
    private let iconView = UIImageView(image: UIImage(systemName: "sparkles"))
    private let spinner = UIActivityIndicatorView(style: .medium)
    private let summaryLabel = UILabel()
    private let rescanButton = EditChrome.iconButton(systemImage: "arrow.clockwise", accessibilityLabel: "Scan Again")
    private let doneButton = EditChrome.iconButton(systemImage: "xmark", accessibilityLabel: "Done Detecting")
    let facesChip = DetectionBarView.makeChip(title: "All Faces", systemImage: "person.crop.square")
    let platesChip = DetectionBarView.makeChip(title: "All Plates", systemImage: "car")
    let clearChip = DetectionBarView.makeChip(title: "Clear", systemImage: nil)
    private let selectionControls = UIStackView()
    let radiusSlider: AdjustmentSlider
    let intensitySlider: AdjustmentSlider
    let applyButton = Glass.makeButton(title: "Apply Blur", systemImage: "drop.halffull", prominent: true)

    override init(frame: CGRect) {
        let percent = { (value: Float) in "\(Int((value * 100).rounded()))%" }
        let spokenPercent = { (value: Float) in "\(Int((value * 100).rounded())) percent" }
        radiusSlider = AdjustmentSlider(spec: AdjustmentSlider.Spec(title: "Corner Radius", range: 0...1, defaultValue: 0.35, format: percent, spokenFormat: spokenPercent, step: 0.05, fillOrigin: 0))
        intensitySlider = AdjustmentSlider(spec: AdjustmentSlider.Spec(title: "Blur Intensity", range: 0...1, defaultValue: 0.75, format: percent, spokenFormat: spokenPercent, step: 0.05, fillOrigin: 0))
        super.init(frame: frame)

        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)

        iconView.tintColor = AppTheme.aiDetected
        iconView.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)
        iconView.setContentHuggingPriority(.required, for: .horizontal)
        spinner.hidesWhenStopped = true
        summaryLabel.font = UIFont.monospacedDigitSystemFont(ofSize: 15, weight: .semibold)
        summaryLabel.adjustsFontForContentSizeCategory = true
        summaryLabel.textColor = AppTheme.textPrimary
        summaryLabel.lineBreakMode = .byTruncatingTail
        summaryLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        summaryLabel.accessibilityTraits = .header
        rescanButton.addAction(UIAction { [weak self] _ in self?.onRescan?() }, for: .primaryActionTriggered)
        doneButton.addAction(UIAction { [weak self] _ in self?.onDone?() }, for: .primaryActionTriggered)
        let header = UIStackView(arrangedSubviews: [iconView, spinner, summaryLabel, UIView(), rescanButton, doneButton])
        header.axis = .horizontal
        header.alignment = .center
        header.spacing = AppTheme.Spacing.s
        header.setCustomSpacing(0, after: rescanButton)

        facesChip.accessibilityLabel = "Select All Faces"
        platesChip.accessibilityLabel = "Select All Plates"
        clearChip.accessibilityLabel = "Clear Selection"
        facesChip.addAction(UIAction { [weak self] _ in self?.onSelectAll?(.face) }, for: .primaryActionTriggered)
        platesChip.addAction(UIAction { [weak self] _ in self?.onSelectAll?(.licensePlate) }, for: .primaryActionTriggered)
        clearChip.addAction(UIAction { [weak self] _ in self?.onClear?() }, for: .primaryActionTriggered)
        let chips = UIStackView(arrangedSubviews: [facesChip, platesChip, clearChip])
        chips.axis = .horizontal
        chips.spacing = AppTheme.Spacing.s
        chips.distribution = .fillProportionally

        radiusSlider.onChange = { [weak self] value in self?.onBorderRadius?(value) }
        radiusSlider.onReset = { [weak self] in
            guard let self else { return }
            self.radiusSlider.setValue(self.radiusSlider.spec.defaultValue)
            self.onBorderRadius?(self.radiusSlider.spec.defaultValue)
        }
        intensitySlider.onChange = { [weak self] value in self?.onIntensity?(value) }
        intensitySlider.onReset = { [weak self] in
            guard let self else { return }
            self.intensitySlider.setValue(self.intensitySlider.spec.defaultValue)
            self.onIntensity?(self.intensitySlider.spec.defaultValue)
        }
        applyButton.addAction(UIAction { [weak self] _ in self?.onApply?() }, for: .primaryActionTriggered)
        applyButton.accessibilityHint = "Adds an editable blur layer for each selected face and plate"
        selectionControls.axis = .vertical
        selectionControls.spacing = AppTheme.Spacing.m
        [radiusSlider, intensitySlider, applyButton].forEach(selectionControls.addArrangedSubview)

        let column = UIStackView(arrangedSubviews: [header, chips, selectionControls])
        column.axis = .vertical
        column.spacing = AppTheme.Spacing.m
        column.translatesAutoresizingMaskIntoConstraints = false
        surface.contentView.addSubview(column)

        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            column.topAnchor.constraint(equalTo: surface.contentView.topAnchor, constant: AppTheme.Spacing.xs),
            column.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor, constant: -AppTheme.Spacing.l),
            column.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            column.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -AppTheme.Spacing.xs),
            header.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            chips.heightAnchor.constraint(greaterThanOrEqualToConstant: AppTheme.minimumTouchTarget),
            selectionControls.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -(AppTheme.Spacing.l - AppTheme.Spacing.xs)),
            applyButton.heightAnchor.constraint(greaterThanOrEqualToConstant: AppTheme.minimumTouchTarget),
        ])
        chips.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -(AppTheme.Spacing.l - AppTheme.Spacing.xs)).isActive = true
        column.alignment = .leading
        header.trailingAnchor.constraint(equalTo: column.trailingAnchor).isActive = true

        apply(State(), animated: false)
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (bar: DetectionBarView, _: UITraitCollection) in
            bar.expandedHeightCache = nil
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private static func makeChip(title: String, systemImage: String?) -> UIButton {
        var config = UIButton.Configuration.gray()
        config.title = title
        config.image = systemImage.flatMap { UIImage(systemName: $0) }
        config.imagePadding = 5
        config.cornerStyle = .capsule
        config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 12, weight: .medium)
        config.contentInsets = NSDirectionalEdgeInsets(top: 7, leading: 12, bottom: 7, trailing: 12)
        config.titleLineBreakMode = .byTruncatingTail
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = AppTheme.Font.control
            return attrs
        }
        config.baseForegroundColor = AppTheme.textPrimary
        return UIButton(configuration: config)
    }

    /// `true` while the selection controls (sliders, Apply) are shown.
    var showsSelectionControls: Bool { !selectionControls.isHidden }

    func apply(_ newState: State, animated: Bool) {
        let expandedChanged = (newState.selected > 0) != (state.selected > 0) || selectionControls.isHidden == (newState.selected > 0)
        state = newState

        if newState.isDetecting {
            spinner.startAnimating()
            iconView.isHidden = true
            summaryLabel.text = "Detecting faces & plates…"
        } else {
            spinner.stopAnimating()
            iconView.isHidden = false
            if let failure = newState.failure {
                summaryLabel.text = "Detection failed"
                summaryLabel.accessibilityValue = failure
            } else {
                summaryLabel.text = DetectionToolController.summary(faces: newState.faces, plates: newState.plates)
                summaryLabel.accessibilityValue = newState.selected > 0 ? "\(newState.selected) selected" : nil
            }
        }
        rescanButton.isEnabled = !newState.isDetecting
        facesChip.isEnabled = newState.faces > 0
        platesChip.isEnabled = newState.plates > 0
        clearChip.isEnabled = newState.selected > 0

        if !radiusSlider.isDragging { radiusSlider.setValue(newState.borderRadius) }
        if !intensitySlider.isDragging { intensitySlider.setValue(newState.intensity) }
        var config = applyButton.configuration
        config?.title = "Apply Blur (\(newState.selected))"
        applyButton.configuration = config
        applyButton.accessibilityLabel = newState.selected == 1 ? "Apply Blur to 1 object" : "Apply Blur to \(newState.selected) objects"

        guard expandedChanged else { return }
        let changes = {
            self.selectionControls.isHidden = newState.selected == 0
            self.selectionControls.alpha = newState.selected == 0 ? 0 : 1
            self.superview?.layoutIfNeeded()
        }
        if animated, !UIAccessibility.isReduceMotionEnabled {
            UIView.animate(withDuration: 0.22, delay: 0, usingSpringWithDamping: 0.9, initialSpringVelocity: 0, options: [.allowUserInteraction], animations: changes)
        } else {
            changes()
        }
    }

    private var expandedHeightCache: (width: CGFloat, height: CGFloat)?

    /// Height of the bar at `width` with the selection controls shown. Measures each part on
    /// its own, so it never shows/hides views or dirties layout (it is called during layout).
    func expandedHeight(width: CGFloat) -> CGFloat {
        if let cache = expandedHeightCache, abs(cache.width - width) < 0.5 { return cache.height }
        // Column insets: leading l, trailing xs; controls and chips end l − xs earlier.
        let controlsWidth = max(width - 2 * AppTheme.Spacing.l, 1)
        func fitting(_ view: UIView) -> CGFloat {
            view.systemLayoutSizeFitting(
                CGSize(width: controlsWidth, height: UIView.layoutFittingCompressedSize.height),
                withHorizontalFittingPriority: .required,
                verticalFittingPriority: .fittingSizeLevel
            ).height
        }
        let spacing = AppTheme.Spacing.m
        let header = AppTheme.minimumTouchTarget
        let chips = max(AppTheme.minimumTouchTarget, facesChip.intrinsicContentSize.height)
        let sliders = fitting(radiusSlider) + fitting(intensitySlider)
        let apply = max(AppTheme.minimumTouchTarget, applyButton.intrinsicContentSize.height)
        let height = AppTheme.Spacing.xs + header + spacing + chips + spacing
            + sliders + spacing + spacing + apply + AppTheme.Spacing.l
        let rounded = ceil(height)
        expandedHeightCache = (width, rounded)
        return rounded
    }

}
