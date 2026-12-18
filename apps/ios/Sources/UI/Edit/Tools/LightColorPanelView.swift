import UIKit

/// The **Light & Color** tool: Exposure, Contrast, Highlights, Shadows and White Balance
/// (Temperature & Tint) precision sliders plus **Reset Adjustments**.
///
/// Values are `photo-core`'s (`LightAndColorDto`); the panel only reports intent. A drag is
/// bracketed by `onBegin(label)` … `onEnd()` with live `onChange` values (one gesture = one undo
/// step); double-tap resets and Reset Adjustments are discrete `onSet` changes.
final class LightColorPanelView: UIView {
    var onBegin: ((String) -> Void)?
    var onChange: ((LightAndColorDto) -> Void)?
    var onEnd: (() -> Void)?
    /// A discrete (non-drag) change with its undo label.
    var onSet: ((LightAndColorDto, String) -> Void)?

    private(set) var values = LightAndColorDto(exposureEv: 0, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0)
    let scrollView = UIScrollView()
    private let stack = UIStackView()
    private var sliders: [WritableKeyPath<LightAndColorDto, Float>: AdjustmentSlider] = [:]
    private let resetButton = UIButton(configuration: .plain())

    override init(frame: CGRect) {
        super.init(frame: frame)
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        scrollView.alwaysBounceVertical = true
        scrollView.showsVerticalScrollIndicator = false
        addSubview(scrollView)
        stack.axis = .vertical
        stack.spacing = AppTheme.Spacing.m
        stack.translatesAutoresizingMaskIntoConstraints = false
        scrollView.addSubview(stack)
        NSLayoutConstraint.activate([
            scrollView.topAnchor.constraint(equalTo: topAnchor),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor),
            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: scrollView.contentLayoutGuide.topAnchor, constant: AppTheme.Spacing.xs),
            stack.bottomAnchor.constraint(equalTo: scrollView.contentLayoutGuide.bottomAnchor, constant: -AppTheme.Spacing.l),
            stack.leadingAnchor.constraint(equalTo: scrollView.frameLayoutGuide.leadingAnchor, constant: AppTheme.Spacing.l),
            stack.trailingAnchor.constraint(equalTo: scrollView.frameLayoutGuide.trailingAnchor, constant: -AppTheme.Spacing.l),
        ])

        let percent = { (title: String, colors: [UIColor]?) in
            AdjustmentSlider.Spec(
                title: title,
                range: -1...1,
                format: AdjustmentFormat.percent,
                spokenFormat: { AdjustmentFormat.spoken($0 * 100, digits: 0) },
                step: 0.05,
                trackColors: colors
            )
        }
        addGroup("Light", [
            (\.exposureEv, AdjustmentSlider.Spec(
                title: "Exposure",
                range: -5...5,
                format: AdjustmentFormat.ev,
                spokenFormat: { AdjustmentFormat.spoken($0, digits: 2, suffix: " EV") },
                step: 0.1
            )),
            (\.contrast, percent("Contrast", nil)),
            (\.highlights, percent("Highlights", nil)),
            (\.shadows, percent("Shadows", nil)),
        ])
        addGroup("White Balance", [
            (\.temperature, percent("Temperature", [UIColor(red: 0.25, green: 0.5, blue: 1, alpha: 1), UIColor(white: 0.85, alpha: 1), UIColor(red: 1, green: 0.72, blue: 0.2, alpha: 1)])),
            (\.tint, percent("Tint", [UIColor(red: 0.3, green: 0.8, blue: 0.35, alpha: 1), UIColor(white: 0.85, alpha: 1), UIColor(red: 0.9, green: 0.3, blue: 0.85, alpha: 1)])),
        ])

        var config = UIButton.Configuration.plain()
        config.title = "Reset Adjustments"
        config.image = UIImage(systemName: "arrow.counterclockwise")
        config.imagePadding = 6
        config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 13, weight: .medium)
        config.baseForegroundColor = AppTheme.accentPrimary
        config.contentInsets = NSDirectionalEdgeInsets(top: 10, leading: 0, bottom: 10, trailing: 0)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = AppTheme.Font.control
            return attrs
        }
        resetButton.configuration = config
        resetButton.contentHorizontalAlignment = .leading
        resetButton.addAction(UIAction { [weak self] _ in self?.resetAll() }, for: .primaryActionTriggered)
        stack.addArrangedSubview(resetButton)
        updateResetButton()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Shows `photo-core`'s values (a slider being dragged keeps its own).
    func apply(_ light: LightAndColorDto) {
        values = light
        for (keyPath, slider) in sliders {
            slider.setValue(light[keyPath: keyPath])
        }
        updateResetButton()
    }

    var isDragging: Bool { sliders.values.contains(where: \.isDragging) }

    private func addGroup(_ title: String, _ rows: [(WritableKeyPath<LightAndColorDto, Float>, AdjustmentSlider.Spec)]) {
        let header = UILabel()
        header.font = AppTheme.Font.sectionTitle
        header.textColor = AppTheme.textPrimary
        header.text = title
        header.adjustsFontForContentSizeCategory = true
        header.accessibilityTraits = .header
        stack.addArrangedSubview(header)
        stack.setCustomSpacing(AppTheme.Spacing.s, after: header)
        for (keyPath, spec) in rows {
            let slider = AdjustmentSlider(spec: spec)
            slider.onBegin = { [weak self] in self?.onBegin?(spec.title) }
            slider.onChange = { [weak self] value in
                guard let self else { return }
                self.values[keyPath: keyPath] = value
                self.updateResetButton()
                self.onChange?(self.values)
            }
            slider.onEnd = { [weak self] in self?.onEnd?() }
            slider.onReset = { [weak self] in
                guard let self else { return }
                var next = self.values
                next[keyPath: keyPath] = spec.defaultValue
                self.onSet?(next, "Reset \(spec.title)")
            }
            sliders[keyPath] = slider
            stack.addArrangedSubview(slider)
        }
        if let last = stack.arrangedSubviews.last { stack.setCustomSpacing(AppTheme.Spacing.xl, after: last) }
    }

    private func resetAll() {
        let neutral = LightAndColorDto(exposureEv: 0, contrast: 0, highlights: 0, shadows: 0, temperature: 0, tint: 0)
        guard values != neutral else { return }
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
        onSet?(neutral, "Reset Adjustments")
    }

    private func updateResetButton() {
        resetButton.isEnabled = !values.isIdentity
    }
}
