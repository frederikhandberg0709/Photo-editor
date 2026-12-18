import UIKit

/// iPhone (compact width): the Edit tools in a native detent bottom sheet (Liquid Glass at its
/// partial detents). The canvas stays live and interactive behind both detents, so crop
/// handles and the photo can be used while the sheet is up; the workspace keeps the photo clear
/// of the sheet via `onFrameChange`.
final class EditToolSheetViewController: UIViewController, UISheetPresentationControllerDelegate {
    static let compactDetent = UISheetPresentationController.Detent.Identifier("edit.tools.compact")

    let panel = EditToolPanelView(floating: false, pages: [.light, .crop, .layers])
    /// The sheet's top edge moved (detent change, drag, rotation) — in window coordinates.
    var onFrameChange: ((CGRect) -> Void)?
    var onDismiss: (() -> Void)?

    private var lastReportedFrame: CGRect = .null

    init() {
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .pageSheet
        if let sheet = sheetPresentationController {
            sheet.detents = [
                .custom(identifier: Self.compactDetent) { _ in 300 },
                .medium(),
            ]
            sheet.selectedDetentIdentifier = .medium
            sheet.largestUndimmedDetentIdentifier = .medium
            sheet.prefersGrabberVisible = true
            sheet.prefersScrollingExpandsWhenScrolledToEdge = false
            sheet.prefersEdgeAttachedInCompactHeight = true
            sheet.widthFollowsPreferredContentSizeWhenEdgeAttached = true
            sheet.delegate = self
        }
        preferredContentSize = CGSize(width: 420, height: 0)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .clear
        panel.frame = view.bounds
        panel.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(panel)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        reportFrame()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        reportFrame()
    }

    /// Picks the detent that suits `page` (Crop's controls fit the compact detent).
    func selectDetent(for page: EditPanelPage, animated: Bool) {
        guard let sheet = sheetPresentationController else { return }
        let identifier: UISheetPresentationController.Detent.Identifier = page == .crop ? Self.compactDetent : .medium
        guard sheet.selectedDetentIdentifier != identifier else { return }
        if animated {
            sheet.animateChanges { sheet.selectedDetentIdentifier = identifier }
        } else {
            sheet.selectedDetentIdentifier = identifier
        }
    }

    private func reportFrame() {
        guard let window = view.window else { return }
        let frame = view.convert(view.bounds, to: window)
        guard frame != lastReportedFrame else { return }
        lastReportedFrame = frame
        onFrameChange?(frame)
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        onDismiss?()
    }

    func sheetPresentationControllerDidChangeSelectedDetentIdentifier(_ sheetPresentationController: UISheetPresentationController) {
        view.setNeedsLayout()
    }
}
