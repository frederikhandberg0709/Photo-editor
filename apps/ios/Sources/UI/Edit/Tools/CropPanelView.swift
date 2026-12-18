import UIKit

/// Controls of the **Crop & Straighten** tool (the frame itself is `CropOverlayView` on the
/// canvas): the Straighten dial, aspect presets (Free, Original, 3:2, 4:3, 16:9, 1:1) with a
/// landscape/portrait flip, 90° rotate, Reset and Done.
final class CropPanelView: UIView {
    var onStraightenBegin: (() -> Void)?
    var onStraightenChange: ((Float) -> Void)?
    var onStraightenEnd: (() -> Void)?
    var onStraightenReset: (() -> Void)?
    var onAspect: ((CropAspectPreset, Bool) -> Void)?
    var onRotate: ((Bool) -> Void)?
    var onReset: (() -> Void)?
    var onDone: (() -> Void)?

    let dial = StraightenDialView()
    /// Two rows of three equal chips, so every preset is visible in a 320 pt panel.
    private let aspectGrid = UIStackView()
    private var aspectButtons: [CropAspectPreset: UIButton] = [:]
    private let orientationButton = UIButton(configuration: .plain())
    private let rotateLeftButton = UIButton(configuration: .plain())
    private let rotateRightButton = UIButton(configuration: .plain())
    private let resetButton = UIButton(configuration: .plain())
    private let doneButton = UIButton(configuration: .plain())

    private var selectedPreset: CropAspectPreset? = .free
    private var isPortrait = false
    /// Orientation of the current frame (what a new fixed ratio should follow).
    private var frameIsPortrait = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        dial.translatesAutoresizingMaskIntoConstraints = false
        dial.onBegin = { [weak self] in self?.onStraightenBegin?() }
        dial.onChange = { [weak self] value in self?.onStraightenChange?(value) }
        dial.onEnd = { [weak self] in self?.onStraightenEnd?() }
        dial.onReset = { [weak self] in self?.onStraightenReset?() }

        aspectGrid.axis = .vertical
        aspectGrid.spacing = 6
        aspectGrid.translatesAutoresizingMaskIntoConstraints = false
        var row: UIStackView?
        for (index, preset) in CropAspectPreset.allCases.enumerated() {
            if index % 3 == 0 {
                let next = UIStackView()
                next.axis = .horizontal
                next.distribution = .fillEqually
                next.spacing = 6
                aspectGrid.addArrangedSubview(next)
                row = next
            }
            let button = UIButton(configuration: Self.chipConfiguration(title: preset.title, selected: false))
            button.addAction(UIAction { [weak self] _ in self?.selectAspect(preset) }, for: .primaryActionTriggered)
            button.accessibilityLabel = preset == .free ? "Free aspect ratio" : "\(preset.title) aspect ratio"
            aspectButtons[preset] = button
            row?.addArrangedSubview(button)
        }

        Self.configureIcon(orientationButton, systemImage: "rectangle.portrait.rotate", label: "Switch Portrait or Landscape")
        orientationButton.addAction(UIAction { [weak self] _ in self?.flipOrientation() }, for: .primaryActionTriggered)
        Self.configureIcon(rotateLeftButton, systemImage: "rotate.left", label: "Rotate 90° Left")
        rotateLeftButton.addAction(UIAction { [weak self] _ in self?.onRotate?(false) }, for: .primaryActionTriggered)
        Self.configureIcon(rotateRightButton, systemImage: "rotate.right", label: "Rotate 90° Right")
        rotateRightButton.addAction(UIAction { [weak self] _ in self?.onRotate?(true) }, for: .primaryActionTriggered)

        var reset = UIButton.Configuration.plain()
        reset.title = "Reset"
        reset.baseForegroundColor = AppTheme.accentPrimary
        reset.titleTextAttributesTransformer = Self.font(AppTheme.Font.control)
        resetButton.configuration = reset
        resetButton.accessibilityLabel = "Reset Crop"
        resetButton.addAction(UIAction { [weak self] _ in self?.onReset?() }, for: .primaryActionTriggered)

        var done = UIButton.Configuration.plain()
        done.title = "Done"
        done.baseForegroundColor = AppTheme.accentPrimary
        done.titleTextAttributesTransformer = Self.font(UIFont.systemFont(ofSize: 15, weight: .semibold))
        doneButton.configuration = done
        doneButton.addAction(UIAction { [weak self] _ in self?.onDone?() }, for: .primaryActionTriggered)

        let spacer = UIView()
        spacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let actions = UIStackView(arrangedSubviews: [rotateLeftButton, rotateRightButton, orientationButton, spacer, resetButton, doneButton])
        actions.axis = .horizontal
        actions.alignment = .center
        actions.spacing = 2
        actions.translatesAutoresizingMaskIntoConstraints = false

