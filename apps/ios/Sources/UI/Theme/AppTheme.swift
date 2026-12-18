import UIKit

/// Semantic color, type, and spacing tokens from docs/DESIGN.md §3–4.
/// Views never hardcode colors; they read these tokens.
enum AppTheme {
    // MARK: Colors

    static let canvasBackdrop = UIColor.dynamic(dark: 0x121214, light: 0xE5E5EA)
    static let surfaceBase = UIColor.dynamic(dark: 0x1A1A1D, light: 0xF5F5F7)
    static let surfaceElevated = UIColor.dynamic(dark: 0x242428, light: 0xFFFFFF)
    /// Opaque Reduce Transparency replacement for glass chrome.
    static let surfaceSolidChrome = UIColor.dynamic(dark: 0x1F1F23, light: 0xF5F5F7)

    static let borderHairline = UIColor.dynamic(darkWhite: 1, alpha: 0.10, lightWhite: 0, lightAlpha: 0.08)
    static let borderHover = UIColor.dynamic(darkWhite: 1, alpha: 0.22, lightWhite: 0, lightAlpha: 0.18)

    static let textPrimary = UIColor.dynamic(darkWhite: 1, alpha: 0.94, lightWhite: 0, lightAlpha: 0.90)
    static let textSecondary = UIColor.dynamic(darkWhite: 1, alpha: 0.65, lightWhite: 0, lightAlpha: 0.60)
    static let textMuted = UIColor.dynamic(darkWhite: 1, alpha: 0.42, lightWhite: 0, lightAlpha: 0.40)

    static let accentPrimary = UIColor.dynamic(dark: 0x0A84FF, light: 0x007AFF)
    /// Workflow flags: Select (culling), Completed (editing finished), Exported (in Photos).
    static let flagSelect = UIColor.dynamic(dark: 0xFF9F0A, light: 0xE08600)
    static let flagCompleted = UIColor.dynamic(dark: 0x30D158, light: 0x248A3D)
    static let flagExported = UIColor.dynamic(dark: 0x64D2FF, light: 0x0071A4)
    static let destructive = UIColor.dynamic(dark: 0xFF453A, light: 0xD70015)
    /// AI-detected face & license-plate outlines (unselected / selected).
    static let aiDetected = UIColor.dynamic(dark: 0x30D158, light: 0x248A3D)
    static let aiDetectedSelected = UIColor.dynamic(dark: 0x0A84FF, light: 0x007AFF)

    // MARK: Typography

    enum Font {
        static let screenTitle = UIFont.systemFont(ofSize: 28, weight: .bold)
        static let sectionTitle = scaled(.systemFont(ofSize: 15, weight: .semibold), .headline)
        static let control = scaled(.systemFont(ofSize: 13, weight: .medium), .subheadline)
        static let readout = scaled(.monospacedDigitSystemFont(ofSize: 12, weight: .regular), .footnote)
        static let readoutMedium = scaled(.monospacedDigitSystemFont(ofSize: 12, weight: .medium), .footnote)
        /// `RAW` / `JPG` format pills and micro labels (uppercase, +0.5 pt tracking).
        static let micro = UIFont.systemFont(ofSize: 10, weight: .semibold)

        private static func scaled(_ font: UIFont, _ style: UIFont.TextStyle) -> UIFont {
            UIFontMetrics(forTextStyle: style).scaledFont(for: font)
        }
    }

    // MARK: Spacing & Radii

    enum Spacing {
        static let xs: CGFloat = 4
        static let s: CGFloat = 8
        static let m: CGFloat = 12
        static let l: CGFloat = 16
        static let xl: CGFloat = 20
        static let xxl: CGFloat = 24
    }

    enum Radius {
        static let thumbnail: CGFloat = 8
        static let row: CGFloat = 12
        static let card: CGFloat = 18
        static let panel: CGFloat = 22
    }

    static let minimumTouchTarget: CGFloat = 44

    /// Attributed micro label text (`RAW`, `JPG`) with +0.5 pt tracking.
    static func microText(_ string: String, color: UIColor) -> NSAttributedString {
        NSAttributedString(string: string.uppercased(), attributes: [
            .font: Font.micro,
            .kern: 0.5,
            .foregroundColor: color,
        ])
    }
}

extension UIColor {
    static func dynamic(dark: UInt32, light: UInt32) -> UIColor {
        UIColor { traits in
            UIColor(hex: traits.userInterfaceStyle == .light ? light : dark)
        }
    }

    static func dynamic(darkWhite: CGFloat, alpha: CGFloat, lightWhite: CGFloat, lightAlpha: CGFloat) -> UIColor {
        UIColor { traits in
            traits.userInterfaceStyle == .light
                ? UIColor(white: lightWhite, alpha: lightAlpha)
                : UIColor(white: darkWhite, alpha: alpha)
        }
    }

    convenience init(hex: UInt32, alpha: CGFloat = 1) {
        self.init(
            red: CGFloat((hex >> 16) & 0xFF) / 255,
            green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255,
            alpha: alpha
        )
    }
}
