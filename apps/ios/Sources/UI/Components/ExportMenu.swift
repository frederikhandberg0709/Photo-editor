import UIKit

/// Menu building blocks shared by Edit and Review exports (which save to the Photos library).
@MainActor
enum ExportMenu {
    /// One action per newsroom preset; the preferred preset is checked. Picking one remembers it
    /// and calls `export` with its id.
    static func presetActions(store: PhotoStore, export: @escaping (String) -> Void) -> [UIMenuElement] {
        let presets = store.effectiveExportPresets()
        guard !presets.isEmpty else {
            return [UIAction(title: "No export presets", attributes: .disabled) { _ in }]
        }
        let preferredId = store.exports.preferredPreset?.id
        return presets.map { preset in
            UIAction(
                title: preset.name,
                subtitle: subtitle(for: preset),
                image: UIImage(systemName: "photo.badge.arrow.down"),
                state: preset.id == preferredId ? .on : .off
            ) { _ in
                store.exports.setPreferredPreset(id: preset.id)
                export(preset.id)
            }
        }
    }

    /// A "Preset ▸" submenu that only changes the remembered preset.
    static func presetPicker(store: PhotoStore) -> UIMenu {
        let presets = store.effectiveExportPresets()
        let preferred = store.exports.preferredPreset
        return UIMenu(
            title: "Preset",
            subtitle: preferred?.name,
            image: UIImage(systemName: "slider.horizontal.below.rectangle"),
            children: presets.map { preset in
                UIAction(title: preset.name, subtitle: subtitle(for: preset), state: preset.id == preferred?.id ? .on : .off) { _ in
                    store.exports.setPreferredPreset(id: preset.id)
                }
            }
        )
    }

    static func subtitle(for preset: ExportPresetDto) -> String {
        let size = preset.maxLongEdgePx == 0 ? "Full size" : "\(preset.maxLongEdgePx) px"
        return "\(size) · \(preset.jpegQuality)%"
    }
}