        let straightenTitle = UILabel()
        straightenTitle.font = AppTheme.Font.sectionTitle
        straightenTitle.textColor = AppTheme.textPrimary
        straightenTitle.text = "Straighten"
        straightenTitle.adjustsFontForContentSizeCategory = true
        straightenTitle.accessibilityTraits = .header
        straightenTitle.translatesAutoresizingMaskIntoConstraints = false
        let aspectTitle = UILabel()
        aspectTitle.font = AppTheme.Font.sectionTitle
        aspectTitle.textColor = AppTheme.textPrimary
        aspectTitle.text = "Aspect Ratio"
        aspectTitle.adjustsFontForContentSizeCategory = true
        aspectTitle.accessibilityTraits = .header
        aspectTitle.translatesAutoresizingMaskIntoConstraints = false

        [straightenTitle, dial, aspectTitle, aspectGrid, actions].forEach(addSubview)
        let inset = AppTheme.Spacing.l
        NSLayoutConstraint.activate([
            straightenTitle.topAnchor.constraint(equalTo: topAnchor, constant: AppTheme.Spacing.xs),
            straightenTitle.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
            dial.topAnchor.constraint(equalTo: straightenTitle.bottomAnchor, constant: 2),
            dial.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
            dial.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset),

            aspectTitle.topAnchor.constraint(equalTo: dial.bottomAnchor, constant: AppTheme.Spacing.l),
            aspectTitle.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
            aspectGrid.topAnchor.constraint(equalTo: aspectTitle.bottomAnchor, constant: AppTheme.Spacing.s),
            aspectGrid.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset),
            aspectGrid.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset),

            actions.topAnchor.constraint(equalTo: aspectGrid.bottomAnchor, constant: AppTheme.Spacing.m),
            actions.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset - 10),
            actions.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -(inset - 10)),
            actions.bottomAnchor.constraint(lessThanOrEqualTo: bottomAnchor, constant: -AppTheme.Spacing.s),
        ])
        apply(geometry: nil, frameIsPortrait: false)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Shows `photo-core`'s geometry. `frameIsPortrait`: the current crop frame is taller than wide.
    func apply(geometry: CropAndStraightenDto?, frameIsPortrait: Bool) {
        self.frameIsPortrait = frameIsPortrait
        dial.setValue(geometry?.straightenDeg ?? 0)
        let identified = CropAspectPreset.identify(geometry?.aspectRatioLock)
        selectedPreset = identified.preset
        isPortrait = identified.portrait
        for (preset, button) in aspectButtons {
            let selected = preset == selectedPreset
            button.configuration = Self.chipConfiguration(title: preset.title, selected: selected)
            button.accessibilityTraits = selected ? [.button, .selected] : .button
        }
        orientationButton.isEnabled = selectedPreset?.hasOrientation == true
        EditChrome.setIcon(orientationButton, systemImage: isPortrait ? "rectangle.portrait.rotate" : "rectangle.landscape.rotate")
        resetButton.isEnabled = geometry.map { !$0.isIdentity || $0.aspectRatioLock != nil } ?? false
    }

    private func selectAspect(_ preset: CropAspectPreset) {
        UISelectionFeedbackGenerator().selectionChanged()
        // A fixed ratio follows the frame's current orientation (Photos-like).
        let portrait = preset == selectedPreset ? isPortrait : frameIsPortrait
        onAspect?(preset, portrait)
    }

    private func flipOrientation() {
        guard let selectedPreset, selectedPreset.hasOrientation else { return }
        UISelectionFeedbackGenerator().selectionChanged()
        onAspect?(selectedPreset, !isPortrait)
    }

    private static func chipConfiguration(title: String, selected: Bool) -> UIButton.Configuration {
        var config = selected ? UIButton.Configuration.filled() : UIButton.Configuration.gray()
        config.cornerStyle = .capsule
        config.title = title
        config.baseBackgroundColor = selected ? AppTheme.accentPrimary : AppTheme.borderHairline
        config.baseForegroundColor = selected ? .white : AppTheme.textPrimary
        config.contentInsets = NSDirectionalEdgeInsets(top: 7, leading: 12, bottom: 7, trailing: 12)
        config.titleTextAttributesTransformer = font(UIFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold))
        return config
    }

    private static func configureIcon(_ button: UIButton, systemImage: String, label: String) {
        var config = UIButton.Configuration.plain()
        config.image = UIImage(systemName: systemImage)
        config.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 17, weight: .medium)
        config.baseForegroundColor = AppTheme.textPrimary
        config.contentInsets = .zero
        button.configuration = config
        button.accessibilityLabel = label
        button.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            button.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            button.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
        ])
    }

    private static func font(_ font: UIFont) -> UIConfigurationTextAttributesTransformer {
        UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = font
            return attrs
        }
    }
}
