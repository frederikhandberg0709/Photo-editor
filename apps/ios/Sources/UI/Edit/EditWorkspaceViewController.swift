import CoreImage
import UIKit

/// The Edit workspace: multi-photo tabs over a 120 Hz Metal / Core Image canvas.
///
/// - **Tabs** (`photo-core` owns order, active tab and per-tab view state): a floating Liquid
///   Glass tab strip on iPad / regular width (drag to reorder, close, **+**, Tab Overview), a
///   compact tab pill on iPhone (swipe to switch, tap for the Tab Overview card grid).
///   Switching restores each tab's zoom/pan (and keeps its tool & selected layer) instantly:
///   editing proxies of every open tab stay decoded in memory and the canvas only swaps its
///   lazy Core Image graph.
/// - **Canvas** (`PhotoCanvasView`): GPU preview of the proxy with the live non-destructive edit
///   graph, pinch/pan, double-tap 100%, press-and-hold Before. Zooming past the proxy's pixel
///   density swaps in the full-resolution original.
/// - **Chrome**: Undo, Redo, Flag, Completed, Before/After, Inspector toggle and Export. On iPad they sit
///   in the top bar. Compact widths keep Undo and Flag visible and put secondary actions
///   under More. A collapsible filmstrip is synced with
///   Review's filter, and a single tap on the photo hides all chrome.
/// - **Tools** (`EditToolPanelView`): Light & Color, Crop & Straighten and Layers (plus Info on
///   iPad) in the floating glass inspector on iPad (dock left/right, collapse) or a detent
///   bottom sheet on iPhone. The floating toolbar also opens Blur directly. The tab's `active_tool` picks the
///   page. Crop mode (`CropToolController`) shows the whole photo under an interactive crop
///   frame. Layers mode (`LayerToolController`) draws, selects and manipulates blur regions and
///   placed images directly on the canvas while pan/zoom keep working elsewhere. Every slider
///   drag, crop drag, straighten and layer manipulation is one `photo-core` gesture, i.e. one
///   undo step.
/// - **Detect Faces & Plates** (`DetectionToolController`): on-device Apple Neural Engine
///   detection with tappable canvas outlines, a floating Liquid Glass bar (All Faces / All
///   Plates / Clear, live Border Radius & Blur Intensity preview, **Apply Blur (N)**) and one
///   undo step per apply. The tab's `active_tool` is `ai_detect` while it is on.
///
/// Keyboard: ⌘Z / ⇧⌘Z undo/redo, ⌘W close tab, ⌘1…9 tabs, ⌃⇥ / ⌃⇧⇥ next/previous tab,
/// ←/→ previous/next photo, F flag, ⇧F completed, Z 100%, \ Before/After, ⌘I inspector, C crop,
/// L layers, B draw blur, D detect faces & plates, ⌘D duplicate layer, ⌫ delete layer,
/// Return finish crop / apply detected blur, Esc cancel drawing / deselect / clear detections /
/// leave crop / leave detection / back.
final class EditWorkspaceViewController: UIViewController {
    private enum SourceTier: Int, Comparable {
        case thumbnail, proxy, full
        static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }
    }

    private struct ActiveSource {
        let photoId: String
        let image: CGImage
        let tier: SourceTier
    }

    private enum DefaultsKey {
        static let filmstripCollapsed = "edit.filmstripCollapsed"
        static let inspectorVisible = "edit.inspectorVisible"
        static let panelPage = "edit.panelPage"
        static let panelSide = "edit.panelSide"
    }

    private let store: PhotoStore
    private var filter: ReviewFilter

    // Tabs & catalog
    private var tabItems: [String: TabItemDto] = [:]
    private var tabs: [EditTabModel] = []
    private(set) var activeTabId: String?
    private var catalog: [String: PhotoItemDto] = [:]
    private var filmstripPhotos: [PhotoItemDto] = []
    /// In-memory viewports so switching never round-trips through persistence.
    private var viewports: [String: CanvasViewport] = [:]

    // Active photo
    private(set) var activePhotoId: String?
    private var graph: PhotoEditGraphDto?
    private var history: HistoryStateDto?
    private var source: ActiveSource?
    private var thumbnailTicket: RenditionTicket?
    private var fullResolutionOperation: Operation?
    private var fullResolutionRequestedFor: String?
    private var lastViewedPersistWork: DispatchWorkItem?
    private var isApplyingLocalChange = false

    // Views
    let canvas = PhotoCanvasView()
    private let topBar = UIView()
    private(set) var isSelectingBlur = false
    private let selectionBar = UIStackView()
    private let brushBar = Glass.makeSurface(cornerRadius: 26)
    let brushSizeSlider = UISlider()
    private let brushReadout = UILabel()
    let brushPreview = UIView()
    private let selectionUndo = Glass.makeButton(title: nil, systemImage: "arrow.uturn.backward")
    let selectionButton = Glass.makeButton(title: "Select", systemImage: "rectangle.dashed")
    private let selectionDone = Glass.makeButton(title: nil, systemImage: "checkmark", prominent: true)
    /// Interactive glass: the bar gives the native Liquid Glass response under the finger.
    let toolDock = Glass.makeSurface(cornerRadius: 28, interactive: true)
    private var toolScrubber: ToolBarScrubber?
    /// The glass stand-in while the iPhone tab pill grows into the filmstrip (or back).
    private var morphSurface: UIVisualEffectView?
    private var morphGeneration = 0
    private var headerShown = true
    private var glidesFitInsets = false
    private var isTogglingChrome = false
    let blurButton = EditChrome.toolButton("Blur", symbol: "drop.halffull")
    private let adjustButton = EditChrome.toolButton("Adjust", symbol: "slider.horizontal.3")
    private let cropButton = EditChrome.toolButton("Crop", symbol: "crop")
    private let layersButton = EditChrome.toolButton("Layers", symbol: "square.3.layers.3d")
    private let shapeBar = Glass.makeSurface(cornerRadius: 22)
    private let selectionLayers = Glass.makeButton(title: nil, systemImage: "square.3.layers.3d")
    let styleButton = UIButton(configuration: .plain())
    let intensitySlider = AdjustmentSlider(spec: .init(
        title: "Intensity", range: 0...1, defaultValue: 0.75,
        format: { "\(Int(($0 * 100).rounded()))%" },
        spokenFormat: { "\(Int(($0 * 100).rounded())) percent" }, step: 0.05, fillOrigin: 0
    ))
    private let sizeRow = UIStackView()
    private static let shapeOptions = [("Rectangle", "rectangle.dashed"), ("Circle", "circle.dashed"),
                                       ("Ellipse", "oval"), ("Brush", "paintbrush")]
    private let shapeButtons = EditWorkspaceViewController.shapeOptions.map { EditChrome.iconButton(systemImage: $0.1, accessibilityLabel: $0.0) }
    private let backButton = Glass.makeButton(title: nil, systemImage: "chevron.left")
    private lazy var tabStrip = EditTabStripView(pipeline: store.renditions)
    private(set) lazy var tabPill = EditTabPillView(pipeline: store.renditions)
    private let actionsSurface = Glass.makeSurface(cornerRadius: EditChrome.barHeight / 2)
    let undoButton = EditChrome.iconButton(systemImage: "arrow.uturn.backward", accessibilityLabel: "Undo")
    private let redoButton = EditChrome.iconButton(systemImage: "arrow.uturn.forward", accessibilityLabel: "Redo")
    private let flagButton = EditChrome.iconButton(systemImage: "flag", accessibilityLabel: "Flag")
    private let completedButton = EditChrome.iconButton(systemImage: "flag.pattern.checkered", accessibilityLabel: "Mark Completed")
    private let beforeButton = EditChrome.iconButton(systemImage: "square.split.2x1", accessibilityLabel: "Before and After")
    private let inspectorButton = EditChrome.iconButton(systemImage: "sidebar.right", accessibilityLabel: "Inspector")
    private let detectButton = EditChrome.iconButton(systemImage: "sparkles", accessibilityLabel: "Detect Faces and Plates")
    private let exportButton = Glass.makeButton(title: "Export", systemImage: "square.and.arrow.up", prominent: true)
    /// Secondary actions on compact screens.
    private let moreButton = Glass.makeButton(title: nil, systemImage: "ellipsis")
    private weak var infoSheet: EditInfoViewController?
    private(set) lazy var filmstrip = EditFilmstripView(pipeline: store.renditions)
    private let filmstripSwipeUp = UISwipeGestureRecognizer()
    /// iPhone: swipe down on the photo (at Fit) to open the strip, up to close it.
    private let canvasSwipeDown = UISwipeGestureRecognizer()
    private let canvasSwipeUp = UISwipeGestureRecognizer()
    private let filmstripExpandButton = Glass.makeButton(title: nil, systemImage: "chevron.up")
    private let zoomChip = Glass.makeSurface(style: .clear, cornerRadius: 17, interactive: true)
    private let zoomLabel = UILabel()
    private let beforeBadge = Glass.makeSurface(style: .clear, cornerRadius: 15)
    let toolPanel = EditToolPanelView(floating: true)
    private weak var toolSheet: EditToolSheetViewController?
    /// Top of the iPhone tools sheet in view coordinates (`nil` when it is not up).
    private var toolSheetTop: CGFloat?
    private let cropOverlay = CropOverlayView()
    private(set) var cropTool: CropToolController?
    let layerOverlay = LayerOverlayView()
    private(set) var layerTool: LayerToolController?
    private let imageImporter = PlacedImageImporter()
    let detectionOverlay = DetectionOverlayView()
    let detectionBar = DetectionBarView()
    private(set) var detectionTool: DetectionToolController?
    /// Detect Faces & Plates is on (follows the tab's `active_tool`).
    private(set) var wantsDetection = false
    private var detectionSideConstraints: [NSLayoutConstraint] = []
    /// Horizontal space available between the safe area and the inspector.
    private let canvasAreaGuide = UILayoutGuide()
    private var canvasAreaLeading: NSLayoutConstraint!
    private var canvasAreaTrailing: NSLayoutConstraint!
    /// Photo whose Light & Color slider gesture is open.
    private var lightGesturePhotoId: String?
    private let statusCapsule = StatusCapsuleView()
    private let bottomGuide = UILayoutGuide()

    private var regularConstraints: [NSLayoutConstraint] = []
    private var compactConstraints: [NSLayoutConstraint] = []
    private var panelLeadingConstraints: [NSLayoutConstraint] = []
    private var panelTrailingConstraints: [NSLayoutConstraint] = []
    private var bottomToFilmstrip: NSLayoutConstraint!
    private lazy var compactZoomChipTop = zoomChip.topAnchor.constraint(equalTo: topBar.bottomAnchor, constant: AppTheme.Spacing.s)
    private var bottomToExpandButton: NSLayoutConstraint!
    private var isChromeHidden = false
    private var messageResetWork: DispatchWorkItem?

    // iPhone: the filmstrip drops out of the tab pill on demand. Keep the iPad preference separate.
    private var browsingPhotos = false
    private var zoomDismissal: DispatchWorkItem?
    private var isFilmstripCollapsed: Bool {
        isCompact ? !browsingPhotos : UserDefaults.standard.bool(forKey: DefaultsKey.filmstripCollapsed)
    }

    private var isInspectorVisible: Bool {
        get { UserDefaults.standard.bool(forKey: DefaultsKey.inspectorVisible) }
        set { UserDefaults.standard.set(newValue, forKey: DefaultsKey.inspectorVisible) }
    }

    private var isCompact: Bool { traitCollection.horizontalSizeClass == .compact }

    /// The last selected inspector page.
    private var panelPage: EditPanelPage {
        get { UserDefaults.standard.string(forKey: DefaultsKey.panelPage).flatMap(EditPanelPage.init(rawValue:)) ?? .light }
        set { UserDefaults.standard.set(newValue.rawValue, forKey: DefaultsKey.panelPage) }
    }

    private var panelSide: EditPanelSide {
        get { UserDefaults.standard.string(forKey: DefaultsKey.panelSide).flatMap(EditPanelSide.init(rawValue:)) ?? .trailing }
        set { UserDefaults.standard.set(newValue.rawValue, forKey: DefaultsKey.panelSide) }
    }

    init(store: PhotoStore, filter: ReviewFilter = .all) {
        self.store = store
        self.filter = filter
        super.init(nibName: nil, bundle: nil)
        title = "Edit"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    deinit {
        thumbnailTicket?.cancel()
        fullResolutionOperation?.cancel()
    }

    // MARK: - Lifecycle

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.canvasBackdrop
        navigationItem.largeTitleDisplayMode = .never

        configureCanvas()
        configureChrome()
        applySizeClassLayout()
        applyInspectorState(animated: false)
        registerForTraitChanges([UITraitHorizontalSizeClass.self]) { (controller: EditWorkspaceViewController, _: UITraitCollection) in
            controller.applySizeClassLayout()
            controller.updateToolMode()
        }

        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(storeDidChange), name: PhotoStore.projectsDidChange, object: store)
        center.addObserver(self, selector: #selector(editsDidChange(_:)), name: PhotoStore.editsDidChange, object: store)
        center.addObserver(self, selector: #selector(reviewFilterDidChange(_:)), name: ReviewFilter.didChangeNotification, object: nil)

        reloadCatalog()
        reloadTabs(preferredActive: store.activeTabId())
        store.editImages.prefetchProxies(for: tabs.compactMap(\.photo))
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        navigationController?.setNavigationBarHidden(true, animated: animated)
        setInteractivePopEnabled(false)
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        becomeFirstResponder()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        if let activeTabId { saveViewport(for: activeTabId) }
        lastViewedPersistWork?.perform()
        finishLightGesture()
        if isMovingFromParent {
            exitCrop()
            exitLayers()
            exitDetection()
        }
        navigationController?.setNavigationBarHidden(false, animated: animated)
        setInteractivePopEnabled(true)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        updateFitInsets(layoutFirst: false)
    }

    override func didReceiveMemoryWarning() {
        super.didReceiveMemoryWarning()
        // Keep full resolution only while it is actually being inspected.
        if source?.tier == .full, canvas.viewport.isFit {
            releaseFullResolution()
        }
    }

    override var prefersStatusBarHidden: Bool { isChromeHidden }
    override var prefersHomeIndicatorAutoHidden: Bool { isChromeHidden }
    override var canBecomeFirstResponder: Bool { true }

    private func setInteractivePopEnabled(_ enabled: Bool) {
        // Edge/content swipes would fight with panning the photo.
        navigationController?.interactivePopGestureRecognizer?.isEnabled = enabled
        navigationController?.interactiveContentPopGestureRecognizer?.isEnabled = enabled
    }

    // MARK: - Setup

    private func configureCanvas() {
        canvas.frame = view.bounds
        canvas.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        canvas.onViewportChange = { [weak self] in
            self?.updateZoomChip()
            self?.positionBrushPreview()
            self?.layerTool?.render()
            self?.detectionTool?.render()
        }
        canvas.onZoomActivity = { [weak self] pinching in self?.showZoomReadout(pinching: pinching) }
        canvas.onSingleTap = { [weak self] point in self?.canvasTapped(at: point) }
        canvas.onBeforePress = { [weak self] _ in self?.updateBeforeState() }
        canvas.onNeedsSharperSource = { [weak self] in self?.loadFullResolutionIfNeeded() }
        view.addSubview(canvas)
        layerOverlay.frame = view.bounds
        layerOverlay.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        layerOverlay.isHidden = true
        view.addSubview(layerOverlay)
        detectionOverlay.frame = view.bounds
        detectionOverlay.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        detectionOverlay.isHidden = true
        view.addSubview(detectionOverlay)
        cropOverlay.frame = view.bounds
        cropOverlay.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        cropOverlay.isHidden = true
        view.addSubview(cropOverlay)
    }

    private func configureChrome() {
        topBar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(topBar)

        backButton.accessibilityLabel = "Back to Review"
        backButton.addAction(UIAction { [weak self] _ in self?.goBack() }, for: .primaryActionTriggered)

        tabStrip.onSelect = { [weak self] id in self?.activate(tabId: id) }
        tabStrip.onClose = { [weak self] id in self?.closeTab(id) }
        tabStrip.onMove = { [weak self] id, index in self?.moveTab(id, to: index) }
        tabStrip.onAdd = { [weak self] in self?.presentAddTab() }
        tabStrip.onOverview = { [weak self] in self?.presentOverview() }
        tabStrip.menuProvider = { [weak self] id in self?.tabMenu(for: id) }
        // iPhone has no visible tabs: the pill shows the photo and walks the project's photos.
        tabPill.onSwitch = { [weak self] direction in
            guard let self else { return }
            self.filmstrip.neighbour(direction).map(self.openPhoto)
        }
        tabPill.onTap = { [weak self] in
            guard let self else { return }
            self.setFilmstripCollapsed(!self.isFilmstripCollapsed)
        }

        undoButton.addAction(UIAction { [weak self] _ in self?.undo() }, for: .primaryActionTriggered)
        redoButton.addAction(UIAction { [weak self] _ in self?.redo() }, for: .primaryActionTriggered)
        flagButton.addAction(UIAction { [weak self] _ in self?.toggleFlag() }, for: .primaryActionTriggered)
        completedButton.addAction(UIAction { [weak self] _ in self?.toggleCompleted() }, for: .primaryActionTriggered)
        beforeButton.addAction(UIAction { [weak self] _ in self?.toggleBefore() }, for: .primaryActionTriggered)
        inspectorButton.addAction(UIAction { [weak self] _ in self?.toggleInspector() }, for: .primaryActionTriggered)
        detectButton.addAction(UIAction { [weak self] _ in self?.toggleDetection() }, for: .primaryActionTriggered)
        view.addLayoutGuide(canvasAreaGuide)
        configureToolDock()
        selectionUndo.accessibilityLabel = "Undo"
        selectionUndo.addAction(UIAction { [weak self] _ in self?.undo() }, for: .primaryActionTriggered)
        selectionDone.accessibilityLabel = "Done"
        selectionDone.addAction(UIAction { [weak self] _ in self?.setDrawBlurArmed(false) }, for: .primaryActionTriggered)
        selectionButton.showsMenuAsPrimaryAction = true
        selectionButton.accessibilityHint = "Draw with one finger. Pan or zoom with two fingers."
        selectionBar.translatesAutoresizingMaskIntoConstraints = false
        selectionBar.isHidden = true
        selectionBar.distribution = .equalSpacing
        selectionBar.spacing = AppTheme.Spacing.s
        [selectionUndo, selectionButton, shapeBar, selectionLayers, selectionDone].forEach { selectionBar.addArrangedSubview($0) }
        view.addSubview(selectionBar)
        configureBrushSize()
        let actions = UIStackView(arrangedSubviews: [undoButton, redoButton, flagButton, completedButton, beforeButton, inspectorButton])
        actions.axis = .horizontal
        actions.spacing = 0
        actions.translatesAutoresizingMaskIntoConstraints = false
        actionsSurface.contentView.addSubview(actions)

        exportButton.accessibilityLabel = "Export"
        exportButton.showsMenuAsPrimaryAction = true
        exportButton.menu = makeExportMenu(title: "Export Photo")
        moreButton.accessibilityLabel = "More"
        moreButton.showsMenuAsPrimaryAction = true
        moreButton.menu = makeMoreMenu()
        wireTools(toolPanel)
        toolPanel.onSelectPage = { [weak self] page in self?.selectPage(page) }
        toolPanel.onToggleSide = { [weak self] in self?.togglePanelSide() }
        toolPanel.onCollapse = { [weak self] in self?.toggleInspector() }
        toolPanel.show(page: panelPage)
        toolPanel.setSide(panelSide)

        imageImporter.onPick = { [weak self] picked in self?.importPlacedImage(picked) }
        imageImporter.onError = { [weak self] error in self?.presentToolError(error) }

        // Picking a photo keeps the strip open, so you can flick between photos and zoom.
        filmstrip.onSelect = { [weak self] photo in self?.openPhoto(photo) }
        filmstripSwipeUp.direction = .up
        filmstripSwipeUp.delegate = self
        filmstripSwipeUp.addTarget(self, action: #selector(handleFilmstripSwipeUp))
        filmstrip.addGestureRecognizer(filmstripSwipeUp)
        for (swipe, direction) in [(canvasSwipeDown, UISwipeGestureRecognizer.Direction.down), (canvasSwipeUp, .up)] {
            swipe.direction = direction
            swipe.delegate = self
            swipe.addTarget(self, action: #selector(handleCanvasSwipe(_:)))
            canvas.addGestureRecognizer(swipe)
        }
        filmstrip.onCollapse = { [weak self] in self?.setFilmstripCollapsed(true) }
        filmstrip.onFilterChange = { [weak self] filter in self?.setFilter(filter, broadcast: true) }
        filmstripExpandButton.accessibilityLabel = "Show Filmstrip"
        filmstripExpandButton.addAction(UIAction { [weak self] _ in self?.setFilmstripCollapsed(false) }, for: .primaryActionTriggered)

        zoomLabel.font = UIFont.monospacedDigitSystemFont(ofSize: 13, weight: .semibold)
        zoomLabel.textColor = AppTheme.textPrimary
        zoomLabel.textAlignment = .center
        zoomLabel.translatesAutoresizingMaskIntoConstraints = false
        zoomChip.contentView.addSubview(zoomLabel)
        zoomChip.isAccessibilityElement = true
        zoomChip.accessibilityTraits = .button
        zoomChip.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(toggleFocusZoom)))

        let beforeLabel = UILabel()
        beforeLabel.attributedText = AppTheme.microText("Before", color: AppTheme.textPrimary)
        beforeLabel.translatesAutoresizingMaskIntoConstraints = false
        beforeBadge.contentView.addSubview(beforeLabel)
        beforeBadge.isHidden = true
        beforeBadge.isUserInteractionEnabled = false

        statusCapsule.translatesAutoresizingMaskIntoConstraints = false
        wireDetectionBar()

        view.addLayoutGuide(bottomGuide)
        [backButton, tabStrip, tabPill, exportButton, moreButton].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            topBar.addSubview($0)
        }
        detectionBar.alpha = 0
        detectionBar.isHidden = true
        [actionsSurface, toolDock, toolPanel, detectionBar, filmstrip, filmstripExpandButton, zoomChip, beforeBadge, statusCapsule].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview($0)
        }

        let safe = view.safeAreaLayoutGuide
        bottomToFilmstrip = bottomGuide.bottomAnchor.constraint(equalTo: filmstrip.topAnchor, constant: -AppTheme.Spacing.s)
        bottomToExpandButton = bottomGuide.bottomAnchor.constraint(equalTo: filmstripExpandButton.topAnchor, constant: -AppTheme.Spacing.s)
        let filmstripWidth = filmstrip.widthAnchor.constraint(equalToConstant: 900)
        filmstripWidth.priority = .defaultHigh
        canvasAreaLeading = canvasAreaGuide.leadingAnchor.constraint(equalTo: view.leadingAnchor)
        canvasAreaTrailing = canvasAreaGuide.trailingAnchor.constraint(equalTo: view.trailingAnchor)
        let dockCenter = toolDock.centerXAnchor.constraint(equalTo: canvasAreaGuide.centerXAnchor)
        dockCenter.priority = .defaultHigh
        let dockWidth = toolDock.widthAnchor.constraint(equalToConstant: 276)
        dockWidth.priority = .defaultHigh + 1
        let dockClearance = toolDock.leadingAnchor.constraint(greaterThanOrEqualTo: zoomChip.trailingAnchor, constant: 8)
        dockClearance.priority = .required - 1
        let detectionBarCentered = detectionBar.centerXAnchor.constraint(equalTo: canvasAreaGuide.centerXAnchor)
        detectionBarCentered.priority = .defaultHigh
        let detectionBarWidth = detectionBar.widthAnchor.constraint(equalToConstant: 420)
        detectionBarWidth.priority = .required - 2
        detectionSideConstraints = [
            detectionBar.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            detectionBar.widthAnchor.constraint(equalToConstant: 320),
        ]

        NSLayoutConstraint.activate([
            topBar.topAnchor.constraint(equalTo: safe.topAnchor, constant: AppTheme.Spacing.s),
            topBar.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            topBar.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            topBar.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),

            selectionBar.topAnchor.constraint(equalTo: topBar.topAnchor),
            selectionBar.bottomAnchor.constraint(equalTo: topBar.bottomAnchor),
            selectionBar.leadingAnchor.constraint(equalTo: topBar.leadingAnchor),
            selectionBar.trailingAnchor.constraint(equalTo: topBar.trailingAnchor),
            selectionUndo.widthAnchor.constraint(equalToConstant: EditChrome.barHeight),
            selectionDone.widthAnchor.constraint(equalTo: selectionUndo.widthAnchor),

            toolDock.bottomAnchor.constraint(equalTo: bottomGuide.bottomAnchor),
            dockCenter,
            toolDock.leadingAnchor.constraint(greaterThanOrEqualTo: canvasAreaGuide.leadingAnchor),
            toolDock.trailingAnchor.constraint(lessThanOrEqualTo: canvasAreaGuide.trailingAnchor),
            toolDock.heightAnchor.constraint(equalToConstant: 56),
            backButton.leadingAnchor.constraint(equalTo: topBar.leadingAnchor),
            backButton.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            backButton.widthAnchor.constraint(equalToConstant: EditChrome.barHeight),
            backButton.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),
            exportButton.trailingAnchor.constraint(equalTo: topBar.trailingAnchor),
            exportButton.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            exportButton.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),
            moreButton.trailingAnchor.constraint(equalTo: topBar.trailingAnchor),
            moreButton.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            moreButton.widthAnchor.constraint(equalToConstant: EditChrome.barHeight),
            moreButton.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),
            tabStrip.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            tabPill.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),

            actions.topAnchor.constraint(equalTo: actionsSurface.contentView.topAnchor),
            actions.bottomAnchor.constraint(equalTo: actionsSurface.contentView.bottomAnchor),
            actions.leadingAnchor.constraint(equalTo: actionsSurface.contentView.leadingAnchor, constant: 4),
            actions.trailingAnchor.constraint(equalTo: actionsSurface.contentView.trailingAnchor, constant: -4),
            actionsSurface.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),

            filmstrip.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            filmstrip.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            filmstrip.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            filmstripWidth,
            filmstripExpandButton.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            filmstripExpandButton.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.s),
            filmstripExpandButton.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            filmstripExpandButton.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),

            bottomGuide.topAnchor.constraint(equalTo: topBar.bottomAnchor),
            canvasAreaLeading,
            canvasAreaTrailing,
            canvasAreaGuide.topAnchor.constraint(equalTo: view.topAnchor),
            canvasAreaGuide.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            detectionBar.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.s),
            detectionBarCentered,
            detectionBar.leadingAnchor.constraint(greaterThanOrEqualTo: canvasAreaGuide.leadingAnchor, constant: AppTheme.Spacing.s),
            detectionBar.trailingAnchor.constraint(lessThanOrEqualTo: canvasAreaGuide.trailingAnchor, constant: -AppTheme.Spacing.s),
            detectionBar.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            detectionBar.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            detectionBarWidth,

            zoomLabel.leadingAnchor.constraint(equalTo: zoomChip.contentView.leadingAnchor, constant: 12),
            zoomLabel.trailingAnchor.constraint(equalTo: zoomChip.contentView.trailingAnchor, constant: -12),
            zoomLabel.centerYAnchor.constraint(equalTo: zoomChip.contentView.centerYAnchor),
            zoomChip.heightAnchor.constraint(equalToConstant: 34),
            zoomChip.widthAnchor.constraint(greaterThanOrEqualToConstant: 56),

            beforeLabel.leadingAnchor.constraint(equalTo: beforeBadge.contentView.leadingAnchor, constant: 12),
            beforeLabel.trailingAnchor.constraint(equalTo: beforeBadge.contentView.trailingAnchor, constant: -12),
            beforeLabel.centerYAnchor.constraint(equalTo: beforeBadge.contentView.centerYAnchor),
            beforeBadge.heightAnchor.constraint(equalToConstant: 30),
            beforeBadge.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            beforeBadge.topAnchor.constraint(equalTo: topBar.bottomAnchor, constant: AppTheme.Spacing.m),

            statusCapsule.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statusCapsule.bottomAnchor.constraint(equalTo: bottomGuide.bottomAnchor),
            statusCapsule.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            statusCapsule.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.widthAnchor.constraint(lessThanOrEqualToConstant: 460),
        ])

        regularConstraints = [
            dockWidth, dockClearance,
            tabStrip.leadingAnchor.constraint(equalTo: backButton.trailingAnchor, constant: AppTheme.Spacing.m),
            tabStrip.trailingAnchor.constraint(equalTo: actionsSurface.leadingAnchor, constant: -AppTheme.Spacing.m),
            actionsSurface.trailingAnchor.constraint(equalTo: exportButton.leadingAnchor, constant: -AppTheme.Spacing.s),
            actionsSurface.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            toolPanel.topAnchor.constraint(equalTo: topBar.bottomAnchor, constant: AppTheme.Spacing.m),
            toolPanel.bottomAnchor.constraint(equalTo: bottomGuide.bottomAnchor),
            toolPanel.widthAnchor.constraint(equalToConstant: 340),
            zoomChip.bottomAnchor.constraint(equalTo: bottomGuide.bottomAnchor),
            filmstrip.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.s),
        ]
        // Docked right (default): zoom chip bottom-left. Docked left: the chip sits beside it.
        panelTrailingConstraints = [
            toolPanel.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -AppTheme.Spacing.m),
            zoomChip.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
        ]
        panelLeadingConstraints = [
            toolPanel.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: AppTheme.Spacing.m),
            zoomChip.leadingAnchor.constraint(equalTo: canvasAreaGuide.leadingAnchor, constant: 8),
        ]
        let pillWidth = tabPill.widthAnchor.constraint(equalToConstant: 240)
        pillWidth.priority = .defaultHigh
        let phoneDockWidth = toolDock.widthAnchor.constraint(equalToConstant: 340)
        phoneDockWidth.priority = .defaultHigh
        compactConstraints = [
            phoneDockWidth,
            toolDock.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            toolDock.trailingAnchor.constraint(lessThanOrEqualTo: safe.trailingAnchor, constant: -AppTheme.Spacing.l),
            bottomGuide.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.s),
            actionsSurface.trailingAnchor.constraint(equalTo: moreButton.leadingAnchor, constant: -AppTheme.Spacing.s),
            actionsSurface.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            tabPill.leadingAnchor.constraint(equalTo: backButton.trailingAnchor, constant: AppTheme.Spacing.s),
            tabPill.trailingAnchor.constraint(lessThanOrEqualTo: actionsSurface.leadingAnchor, constant: -AppTheme.Spacing.s),
            pillWidth,
            zoomChip.centerXAnchor.constraint(equalTo: safe.centerXAnchor),
            compactZoomChipTop,
            // The open strip takes the header's place.
            filmstrip.topAnchor.constraint(equalTo: topBar.topAnchor),
        ]
    }

    private func applySizeClassLayout() {
        let compact = isCompact
        NSLayoutConstraint.deactivate([bottomToFilmstrip, bottomToExpandButton])
        NSLayoutConstraint.deactivate(compact ? regularConstraints + panelLeadingConstraints + panelTrailingConstraints : compactConstraints)
        NSLayoutConstraint.activate(compact ? compactConstraints : regularConstraints)
        if !compact { applyPanelSideConstraints() }
        browsingPhotos = false
        filmstrip.collapsesUpward = compact
        filmstripSwipeUp.isEnabled = compact
        zoomDismissal?.cancel()
        zoomDismissal = nil
        zoomChip.isUserInteractionEnabled = !compact
        zoomChip.accessibilityTraits = compact ? .staticText : .button
        zoomChip.accessibilityHint = compact ? nil : "Toggles between fit to screen and 100 percent"
        tabStrip.isHidden = compact
        tabPill.isHidden = !compact
        // Compact widths use a menu. Regular widths open the last shape immediately.
        blurButton.showsMenuAsPrimaryAction = compact
        blurButton.menu = compact ? selectionMenu() : nil
        exportButton.isHidden = compact
        actionsSurface.isHidden = isSelectingBlur
        moreButton.isHidden = !compact
        [redoButton, completedButton, beforeButton, inspectorButton].forEach { $0.isHidden = compact }
        selectionButton.isHidden = !compact
        shapeBar.isHidden = compact
        selectionLayers.isHidden = compact
        if !compact {
            if let infoSheet, infoSheet.presentingViewController != nil { infoSheet.dismiss(animated: false) }
            if let toolSheet, toolSheet.presentingViewController != nil { toolSheet.dismiss(animated: false) }
            toolSheetTop = nil
        }
        view.setNeedsLayout()
        applyFilmstripState(animated: false)
        updateBeforeState()
        applyInspectorState(animated: false)
    }

    private func applyPanelSideConstraints() {
        let leading = panelSide == .leading
        NSLayoutConstraint.deactivate(leading ? panelTrailingConstraints : panelLeadingConstraints)
        NSLayoutConstraint.activate(leading ? panelLeadingConstraints : panelTrailingConstraints)
    }

    /// Fit keeps the photo clear of the chrome; zoomed in, it scrolls underneath the glass.
    private func updateFitInsets(layoutFirst: Bool = true, animated: Bool = false) {
        guard view.bounds.height > 0 else { return }
        if layoutFirst { view.layoutIfNeeded() }
        // iPhone: the open strip replaces the header, so the photo starts below it.
        let headerBottom = compactStripCoversHeader ? restingFrame(filmstrip).maxY : topBar.frame.maxY
        let top = headerBottom + AppTheme.Spacing.s
        let collapsedTop = isCompact ? (toolDock.center.y - toolDock.bounds.height / 2) : filmstripExpandButton.frame.minY
        let bottomChromeTop = isFilmstripCollapsed || isCompact ? collapsedTop : (filmstrip.center.y - filmstrip.bounds.height / 2)
        let bottom = max(view.safeAreaInsets.bottom, view.bounds.height - bottomChromeTop + AppTheme.Spacing.s)
        var bottomInset = isSelectingBlur || wantsDetection ? view.safeAreaInsets.bottom : bottom
        if showsToolDock {
            bottomInset = max(bottomInset, view.bounds.height - (toolDock.center.y - toolDock.bounds.height / 2) + AppTheme.Spacing.s)
        }
        if !brushBar.isHidden {
            bottomInset = max(bottomInset, view.bounds.height - brushBar.frame.minY + AppTheme.Spacing.s)
        }
        var left = AppTheme.Spacing.s + view.safeAreaInsets.left
        var right = AppTheme.Spacing.s + view.safeAreaInsets.right
        if !isCompact, isInspectorVisible {
            // `center`/`bounds` ignore the slide-in transform.
            let panelFrame = CGRect(x: toolPanel.center.x - toolPanel.bounds.width / 2, y: 0, width: toolPanel.bounds.width, height: 0)
            if panelSide == .leading {
                left = panelFrame.maxX + AppTheme.Spacing.s
            } else {
                right = view.bounds.width - panelFrame.minX + AppTheme.Spacing.s
            }
        }
        if isCompact, !isSelectingBlur, let toolSheetTop {
            bottomInset = max(bottomInset, view.bounds.height - toolSheetTop + AppTheme.Spacing.s)
        }
        // Only touch constraints that actually change: this runs inside layout passes.
        if canvasAreaLeading.constant != left { canvasAreaLeading.constant = left }
        if canvasAreaTrailing.constant != -right { canvasAreaTrailing.constant = -right }
        // On a landscape phone the expanded detection controls would obscure the photo.
        let sideBySide = isCompact && view.bounds.height < 500 && view.safeAreaLayoutGuide.layoutFrame.width >= 580
        if detectionSideConstraints.first?.isActive != sideBySide {
            if sideBySide { NSLayoutConstraint.activate(detectionSideConstraints) }
            else { NSLayoutConstraint.deactivate(detectionSideConstraints) }
        }
        if detectionTool != nil, sideBySide {
            right = view.safeAreaInsets.right + AppTheme.Spacing.l + 320 + AppTheme.Spacing.s
        } else if detectionTool != nil {
            // Room for the bar with its selection controls, so selecting never moves the photo.
            // Measured without changing the bar or forcing layout (this runs in layout passes).
            let width = detectionBar.bounds.width > 0
                ? detectionBar.bounds.width
                : min(420, view.bounds.width - view.safeAreaInsets.left - view.safeAreaInsets.right - 2 * AppTheme.Spacing.l)
            let barBottom = view.safeAreaLayoutGuide.layoutFrame.maxY - AppTheme.Spacing.s
            if width > 0, barBottom > 0 {
                let barTop = barBottom - detectionBar.expandedHeight(width: width)
                bottomInset = max(bottomInset, view.bounds.height - barTop + AppTheme.Spacing.s)
            }
        }
        canvas.setFitInsets(UIEdgeInsets(top: top, left: left, bottom: bottomInset, right: right), animated: animated || glidesFitInsets)
        positionBrushPreview()
        updateCropFitArea()
    }

    private func updateCropFitArea() {
        guard let cropTool else { return }
        // Room around the frame for the handles.
        let margin: CGFloat = isCompact ? 20 : 28
        cropTool.fitArea = view.bounds.inset(by: canvas.fitInsets).insetBy(dx: margin, dy: margin)
    }

    // MARK: - Data

    @objc private func storeDidChange() {
        reloadCatalog()
        reloadTabs(preferredActive: nil)
    }

    @objc private func editsDidChange(_ notification: Notification) {
        guard !isApplyingLocalChange,
              let photoId = notification.userInfo?[PhotoStore.photoIdUserInfoKey] as? String,
              photoId == activePhotoId,
              let fresh = try? store.editGraph(photoId: photoId)
        else { return }
        // Our own tools already applied this graph (notifications arrive after the fact).
        guard fresh != graph, store.historyState(photoId: photoId)?.hasActiveGesture != true else {
            updateActionButtons()
            return
        }
        graph = fresh
        refreshCanvasContent()
        updateToolMode()
        updateChrome()
    }

    @objc private func reviewFilterDidChange(_ notification: Notification) {
        guard notification.object as AnyObject? !== self,
              let filter = notification.userInfo?[ReviewFilter.userInfoKey] as? ReviewFilter
        else { return }
        setFilter(filter, broadcast: false)
    }

    private func reloadCatalog() {
        let all = (try? store.listPhotos(filter: .all)) ?? []
        catalog = Dictionary(all.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        filmstripPhotos = filter == .all ? all : ((try? store.listPhotos(filter: filter.dto)) ?? [])
        updateFilmstrip()
    }

    private func setFilter(_ newFilter: ReviewFilter, broadcast: Bool) {
        guard newFilter != filter else { return }
        filter = newFilter
        reloadCatalog()
        if broadcast {
            NotificationCenter.default.post(name: ReviewFilter.didChangeNotification, object: self, userInfo: [ReviewFilter.userInfoKey: newFilter])
        }
    }

    /// Re-reads tabs from `photo-core`, keeping the canvas untouched unless the active tab left.
    private func reloadTabs(preferredActive: String?) {
        let items = store.listTabs()
        tabItems = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        tabs = items.map { EditTabModel(tab: $0, photo: catalog[$0.photoId] ?? store.photo(id: $0.photoId)) }
        viewports = viewports.filter { tabItems[$0.key] != nil }
        store.editImages.cancelProxyLoads(except: Set(items.map(\.photoId)))

        guard !tabs.isEmpty else {
            activeTabId = nil
            activePhotoId = nil
            if let presented = presentedViewController {
                presented.dismiss(animated: true) { [weak self] in self?.goBack() }
            } else {
                goBack()
            }
            return
        }
        let target = preferredActive.flatMap { tabItems[$0] != nil ? $0 : nil }
            ?? activeTabId.flatMap { tabItems[$0] != nil ? $0 : nil }
            ?? store.activeTabId().flatMap { tabItems[$0] != nil ? $0 : nil }
            ?? tabs[0].id
        if target != activeTabId || tabItems[target]?.photoId != activePhotoId {
            activate(tabId: target, persistPrevious: tabItems[activeTabId ?? ""] != nil)
        } else {
            updateChrome()
        }
    }

    // MARK: - Tabs

    /// Switches the canvas to `tabId`, restoring its viewport.
    func activate(tabId: String, persistPrevious: Bool = true) {
        guard let tab = tabItems[tabId] else { return }
        if isSelectingBlur, tabId != activeTabId { setDrawBlurArmed(false) }
        if persistPrevious, let previous = activeTabId, previous != tabId {
            saveViewport(for: previous)
        }
        if store.activeTabId() != tabId {
            _ = try? store.activateTab(id: tabId)
        }
        activeTabId = tabId

        // Each tab reopens on its own tool.
        wantsDetection = tab.viewState.activeTool == .aiDetect
        if wantsDetection, isCompact, toolSheet != nil {
            hideToolSheet(animated: true)
        }
        if panelPage != .info {
            let page = EditPanelPage(tool: tab.viewState.activeTool)
            panelPage = page
            toolPanel.show(page: page)
            if let toolSheet {
                toolSheet.panel.show(page: page)
                toolSheet.selectDetent(for: page, animated: true)
            }
        }
        if tab.photoId != activePhotoId {
            showPhoto(photoId: tab.photoId, viewport: viewports[tabId] ?? CanvasViewport(tab.viewState))
        }
        persistLastViewed(tab.photoId)
        updateToolMode()
        updateChrome()
        UIAccessibility.post(notification: .announcement, argument: tab.title)
    }

    private func showPhoto(photoId: String, viewport: CanvasViewport) {
        finishLightGesture()
        thumbnailTicket?.cancel()
        thumbnailTicket = nil
        releaseFullResolution()
        activePhotoId = photoId
        canvas.showsBefore = false
        graph = try? store.editGraph(photoId: photoId)
        history = store.historyState(photoId: photoId)

        guard let photo = catalog[photoId] ?? store.photo(id: photoId) else {
            source = nil
            canvas.setContent(nil, viewport: viewport)
            return
        }
        if let proxy = store.editImages.cachedProxy(photoId: photoId) {
            source = ActiveSource(photoId: photoId, image: proxy, tier: .proxy)
        } else {
            source = nil
        }
        canvas.setContent(source.flatMap { makeContent($0, photo: photo) }, viewport: viewport)

        guard source == nil else { return }
        // Thumbnail first (usually already in memory), then the editing proxy.
        thumbnailTicket = store.renditions.request(photo, priority: .immediate, maxPixelSize: PhotoStore.minimumThumbnailLongEdgePxCG) { [weak self] image in
            guard let self, self.activePhotoId == photoId, self.source == nil, let cgImage = image?.cgImage else { return }
            self.setSource(ActiveSource(photoId: photoId, image: cgImage, tier: .thumbnail))
        }
        store.editImages.loadProxy(for: photo) { [weak self] image in
            guard let self, self.activePhotoId == photoId, let image else { return }
            if let current = self.source, current.tier >= .proxy { return }
            self.thumbnailTicket?.cancel()
            self.setSource(ActiveSource(photoId: photoId, image: image, tier: .proxy))
        }
    }

    private func setSource(_ newSource: ActiveSource) {
        source = newSource
        refreshCanvasContent()
        updateToolMode()
    }

    private func refreshCanvasContent() {
        guard let source, source.photoId == activePhotoId, let photo = catalog[source.photoId] ?? store.photo(id: source.photoId),
              let content = makeContent(source, photo: photo)
        else { return }
        canvas.updateContent(content)
    }

    private func makeContent(_ source: ActiveSource, photo: PhotoItemDto) -> CanvasContent? {
        guard let base = graph else { return nil }
        // Detect: the selection's blur previews live on the GPU until Apply.
        let graph = detectionTool?.previewGraph(over: base) ?? base
        let image = CIImage(cgImage: source.image)
        let editImages = store.editImages
        let after = EditPreviewRenderer.render(source: image, graph: graph, mode: .after) { path in
            editImages.placedAsset(path: path)
        }
        let before = EditPreviewRenderer.render(source: image, graph: graph, mode: .before)
        let sourceLongEdge = CGFloat(max(source.image.width, source.image.height))
        let fullLongEdge = CGFloat(max(photo.width, photo.height))
        let ratio = fullLongEdge > 0 ? max(1, fullLongEdge / max(sourceLongEdge, 1)) : 1
        return CanvasContent(
            after: after.image,
            before: before.image,
            pixelSize: after.size,
            fullResolutionPixelSize: CGSize(width: (after.size.width * ratio).rounded(), height: (after.size.height * ratio).rounded()),
            isFullResolution: source.tier == .full || ratio <= 1.01
        )
    }

    private func saveViewport(for tabId: String) {
        guard tabId == activeTabId, let item = tabItems[tabId] else { return }
        let viewport = canvas.viewport
        viewports[tabId] = viewport
        let state = viewport.applied(to: item.viewState)
        guard state != item.viewState, let updated = try? store.updateTabViewState(id: tabId, viewState: state) else { return }
        tabItems[tabId] = updated
    }

    private func switchTab(by delta: Int) {
        guard let activeTabId, let index = tabs.firstIndex(where: { $0.id == activeTabId }) else { return }
        let target = index + delta
        guard tabs.indices.contains(target) else { return }
        activate(tabId: tabs[target].id)
    }

    func closeTab(_ id: String) {
        do {
            if id == activeTabId { viewports[id] = nil }
            try store.closeTab(id: id)
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            reloadTabs(preferredActive: nil)
        } catch {
            presentError(error, title: "Couldn’t close tab")
        }
    }

    private func closeOtherTabs(keeping id: String) {
        do {
            try store.closeOtherTabs(keeping: id)
            reloadTabs(preferredActive: id)
        } catch {
            presentError(error, title: "Couldn’t close tabs")
        }
    }

    private func moveTab(_ id: String, to index: Int) {
        do {
            try store.reorderTab(id: id, to: index)
            let items = store.listTabs()
            tabItems = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            tabs = items.map { EditTabModel(tab: $0, photo: catalog[$0.photoId]) }
            updateTabChrome()
        } catch {
            presentError(error, title: "Couldn’t move tab")
            reloadTabs(preferredActive: nil)
        }
    }

    /// Opens (or focuses) the Edit tab for `photo`.
    func openPhoto(_ photo: PhotoItemDto) {
        if let existing = tabs.first(where: { $0.photoId == photo.id }) {
            activate(tabId: existing.id)
            return
        }
        do {
            let tab = try store.openTab(photoId: photo.id)
            if let activeTabId { saveViewport(for: activeTabId) }
            reloadTabs(preferredActive: tab.id)
            store.editImages.prefetchProxies(for: [photo])
        } catch {
            presentError(error, title: "Couldn’t open photo")
        }
    }

    private func tabMenu(for id: String) -> UIMenu {
        UIMenu(children: [
            UIAction(title: "Close Tab", image: UIImage(systemName: "xmark")) { [weak self] _ in self?.closeTab(id) },
            UIAction(title: "Close Other Tabs", image: UIImage(systemName: "xmark.square"), attributes: tabs.count > 1 ? [] : .disabled) { [weak self] _ in
                self?.closeOtherTabs(keeping: id)
            },
        ])
    }

    private func presentOverview() {
        if let activeTabId { saveViewport(for: activeTabId) }
        let overview = TabOverviewViewController(store: store, tabs: tabs, activeId: activeTabId)
        overview.delegate = self
        let navigation = UINavigationController(rootViewController: overview)
        navigation.modalPresentationStyle = .fullScreen
        navigation.modalTransitionStyle = .crossDissolve
        presentOverTools(navigation)
    }

    /// Picks another project photo to open in a tab. From the Tab Overview, the overview closes
    /// once a photo is picked so the new tab is shown straight away.
    private func presentAddTab(from overview: UIViewController? = nil) {
        let picker = AddTabPickerViewController(store: store, photos: filmstripPhotos, openPhotoIds: Set(tabs.map(\.photoId)), filter: filter)
        picker.onPick = { [weak self, weak overview] photo in
            if let overview {
                overview.dismiss(animated: true) { self?.openPhoto(photo) }
            } else {
                self?.openPhoto(photo)
            }
        }
        let presenter: UIViewController? = overview?.navigationController ?? overview
        let navigation = UINavigationController(rootViewController: picker)
        if isCompact {
            navigation.sheetPresentationController?.detents = [.medium(), .large()]
            navigation.sheetPresentationController?.prefersGrabberVisible = true
        } else {
            navigation.modalPresentationStyle = .popover
            navigation.preferredContentSize = CGSize(width: 420, height: 520)
            if let presenterView = presenter?.view {
                navigation.popoverPresentationController?.sourceView = presenterView
                navigation.popoverPresentationController?.sourceRect = CGRect(x: presenterView.bounds.midX, y: presenterView.bounds.maxY - 100, width: 1, height: 1)
            } else {
                navigation.popoverPresentationController?.sourceView = tabStrip
            }
        }
        if let presenter {
            presenter.present(navigation, animated: true)
        } else {
            presentOverTools(navigation)
        }
    }

    // MARK: - Chrome state

    private func updateChrome() {
        updateTabChrome()
        updateActionButtons()
        updateFilmstrip()
        updateZoomChip()
        updateBeforeState()
        if isInspectorVisible || toolSheet != nil || isSelectingBlur { updateInspector() }
        infoSheet?.configure(photo: activePhoto, graph: graph, history: history)
    }

    private func updateTabChrome() {
        let index = tabs.firstIndex(where: { $0.id == activeTabId }) ?? 0
        tabStrip.apply(tabs: tabs, activeId: activeTabId)
        // The pill walks the project's photos (as the strip it opens shows them), not tabs.
        let photos = filmstripPhotos
        let photoIndex = photos.firstIndex(where: { $0.id == activePhotoId }) ?? 0
        tabPill.configure(active: tabs.indices.contains(index) ? tabs[index] : nil, index: photoIndex, count: photos.count)
    }

    private func updateActionButtons() {
        if let activePhotoId { history = store.historyState(photoId: activePhotoId) }
        undoButton.isEnabled = history?.canUndo == true
        selectionUndo.isEnabled = undoButton.isEnabled
        redoButton.isEnabled = history?.canRedo == true
        undoButton.accessibilityValue = history?.nextUndoLabel
        redoButton.accessibilityValue = history?.nextRedoLabel
        let isFlagged = activePhoto?.isFlagged == true
        EditChrome.setIcon(flagButton, systemImage: isFlagged ? "flag.fill" : "flag", color: isFlagged ? AppTheme.flagSelect : AppTheme.textPrimary)
        flagButton.accessibilityLabel = isFlagged ? "Unflag" : "Flag"
        let isCompleted = activePhoto?.isEditCompleted == true
        EditChrome.setIcon(completedButton, systemImage: "flag.pattern.checkered", color: isCompleted ? AppTheme.flagCompleted : AppTheme.textPrimary)
        completedButton.accessibilityLabel = isCompleted ? "Unmark Completed" : "Mark Completed"
        completedButton.accessibilityTraits = isCompleted ? [.button, .selected] : .button
        EditChrome.setIcon(inspectorButton, systemImage: panelSide == .leading ? "sidebar.left" : "sidebar.right", color: isInspectorVisible ? AppTheme.accentPrimary : AppTheme.textPrimary)
        inspectorButton.accessibilityTraits = isInspectorVisible ? [.button, .selected] : .button
        updateDock()
        beforeButton.isEnabled = cropTool == nil
        EditChrome.setIcon(detectButton, systemImage: "sparkles", color: wantsDetection ? AppTheme.accentPrimary : AppTheme.textPrimary)
        detectButton.accessibilityTraits = wantsDetection ? [.button, .selected] : .button
    }

    private var activePhoto: PhotoItemDto? {
        activePhotoId.flatMap { catalog[$0] ?? store.photo(id: $0) }
    }

    private func updateFilmstrip() {
        let counts = store.catalogCounts()
        filmstrip.apply(
            photos: filmstripPhotos,
            filter: filter,
            counts: (counts?.total ?? UInt32(catalog.count), counts?.selects ?? 0),
            currentPhotoId: activePhotoId,
            openPhotoIds: Set(tabs.map(\.photoId))
        )
    }

    private func showZoomReadout(pinching: Bool) {
        guard isCompact, !isChromeHidden, !isSelectingBlur, cropTool == nil, detectionTool == nil else { return }
        zoomDismissal?.cancel()
        zoomChip.isHidden = false
        let dismiss = DispatchWorkItem { [weak self] in
            self?.zoomChip.isHidden = true
            self?.zoomDismissal = nil
        }
        zoomDismissal = dismiss
        if !pinching { DispatchQueue.main.asyncAfter(deadline: .now() + 0.9, execute: dismiss) }
    }

    private func updateZoomChip() {
        let readout = canvas.zoomReadout
        if zoomLabel.text != readout {
            zoomLabel.text = readout
            zoomChip.accessibilityLabel = "Zoom \(readout)"
        }
    }

    private func updateBeforeState() {
        let showing = canvas.isShowingBefore
        beforeBadge.isHidden = !showing || isChromeHidden
        layerTool?.isEnabled = !showing && !isChromeHidden
        detectionTool?.isEnabled = !showing && !isChromeHidden
        zoomChip.isHidden = (isCompact && zoomDismissal == nil) || isSelectingBlur || cropTool != nil || detectionTool != nil || showing
        EditChrome.setIcon(beforeButton, systemImage: canvas.showsBefore ? "square.split.2x1.fill" : "square.split.2x1", color: canvas.showsBefore ? AppTheme.accentPrimary : AppTheme.textPrimary)
        beforeButton.accessibilityValue = canvas.showsBefore ? "Showing Before" : "Showing After"
    }

    private func updateInspector() {
        if isSelectingBlur { updateBlurSettings() }
        let portrait = cropTool?.frameIsPortrait ?? cropFrameIsPortrait()
        // While detecting, the layer tool is suspended: no layer controls.
        let selected: String?
        if isSelectingBlur {
            selected = layerTool?.hasDrawingSelection == true ? layerTool?.selectedLayerId : nil
        } else {
            selected = wantsDetection ? nil : layerTool?.selectedLayerId ?? activeTabId.flatMap { tabItems[$0]?.viewState.selectedLayerId }
        }
        toolPanel.layersPanel.isDrawing = isSelectingBlur
        toolPanel.configure(photo: activePhoto, graph: graph, history: history, cropFrameIsPortrait: portrait, selectedLayerId: selected, isDetecting: wantsDetection)
        toolSheet?.panel.configure(photo: activePhoto, graph: graph, history: history, cropFrameIsPortrait: portrait, selectedLayerId: selected, isDetecting: wantsDetection)
    }

    /// Orientation of the photo's current crop (what a newly picked fixed ratio follows).
    private func cropFrameIsPortrait() -> Bool {
        guard let geometry = graph?.sourceAdjustments?.geometry else { return false }
        let photo = activePhoto
        var size = CGSize(width: Int(photo?.width ?? 0), height: Int(photo?.height ?? 0))
        if size.width <= 0 || size.height <= 0, let source { size = CGSize(width: source.image.width, height: source.image.height) }
        guard size.width > 0, size.height > 0 else { return false }
        let frame = CropSpace(sourceSize: size, geometry: geometry).frame(for: geometry)
        return frame.height > frame.width
    }

    private func setChromeHidden(_ hidden: Bool) {
        guard hidden != isChromeHidden else { return }
        isChromeHidden = hidden
        // The header (top bar + actions) is `updateHeader`'s: on iPhone the open strip keeps it
        // hidden even when the rest of the chrome comes back.
        let views: [UIView] = [zoomChip, cropOverlay, layerOverlay, detectionOverlay]
        views.forEach { $0.isUserInteractionEnabled = !hidden }
        zoomChip.isUserInteractionEnabled = !hidden && !isCompact
        detectionOverlay.isUserInteractionEnabled = false
        detectionBar.isUserInteractionEnabled = !hidden
        UIView.animate(withDuration: 0.2) {
            views.forEach { $0.alpha = hidden ? 0 : 1 }
            if self.detectionTool != nil { self.detectionBar.alpha = hidden ? 0 : 1 }
            self.setNeedsStatusBarAppearanceUpdate()
            self.setNeedsUpdateOfHomeIndicatorAutoHidden()
        }
        // The strip fades with the rest of the chrome; it only grows from the pill when opened.
        isTogglingChrome = true
        applyFilmstripState(animated: true)
        isTogglingChrome = false
        applyInspectorState(animated: true)
        updateBeforeState()
    }

    /// iPhone: swipe up on the strip, or reach for a tool, and the header comes back.
    private func closeCompactFilmstrip() {
        guard isCompact, browsingPhotos else { return }
        setFilmstripCollapsed(true)
    }

    @objc private func handleFilmstripSwipeUp() {
        closeCompactFilmstrip()
    }

    @objc private func handleCanvasSwipe(_ swipe: UISwipeGestureRecognizer) {
        if swipe.direction == .down {
            guard isFilmstripCollapsed else { return }
            setFilmstripCollapsed(false)
        } else {
            closeCompactFilmstrip()
        }
    }

    private func setFilmstripCollapsed(_ collapsed: Bool) {
        if isCompact {
            browsingPhotos = !collapsed
        } else {
            UserDefaults.standard.set(collapsed, forKey: DefaultsKey.filmstripCollapsed)
        }
        applyFilmstripState(animated: true)
    }

    private func applyFilmstripState(animated: Bool) {
        // Layout passes in here must glide the photo too, not jump it to the new insets.
        glidesFitInsets = animated
        defer { glidesFitInsets = false }
        let collapsed = isFilmstripCollapsed
        bottomToFilmstrip.isActive = !isCompact && !collapsed
        bottomToExpandButton.isActive = !isCompact && collapsed
        updateDock(animated: animated)
        let changes = {
            self.filmstripExpandButton.alpha = !collapsed || self.isChromeHidden ? 0 : 1
            self.view.layoutIfNeeded()
        }
        filmstripExpandButton.isUserInteractionEnabled = collapsed && !isChromeHidden
        if animated {
            UIView.animate(withDuration: 0.25, delay: 0, usingSpringWithDamping: 0.9, initialSpringVelocity: 0, animations: changes)
        } else {
            changes()
        }
        if !collapsed { filmstrip.scrollToCurrent(animated: false) }
        updateFitInsets(animated: animated)
    }

    private func toggleInspector() {
        if isSelectingBlur && !isCompact {
            panelPage = .layers
            toolPanel.show(page: .layers)
        } else if isCompact {
            if isSelectingBlur { setDrawBlurArmed(false) }
            showInfo()
            return
        }
        isInspectorVisible.toggle()
        applyInspectorState(animated: true)
        updateToolMode()
    }

    /// iPhone: file info, adjustments, layers and history in a native sheet. The medium detent
    /// leaves the canvas live behind it, and the sheet follows tab switches and undo/redo.
    func showInfo() {
        if let infoSheet, infoSheet.presentingViewController != nil {
            infoSheet.dismiss(animated: true)
            return
        }
        if toolSheet != nil {
            hideToolSheet(animated: true) { [weak self] in self?.showInfo() }
            return
        }
        let info = EditInfoViewController()
        info.configure(photo: activePhoto, graph: graph, history: history)
        let navigation = UINavigationController(rootViewController: info)
        if let sheet = navigation.sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
            sheet.largestUndimmedDetentIdentifier = .medium
            sheet.prefersScrollingExpandsWhenScrolledToEdge = false
        }
        infoSheet = info
        present(navigation, animated: true)
    }

    private func applyInspectorState(animated: Bool) {
        // Drawing and the regular-width inspector can remain active together.
        let visible = isInspectorVisible && !isCompact
        if visible { updateInspector() }
        toolPanel.isUserInteractionEnabled = visible && !isChromeHidden
        let hiddenOffset: CGFloat = panelSide == .leading ? -24 : 24
        let changes = {
            self.toolPanel.alpha = visible && !self.isChromeHidden ? 1 : 0
            self.toolPanel.transform = visible ? .identity : CGAffineTransform(translationX: hiddenOffset, y: 0)
        }
        if animated, !UIAccessibility.isReduceMotionEnabled {
            UIView.animate(withDuration: 0.22, delay: 0, usingSpringWithDamping: 0.9, initialSpringVelocity: 0, animations: changes)
        } else {
            changes()
        }
        updateActionButtons()
        updateFitInsets()
    }

    // MARK: - Actions

    private func goBack() {
        guard navigationController?.topViewController === self else { return }
        if toolSheet != nil {
            hideToolSheet(animated: true) { [weak self] in self?.goBack() }
            return
        }
        navigationController?.popViewController(animated: true)
    }

    func undo() {
        guard let photoId = activePhotoId else { return }
        applyHistoryStep { try self.store.undo(photoId: photoId) }
    }

    func redo() {
        guard let photoId = activePhotoId else { return }
        applyHistoryStep { try self.store.redo(photoId: photoId) }
    }

    private func applyHistoryStep(_ step: () throws -> PhotoEditGraphDto?) {
        do {
            isApplyingLocalChange = true
            defer { isApplyingLocalChange = false }
            finishLightGesture()
            if cropTool?.isInteracting == true || layerTool?.isInteracting == true { return }
            guard let updated = try step() else { return }
            graph = updated
            refreshCanvasContent()
            updateToolMode()
            if isSelectingBlur { refreshSelectionMenu() }
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            reloadCatalog()
            reloadTabs(preferredActive: nil)
            updateChrome()
        } catch {
            presentError(error, title: "Couldn’t update edits")
        }
    }

    func toggleFlag() {
        guard let photoId = activePhotoId else { return }
        do {
            let isFlagged = try store.toggleFlag(photoId: photoId)
            UIImpactFeedbackGenerator(style: isFlagged ? .medium : .light).impactOccurred()
            UIAccessibility.post(notification: .announcement, argument: isFlagged ? "Flagged" : "Unflagged")
        } catch {
            presentError(error, title: "Couldn’t update flag")
        }
    }

    /// Completed workflow flag: editing of this photo is finished.
    func toggleCompleted() {
        guard let photoId = activePhotoId else { return }
        do {
            let completed = try store.toggleEditCompleted(photoId: photoId)
            UIImpactFeedbackGenerator(style: completed ? .medium : .light).impactOccurred()
            UIAccessibility.post(notification: .announcement, argument: completed ? "Marked completed" : "Unmarked completed")
        } catch {
            presentError(error, title: "Couldn’t update flag")
        }
    }

    func toggleBefore() {
        guard cropTool == nil else { return }
        canvas.showsBefore.toggle()
        UISelectionFeedbackGenerator().selectionChanged()
        updateBeforeState()
    }

    @objc func toggleFocusZoom() {
        canvas.toggleFocusZoom()
    }

    private func persistLastViewed(_ photoId: String) {
        lastViewedPersistWork?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.store.setLastViewedPhoto(photoId) }
        lastViewedPersistWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: work)
    }

    // MARK: - Full resolution

    private func loadFullResolutionIfNeeded() {
        guard let source, source.tier == .proxy, fullResolutionRequestedFor != source.photoId,
              let photo = catalog[source.photoId] ?? store.photo(id: source.photoId), !photo.isMissing
        else { return }
        let photoId = photo.id
        fullResolutionRequestedFor = photoId
        fullResolutionOperation = store.editImages.loadFullResolution(for: photo) { [weak self] image in
            guard let self, self.activePhotoId == photoId else { return }
            self.fullResolutionOperation = nil
            guard let image else { return }
            self.setSource(ActiveSource(photoId: photoId, image: image, tier: .full))
        }
    }

    private func releaseFullResolution() {
        fullResolutionOperation?.cancel()
        fullResolutionOperation = nil
        fullResolutionRequestedFor = nil
        guard let source, source.tier == .full else { return }
        if let proxy = store.editImages.cachedProxy(photoId: source.photoId) {
            setSource(ActiveSource(photoId: source.photoId, image: proxy, tier: .proxy))
        }
    }

    // MARK: - Export (saves straight to the Photos library)

    private func makeExportMenu(title: String, image: UIImage? = nil) -> UIMenu {
        UIMenu(title: title, image: image, children: [UIDeferredMenuElement.uncached { [weak self] completion in
            guard let self else {
                completion([])
                return
            }
            completion(ExportMenu.presetActions(store: self.store) { [weak self] presetId in
                self?.export(presetId: presetId)
            })
        }])
    }

    // MARK: - iPhone ⋯ menu

    private func makeMoreMenu() -> UIMenu {
        UIMenu(children: [UIDeferredMenuElement.uncached { [weak self] completion in
            completion(self?.moreMenuElements() ?? [])
        }])
    }

    /// Built each time the menu opens so titles and enabled states are current.
    func moreMenuElements() -> [UIMenuElement] {
        if let activePhotoId { history = store.historyState(photoId: activePhotoId) }
        let canRedo = history?.canRedo == true
        let redo = UIAction(
            title: "Redo",
            image: UIImage(systemName: "arrow.uturn.forward"),
            attributes: canRedo ? .keepsMenuPresented : [.disabled, .keepsMenuPresented]
        ) { [weak self] _ in self?.redo() }

        let before = UIAction(
            title: "Show Before",
            image: UIImage(systemName: "square.split.2x1"),
            state: canvas.showsBefore ? .on : .off
        ) { [weak self] _ in self?.toggleBefore() }
        let fitted = canvas.viewport.isFit
        let zoom = UIAction(title: fitted ? "Zoom to 100%" : "Fit to Screen",
                            image: UIImage(systemName: fitted ? "plus.magnifyingglass" : "arrow.down.right.and.arrow.up.left")) { [weak self] _ in
            self?.toggleFocusZoom()
        }
        let info = UIAction(title: "Info", image: UIImage(systemName: "info.circle")) { [weak self] _ in self?.showInfo() }
        let isCompleted = activePhoto?.isEditCompleted == true
        let completed = UIAction(
            title: isCompleted ? "Unmark Completed" : "Mark Completed",
            image: UIImage(systemName: "flag.pattern.checkered"),
            state: isCompleted ? .on : .off
        ) { [weak self] _ in self?.toggleCompleted() }
        return [
            UIMenu(options: .displayInline, children: [redo, before, zoom, info]),
            UIMenu(options: .displayInline, children: [completed]),
            UIMenu(options: .displayInline, children: [makeExportMenu(title: "Export", image: UIImage(systemName: "square.and.arrow.up"))]),
        ]
    }

    private func export(presetId: String) {
        guard let photoId = activePhotoId else { return }
        messageResetWork?.cancel()
        statusCapsule.apply(.activity("Saving \(activePhoto?.fileName ?? "photo") to Photos…"))
        Task { [weak self] in
            guard let self else { return }
            let text: String
            let isError: Bool
            do {
                let job = try await self.store.exports.exportToPhotos(photoIds: [photoId], presetId: presetId)
                text = job.saved == 1 ? "Saved to Photos" : job.resultText
                isError = job.saved == 0
                if !isError { UINotificationFeedbackGenerator().notificationOccurred(.success) }
            } catch {
                text = "Export failed: \(error.localizedDescription)"
                isError = true
            }
            self.statusCapsule.apply(.message(text, isError: isError))
            let work = DispatchWorkItem { [weak self] in self?.statusCapsule.apply(.hidden) }
            self.messageResetWork = work
            DispatchQueue.main.asyncAfter(deadline: .now() + (isError ? 5 : 2.5), execute: work)
        }
    }

    // MARK: - Keyboard

    override var keyCommands: [UIKeyCommand]? {
        var commands: [UIKeyCommand] = [
            UIKeyCommand(title: "Undo", action: #selector(keyUndo), input: "z", modifierFlags: .command),
            UIKeyCommand(title: "Redo", action: #selector(keyRedo), input: "z", modifierFlags: [.command, .shift]),
            UIKeyCommand(title: "Close Tab", action: #selector(keyCloseTab), input: "w", modifierFlags: .command),
            UIKeyCommand(title: "Next Tab", action: #selector(keyNextTab), input: "\t", modifierFlags: .control),
            UIKeyCommand(title: "Previous Tab", action: #selector(keyPreviousTab), input: "\t", modifierFlags: [.control, .shift]),
            UIKeyCommand(title: "Toggle Inspector", action: #selector(keyInspector), input: "i", modifierFlags: .command),
            UIKeyCommand(title: "Flag", action: #selector(keyFlag), input: "f"),
            UIKeyCommand(title: "Mark Completed", action: #selector(keyCompleted), input: "f", modifierFlags: .shift),
            UIKeyCommand(title: "Zoom 100%", action: #selector(toggleFocusZoom), input: "z"),
            UIKeyCommand(title: "Before / After", action: #selector(keyBefore), input: "\\"),
            UIKeyCommand(title: "Crop & Straighten", action: #selector(keyCrop), input: "c"),
            UIKeyCommand(title: detectionTool != nil ? "Apply Blur" : "Finish Crop", action: #selector(keyFinishCrop), input: "\r"),
            UIKeyCommand(title: "Detect Faces & Plates", action: #selector(keyDetect), input: "d"),
            UIKeyCommand(title: "Layers", action: #selector(keyLayers), input: "l"),
            UIKeyCommand(title: "Draw Blur", action: #selector(keyDrawBlur), input: "b"),
            UIKeyCommand(title: "Duplicate Layer", action: #selector(keyDuplicateLayer), input: "d", modifierFlags: .command),
            UIKeyCommand(title: "Delete Layer", action: #selector(keyDeleteLayer), input: UIKeyCommand.inputDelete),
            UIKeyCommand(title: "Previous Photo", action: #selector(keyPreviousPhoto), input: UIKeyCommand.inputLeftArrow),
            UIKeyCommand(title: "Next Photo", action: #selector(keyNextPhoto), input: UIKeyCommand.inputRightArrow),
            UIKeyCommand(title: "Back", action: #selector(keyBack), input: UIKeyCommand.inputEscape),
        ]
        for number in 1...9 {
            commands.append(UIKeyCommand(title: "Tab \(number)", action: #selector(keySelectTab(_:)), input: "\(number)", modifierFlags: .command))
        }
        commands.forEach { $0.wantsPriorityOverSystemBehavior = true }
        return commands
    }

    @objc private func keyUndo() { undo() }
    @objc private func keyRedo() { redo() }
    @objc private func keyCloseTab() { if let activeTabId { closeTab(activeTabId) } }
    @objc private func keyNextTab() { switchTab(by: 1) }
    @objc private func keyPreviousTab() { switchTab(by: -1) }
    @objc private func keyInspector() { toggleInspector() }
    @objc private func keyFlag() { toggleFlag() }
    @objc private func keyCompleted() { toggleCompleted() }
    @objc private func keyBefore() { toggleBefore() }
    @objc private func keyBack() {
        if cropTool != nil {
            finishCrop()
        } else if let detectionTool {
            if detectionTool.selectedCount > 0 { detectionTool.clearSelection() } else { setDetecting(false) }
        } else if isSelectingBlur {
            setDrawBlurArmed(false)
        } else if let layerTool, layerTool.selectedLayerId != nil {
            layerTool.select(nil)
        } else {
            goBack()
        }
    }

    @objc private func keyLayers() {
        if !isSelectingBlur, layerTool != nil { selectPage(.light) } else { openTool(.layers) }
    }

    @objc private func keyDrawBlur() {
        setDrawBlurArmed(!(layerTool?.isDrawArmed ?? false))
    }

    @objc private func keyDuplicateLayer() {
        if let id = layerTool?.selectedLayerId { duplicateLayer(id) }
    }

    @objc private func keyDeleteLayer() {
        if let id = layerTool?.selectedLayerId { deleteLayer(id) }
    }

    @objc private func keyCrop() {
        if cropTool != nil { finishCrop() } else { openTool(.crop) }
    }

    @objc private func keyFinishCrop() {
        if cropTool != nil {
            finishCrop()
        } else if let detectionTool, detectionTool.selectedCount > 0 {
            applyDetectedBlur()
        }
    }

    @objc private func keyDetect() { toggleDetection() }
    @objc private func keyPreviousPhoto() { filmstrip.neighbour(-1).map(openPhoto) }
    @objc private func keyNextPhoto() { filmstrip.neighbour(1).map(openPhoto) }

    @objc private func keySelectTab(_ command: UIKeyCommand) {
        guard let input = command.input, let number = Int(input) else { return }
        // ⌘9 is always the last tab, like Safari.
        let index = number == 9 ? tabs.count - 1 : number - 1
        guard tabs.indices.contains(index) else { return }
        activate(tabId: tabs[index].id)
    }
}

// MARK: - TabOverviewDelegate

extension EditWorkspaceViewController: TabOverviewDelegate {
    func tabOverview(_ overview: TabOverviewViewController, didSelect tabId: String) {
        activate(tabId: tabId)
    }

    func tabOverview(_ overview: TabOverviewViewController, didClose tabId: String) {
        closeTab(tabId)
    }

    func tabOverviewDidRequestCloseOthers(_ overview: TabOverviewViewController, keeping tabId: String) {
        closeOtherTabs(keeping: tabId)
    }

    func tabOverviewDidRequestAdd(_ overview: TabOverviewViewController) {
        presentAddTab(from: overview)
    }
}

// MARK: - Tools (Light & Color, Crop & Straighten)

extension EditWorkspaceViewController {
    /// Connects a tool panel (iPad panel or iPhone sheet) to `photo-core`.
    private func wireTools(_ panel: EditToolPanelView) {
        let light = panel.lightPanel
        light.onBegin = { [weak self] label in self?.beginLightGesture(label: label) }
        light.onChange = { [weak self] values in self?.updateLightGesture(values) }
        light.onEnd = { [weak self] in self?.finishLightGesture() }
        light.onSet = { [weak self] values, label in
            guard let self else { return }
            // A labelled one-step gesture, so Undo reads "Undo Reset Exposure".
            self.beginLightGesture(label: label)
            self.updateLightGesture(values)
            self.finishLightGesture()
        }

        let crop = panel.cropPanel
        crop.onStraightenBegin = { [weak self] in self?.cropTool?.beginStraighten() }
        crop.onStraightenChange = { [weak self] degrees in self?.cropTool?.changeStraighten(degrees) }
        crop.onStraightenEnd = { [weak self] in self?.cropTool?.endStraighten() }
        crop.onStraightenReset = { [weak self] in self?.cropTool?.resetStraighten() }
        crop.onAspect = { [weak self] preset, portrait in self?.cropTool?.setAspect(preset, portrait: portrait) }
        crop.onRotate = { [weak self] clockwise in
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            self?.cropTool?.rotate(clockwise: clockwise)
        }
        crop.onReset = { [weak self] in self?.cropTool?.reset() }
        crop.onDone = { [weak self] in self?.finishCrop() }

        let layers = panel.layersPanel
        layers.thumbnailProvider = { [weak self] path in self?.store.editImages.placedAssetThumbnail(path: path) }
        layers.onSelect = { [weak self] id in
            self?.setDetecting(false)
            guard let self else { return }
            if self.isSelectingBlur, let id, self.graph?.layer(id: id)?.blur != nil {
                self.layerTool?.selectDrawingRegion(id)
            } else {
                if self.isSelectingBlur { self.setDrawBlurArmed(false) }
                self.layerTool?.select(id)
            }
        }
        layers.onToggleVisibility = { [weak self] id in self?.toggleLayerVisibility(id) }
        layers.onRename = { [weak self] id in self?.renameLayer(id) }
        layers.onDuplicate = { [weak self] id in self?.duplicateLayer(id) }
        layers.onDelete = { [weak self] id in self?.deleteLayer(id) }
        layers.onMove = { [weak self] id, index in self?.moveLayer(id, toOverlayIndex: index) }
        layers.onPixelation = { [weak self] enabled in self?.layerTool?.choosePixelation(enabled) }
        layers.onShape = { [weak self] shape in self?.layerTool?.chooseShape(shape) }
        layers.onAddImage = { [weak self] source in self?.presentImagePicker(source) }
        layers.onParameterBegin = { [weak self] parameter in self?.layerTool?.beginParameter(parameter) }
        layers.onParameterChange = { [weak self] parameter, value in self?.layerTool?.changeParameter(parameter, value: value) }
        layers.onParameterEnd = { [weak self] in self?.layerTool?.endParameter() }
        layers.onParameterSet = { [weak self] parameter, value, label in self?.layerTool?.setParameter(parameter, value: value, label: label) }
        layers.onToggleAspectLock = { [weak self] in self?.layerTool?.toggleAspectLock() }
    }

    // MARK: Pages

    /// Opens `page` in the inspector (iPad) or the tools sheet (iPhone).
    func openTool(_ page: EditPanelPage) {
        if isSelectingBlur { setDrawBlurArmed(false) }
        if isCompact {
            showToolSheet(page: page)
            return
        }
        if !isInspectorVisible {
            isInspectorVisible = true
            applyInspectorState(animated: true)
        }
        selectPage(page)
    }

    func selectPage(_ page: EditPanelPage) {
        if isSelectingBlur { setDrawBlurArmed(false) }
        finishLightGesture()
        // Detection lives beside the Layers page; any other tool ends it.
        if page != .layers { wantsDetection = false }
        panelPage = page
        toolPanel.show(page: page)
        if let toolSheet {
            toolSheet.panel.show(page: page)
            toolSheet.selectDetent(for: page, animated: true)
        }
        // The tab remembers its tool.
        let pageTool: EditToolDto? = wantsDetection ? .aiDetect : (page == .layers ? layersToolKind : page.tool)
        if let tool = pageTool, let tabId = activeTabId, let item = tabItems[tabId], item.viewState.activeTool != tool {
            var state = item.viewState
            state.activeTool = tool
            if let updated = try? store.updateTabViewState(id: tabId, viewState: state) {
                tabItems[tabId] = updated
            }
        }
        UISelectionFeedbackGenerator().selectionChanged()
        updateToolMode()
        updateInspector()
        UIAccessibility.post(notification: .screenChanged, argument: page.accessibilityName)
    }

    /// Leaves Crop for Light & Color (iPad) or closes the tools sheet (iPhone).
    func finishCrop() {
        if isCompact, toolSheet != nil {
            hideToolSheet(animated: true)
        } else {
            selectPage(.light)
        }
    }

    private func togglePanelSide() {
        panelSide = panelSide == .leading ? .trailing : .leading
        toolPanel.setSide(panelSide)
        applyPanelSideConstraints()
        UIView.animate(withDuration: UIAccessibility.isReduceMotionEnabled ? 0 : 0.25, delay: 0, usingSpringWithDamping: 0.9, initialSpringVelocity: 0) {
            self.view.layoutIfNeeded()
        }
        updateActionButtons()
        updateFitInsets()
    }

    // MARK: iPhone tools sheet

    func showToolSheet(page: EditPanelPage) {
        if isSelectingBlur { setDrawBlurArmed(false) }
        let page: EditPanelPage = page == .info ? .light : page
        // iPhone: the detection bar and the tools sheet take turns.
        if wantsDetection { setDetecting(false) }
        if let toolSheet {
            if toolSheet.panel.page != page { selectPage(page) }
            return
        }
        if let presented = presentedViewController {
            presented.dismiss(animated: true) { [weak self] in self?.showToolSheet(page: page) }
            return
        }
        let sheet = EditToolSheetViewController()
        sheet.loadViewIfNeeded()
        wireTools(sheet.panel)
        sheet.panel.onSelectPage = { [weak self] page in self?.selectPage(page) }
        sheet.onFrameChange = { [weak self] frame in self?.toolSheetFrameDidChange(frame) }
        sheet.onDismiss = { [weak self] in self?.toolSheetDidDismiss() }
        toolSheet = sheet
        sheet.selectDetent(for: page, animated: false)
        present(sheet, animated: true)
        selectPage(page)
        updateActionButtons()
    }

    func hideToolSheet(animated: Bool, completion: (() -> Void)? = nil) {
        guard let toolSheet, toolSheet.presentingViewController != nil else {
            toolSheetDidDismiss()
            completion?()
            return
        }
        finishLightGesture()
        // Leave crop first so the canvas is back to the edited photo as the sheet slides away.
        self.toolSheet = nil
        updateToolMode()
        toolSheet.dismiss(animated: animated) { [weak self] in
            self?.toolSheetDidDismiss()
            completion?()
        }
    }

    private func toolSheetFrameDidChange(_ frame: CGRect) {
        guard toolSheet != nil else { return }
        let top = view.convert(frame, from: nil).minY
        guard top.isFinite, toolSheetTop != top else { return }
        toolSheetTop = top
        updateFitInsets(layoutFirst: false)
    }

    private func toolSheetDidDismiss() {
        finishLightGesture()
        toolSheet = nil
        toolSheetTop = nil
        updateToolMode()
        updateFitInsets(layoutFirst: false)
        updateActionButtons()
    }

    /// Presents `controller` once the tools sheet (if any) is out of the way.
    private func presentOverTools(_ controller: UIViewController) {
        if toolSheet != nil {
            hideToolSheet(animated: true) { [weak self] in self?.present(controller, animated: true) }
        } else {
            present(controller, animated: true)
        }
    }

    // MARK: Crop mode

    /// Crop & Straighten is on screen (iPad inspector or iPhone sheet showing it).
    private var wantsCrop: Bool {
        if wantsDetection || isSelectingBlur { return false }
        if isCompact { return toolSheet?.panel.page == .crop }
        return isInspectorVisible && toolPanel.page == .crop
    }

    /// Enters, re-syncs or leaves crop / layers mode to match the visible tool and active photo.
    func updateToolMode() {
        updateCropMode()
        updateLayerMode()
        updateDetectionMode()
        updateDock()
    }

    private func updateCropMode() {
        guard wantsCrop, let photoId = activePhotoId, let graph else {
            exitCrop()
            return
        }
        guard let source, source.photoId == photoId else {
            // The new photo's pixels aren't here yet; don't keep cropping the previous one.
            if cropTool?.photoId != photoId { exitCrop() }
            return
        }
        let photo = activePhoto
        let fullSize = CGSize(width: Int(photo?.width ?? 0), height: Int(photo?.height ?? 0))
        if let cropTool {
            cropTool.sync(photoId: photoId, fullSize: fullSize, source: source.image, graph: graph)
        } else {
            canvas.showsBefore = false
            let tool = CropToolController(store: store, canvas: canvas, overlay: cropOverlay, photoId: photoId, fullSize: fullSize, source: source.image, graph: graph)
            tool.onGraphChange = { [weak self] graph, committed in self?.applyToolGraph(graph, committed: committed) }
            tool.onInteraction = { [weak self] active in self?.setChromeDimmed(active) }
            tool.onError = { [weak self] error in self?.presentToolError(error) }
            cropTool = tool
            cropOverlay.isHidden = false
            cropOverlay.alpha = isChromeHidden ? 0 : 1
            updateCropFitArea()
            updateBeforeState()
            updateActionButtons()
            UIAccessibility.post(notification: .layoutChanged, argument: cropOverlay)
        }
    }

    /// Leaves crop mode: the canvas shows the cropped result again, at Fit.
    func exitCrop() {
        guard let cropTool else { return }
        cropTool.finish()
        self.cropTool = nil
        cropOverlay.isHidden = true
        setChromeDimmed(false)
        if let source, source.photoId == activePhotoId, let photo = activePhoto, let content = makeContent(source, photo: photo) {
            canvas.setContent(content, viewport: .fit)
        }
        updateBeforeState()
        updateActionButtons()
    }

    // MARK: Light & Color gestures

    private func beginLightGesture(label: String) {
        finishLightGesture()
        guard let photoId = activePhotoId else { return }
        do {
            try store.beginGesture(photoId: photoId, label: label)
            lightGesturePhotoId = photoId
        } catch {
            presentToolError(error)
        }
    }

    private func updateLightGesture(_ values: LightAndColorDto) {
        guard let photoId = lightGesturePhotoId, photoId == activePhotoId else { return }
        do {
            let updated = try store.updateGesture(photoId: photoId, update: .lightAndColor(lightAndColor: values))
            applyToolGraph(updated, committed: false)
        } catch {
            presentToolError(error)
        }
    }

    /// Commits an open slider gesture as one undo step.
    private func finishLightGesture() {
        guard let photoId = lightGesturePhotoId else { return }
        lightGesturePhotoId = nil
        do {
            try store.commitGesture(photoId: photoId)
        } catch {
            presentToolError(error)
        }
        if photoId == activePhotoId, let fresh = try? store.editGraph(photoId: photoId) {
            applyToolGraph(fresh, committed: true)
        }
    }

    /// A graph produced by a tool: redraw at once; on commit also refresh history & chrome.
    private func applyToolGraph(_ updated: PhotoEditGraphDto, committed: Bool) {
        graph = updated
        if cropTool == nil {
            refreshCanvasContent()
        }
        guard committed else { return }
        if let activePhotoId { history = store.historyState(photoId: activePhotoId) }
        // Tab "edited" dots and the tab overview follow photo-core's dirty state.
        let items = store.listTabs()
        tabItems = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        tabs = items.map { EditTabModel(tab: $0, photo: catalog[$0.photoId] ?? store.photo(id: $0.photoId)) }
        updateChrome()
    }

    /// Design rule: chrome steps back while a crop handle or the straighten dial is dragged.
    private func setChromeDimmed(_ dimmed: Bool) {
        guard !isChromeHidden else { return }
        let alpha: CGFloat = dimmed ? 0.25 : 1
        let changes = {
            self.topBar.alpha = alpha
            self.actionsSurface.alpha = alpha
            if self.showsToolDock { self.toolDock.alpha = alpha }
            if self.isFilmstripCollapsed {
                self.filmstripExpandButton.alpha = alpha
            } else if !self.isSelectingBlur && !self.wantsDetection {
                self.filmstrip.alpha = alpha
            }
        }
        UIView.animate(withDuration: 0.18, delay: 0, options: [.beginFromCurrentState, .allowUserInteraction], animations: changes)
    }

    private func presentToolError(_ error: Error) {
        let presenter: UIViewController = toolSheet.flatMap { $0.presentingViewController != nil ? $0 : nil } ?? self
        presenter.presentError(error, title: "Couldn’t update edits")
    }
}

// MARK: - Layers (blur regions & placed images)

extension EditWorkspaceViewController {
    /// The Layers page is on screen (iPad inspector or iPhone sheet showing it).
    private var wantsLayers: Bool {
        if isSelectingBlur { return true }
        if wantsDetection { return false }
        if isCompact { return toolSheet?.panel.page == .layers }
        return isInspectorVisible && toolPanel.page == .layers
    }

    /// The tab tool the Layers page records: `.placedImage` while a placed image is selected.
    private var layersToolKind: EditToolDto {
        let selected = layerTool?.selectedLayerId ?? activeTabId.flatMap { tabItems[$0]?.viewState.selectedLayerId }
        return selected.flatMap { graph?.layer(id: $0) }?.placed != nil ? .placedImage : .blur
    }

    private var tabSelectedLayerId: String? {
        activeTabId.flatMap { tabItems[$0]?.viewState.selectedLayerId }
    }

    private func updateLayerMode() {
        guard wantsLayers, cropTool == nil, let photoId = activePhotoId, let graph else {
            exitLayers()
            return
        }
        if let layerTool {
            layerTool.sync(photoId: photoId, graph: graph, selectedLayerId: tabSelectedLayerId)
            return
        }
        let tool = LayerToolController(store: store, canvas: canvas, overlay: layerOverlay, photoId: photoId, graph: graph, selectedLayerId: tabSelectedLayerId)
        tool.onGraphChange = { [weak self] graph, committed in self?.applyToolGraph(graph, committed: committed) }
        tool.onSelectionChange = { [weak self] id in self?.layerSelectionDidChange(id) }
        tool.onInteraction = { [weak self] active in self?.setChromeDimmed(active) }
        tool.onError = { [weak self] error in self?.presentToolError(error) }
        layerTool = tool
        tool.setDrawArmed(isSelectingBlur)
        layerOverlay.alpha = isChromeHidden ? 0 : 1
        updateBeforeState()
        updateInspector()
    }

    /// Leaves layers mode (commits an unfinished manipulation, hides the canvas indicators).
    func exitLayers() {
        guard let layerTool else { return }
        let wasInteracting = layerTool.isInteracting
        layerTool.finish()
        self.layerTool = nil
        if wasInteracting { setChromeDimmed(false) }
    }

    /// Canvas tap: the Layers tool selects / deselects / places first. With any other tool (or
    /// none) showing, tapping a blur region or placed image selects it and opens Layers.
    private func canvasTapped(at point: CGPoint) {
        if let layerTool, layerTool.handleTap(at: point) { return }
        if let detectionTool, detectionTool.handleTap(at: point) { return }
        if layerTool == nil, cropTool == nil, detectionTool == nil, !isChromeHidden, !canvas.isShowingBefore, let graph {
            let frame = canvas.imageFrame
            if !frame.isNull, let layer = LayerToolController.visibleLayers(at: point, in: graph, space: LayerSpace(imageRect: frame)).first {
                selectLayerFromCanvas(layer.id)
                return
            }
        }
        setChromeHidden(!isChromeHidden)
    }

    /// Selects `id` and brings up the Layers tool (iPad inspector or iPhone tools sheet). The
    /// selection is written to the tab first, so it survives a sheet that presents later.
    func selectLayerFromCanvas(_ id: String) {
        if let tabId = activeTabId, let item = tabItems[tabId] {
            var state = item.viewState
            state.selectedLayerId = id
            if let updated = try? store.updateTabViewState(id: tabId, viewState: state) {
                tabItems[tabId] = updated
            }
        }
        UISelectionFeedbackGenerator().selectionChanged()
        openTool(.layers)
        layerTool?.select(id)
    }

    private func layerSelectionDidChange(_ id: String?) {
        if let tabId = activeTabId, let item = tabItems[tabId] {
            var state = item.viewState
            state.selectedLayerId = id
            if wantsLayers { state.activeTool = layersToolKind }
            if state != item.viewState, let updated = try? store.updateTabViewState(id: tabId, viewState: state) {
                tabItems[tabId] = updated
            }
        }
        updateInspector()
        if let id, let layer = graph?.layer(id: id) {
            UIAccessibility.post(notification: .announcement, argument: "\(layer.name) selected")
        }
    }

    private func configureToolDock() {
        for (button, page) in [(adjustButton, EditPanelPage.light), (cropButton, .crop), (layersButton, .layers)] {
            button.addAction(UIAction { [weak self] _ in
                guard let self else { return }
                self.closeCompactFilmstrip()
                if !self.isCompact, self.isInspectorVisible, self.toolPanel.page == page {
                    self.toggleInspector()
                } else {
                    self.openTool(page)
                }
            }, for: .primaryActionTriggered)
        }
        blurButton.addAction(UIAction { [weak self] _ in
            guard let self, !self.isCompact else { return }
            self.setDrawBlurArmed(true)
        }, for: .primaryActionTriggered)
        // iPhone: Blur opens its menu; the strip makes way for it.
        blurButton.addAction(UIAction { [weak self] _ in self?.closeCompactFilmstrip() }, for: .menuActionTriggered)
        let layersWidth = selectionLayers.widthAnchor.constraint(equalToConstant: EditChrome.barHeight)
        layersWidth.priority = .required - 1
        layersWidth.isActive = true
        selectionLayers.accessibilityLabel = "Toggle Layers"
        selectionLayers.addAction(UIAction { [weak self] _ in self?.toggleInspector() }, for: .primaryActionTriggered)
        for (index, button) in shapeButtons.enumerated() {
            button.addAction(UIAction { [weak self] _ in
                self?.selectBlur(LayerToolController.shapes[index])
            }, for: .primaryActionTriggered)
        }
        func fill(_ surface: UIVisualEffectView, with buttons: [UIButton], inset: CGFloat = 0) {
            let stack = UIStackView(arrangedSubviews: buttons)
            stack.distribution = .fillEqually
            stack.translatesAutoresizingMaskIntoConstraints = false
            let content = surface.contentView
            content.addSubview(stack)
            NSLayoutConstraint.activate([
                stack.topAnchor.constraint(equalTo: content.topAnchor, constant: inset),
                stack.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -inset),
                stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 6),
                stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -6),
            ])
        }
        fill(toolDock, with: [adjustButton, cropButton, blurButton, layersButton], inset: 4)
        toolScrubber = ToolBarScrubber(host: toolDock.contentView, buttons: [adjustButton, cropButton, blurButton, layersButton])
        fill(shapeBar, with: shapeButtons + [detectButton])
        styleButton.setContentHuggingPriority(.required, for: .horizontal)
        styleButton.showsMenuAsPrimaryAction = true
        styleButton.configuration?.indicator = .popup
        styleButton.configuration?.contentInsets = .zero
        styleButton.configuration?.baseForegroundColor = AppTheme.textPrimary
        styleButton.accessibilityLabel = "Blur style"
        intensitySlider.onBegin = { [weak self] in
            guard let tool = self?.layerTool, tool.hasDrawingSelection else { return }
            tool.beginParameter(.intensity)
        }
        intensitySlider.onChange = { [weak self] value in
            LayerToolController.defaultIntensity = value
            self?.layerTool?.changeParameter(.intensity, value: value)
        }
        intensitySlider.onEnd = { [weak self] in self?.layerTool?.endParameter() }
        intensitySlider.onReset = { [weak self] in
            LayerToolController.defaultIntensity = 0.75
            if let tool = self?.layerTool, tool.hasDrawingSelection {
                tool.setParameter(.intensity, value: 0.75, label: "Reset Intensity")
            }
            self?.updateBlurSettings()
        }
    }

    private var showsToolDock: Bool {
        !isSelectingBlur && !wantsDetection && !(isCompact && toolSheet != nil)
    }

    private func updateDock(animated: Bool = true) {
        let focused = isSelectingBlur || wantsDetection
        filmstripExpandButton.isHidden = focused || isCompact
        let dockVisible = showsToolDock && !isChromeHidden
        let stripVisible = !focused && !isFilmstripCollapsed && !isChromeHidden
        tabPill.isExpanded = isCompact && stripVisible
        setBottomBar(toolDock, visible: dockVisible, animated: animated)
        // iPhone: the strip is the pill's glass growing downwards, not a second bar appearing.
        if filmstrip.isUserInteractionEnabled != stripVisible || !animated {
            if isCompact, animated, !isTogglingChrome, view.window != nil, !UIAccessibility.isReduceMotionEnabled {
                morphFilmstrip(open: stripVisible)
            } else {
                finishMorph()
                setBottomBar(filmstrip, visible: stripVisible, animated: animated)
            }
        }
        updateHeader(animated: animated)
        let active = isInspectorVisible && !isCompact ? toolPanel.page : nil
        for (button, page) in [(adjustButton, EditPanelPage.light), (cropButton, .crop), (layersButton, .layers)] {
            button.configuration?.baseForegroundColor = page == active ? AppTheme.accentPrimary : AppTheme.textPrimary
            button.accessibilityTraits = page == active ? [.button, .selected] : .button
        }
        selectionLayers.accessibilityValue = isInspectorVisible ? "Open" : "Closed"
        selectionLayers.configuration?.baseForegroundColor = isInspectorVisible ? AppTheme.accentPrimary : AppTheme.textPrimary
    }

    /// The bar's frame ignoring any transform.
    private func restingFrame(_ bar: UIView) -> CGRect {
        CGRect(x: bar.center.x - bar.bounds.width / 2, y: bar.center.y - bar.bounds.height / 2,
               width: bar.bounds.width, height: bar.bounds.height)
    }

    /// iPhone: the strip takes the header's place. Back, Undo/Flag and More step aside while
    /// the pill's glass becomes the strip; they return when it closes.
    private var compactStripCoversHeader: Bool {
        isCompact && filmstrip.isUserInteractionEnabled && !isChromeHidden
    }

    private func updateHeader(animated: Bool) {
        let visible = !isChromeHidden && !compactStripCoversHeader
        // Only on a change: other code dims or hides the header for its own reasons.
        guard visible != headerShown else { return }
        headerShown = visible
        let header: [UIView] = [topBar, actionsSurface]
        header.forEach { $0.isUserInteractionEnabled = visible }
        topBar.accessibilityElementsHidden = !visible
        actionsSurface.accessibilityElementsHidden = !visible
        compactZoomChipTop.constant = compactStripCoversHeader
            ? EditChrome.filmstripHeight - EditChrome.barHeight + AppTheme.Spacing.s
            : AppTheme.Spacing.s
        let changes = { header.forEach { $0.alpha = visible ? 1 : 0 } }
        if animated, view.window != nil {
            UIView.animate(withDuration: visible ? 0.22 : 0.14, delay: visible ? 0.04 : 0,
                           options: [.beginFromCurrentState, .allowUserInteraction], animations: changes)
        } else {
            changes()
        }
    }

    /// The strip opens like a system menu from its button: inside a glass container, a stand-in
    /// for the pill melts away while a second piece of glass materialises out of it and springs
    /// (with a little overshoot) into the strip's frame; the two merge as liquid while they
    /// overlap. The strip's contents come in before the glass settles. Closing runs it back.
    /// At rest the real strip and pill take over; they are the same glass, so the hand-off is
    /// invisible.
    private func morphFilmstrip(open: Bool) {
        finishMorph()
        morphGeneration += 1
        let generation = morphGeneration
        view.layoutIfNeeded()
        let pillFrame = tabPill.convert(tabPill.bounds, to: view)
        let pillRadius = EditChrome.barHeight / 2
        let stripFrame = restingFrame(filmstrip)
        let stripRadius = EditFilmstripView.cornerRadius
        let stripContent = filmstrip.glassContent

        // A container over the header row lets the two pieces of glass merge.
        let container = Glass.makeContainer(spacing: 24)
        container.isUserInteractionEnabled = false
        container.frame = view.bounds
        view.insertSubview(container, aboveSubview: topBar)
        morphSurface = container

        func glass(frame: CGRect, radius: CGFloat, visible: Bool) -> UIVisualEffectView {
            let piece = Glass.makeSurface(cornerRadius: radius)
            if !visible { piece.effect = nil }
            piece.frame = frame
            container.contentView.addSubview(piece)
            // Resolve the glass shape now, so its first frame isn't drawn square.
            piece.layoutIfNeeded()
            return piece
        }
        // `pill` stays the pill's shape; `strip` travels between the two shapes.
        let pill = glass(frame: pillFrame, radius: pillRadius, visible: !open)
        let strip = glass(frame: open ? pillFrame : stripFrame, radius: open ? pillRadius : stripRadius, visible: open)
        // The pill's label rides on the moving glass: it shrinks away as the strip pulls out of
        // it, and comes back as the strip shrinks into it, so the glass is never empty.
        if let snapshot = tabPill.snapshotView(afterScreenUpdates: false) {
            snapshot.bounds = CGRect(origin: .zero, size: pillFrame.size)
            snapshot.center = CGPoint(x: strip.contentView.bounds.midX, y: strip.contentView.bounds.midY)
            snapshot.autoresizingMask = [.flexibleLeftMargin, .flexibleRightMargin, .flexibleTopMargin, .flexibleBottomMargin]
            strip.contentView.addSubview(snapshot)
            if open {
                UIView.animate(withDuration: 0.12, delay: 0, options: [.allowUserInteraction]) {
                    snapshot.alpha = 0
                    snapshot.transform = CGAffineTransform(scaleX: 0.9, y: 0.9)
                }
            } else {
                snapshot.alpha = 0
                snapshot.transform = CGAffineTransform(scaleX: 0.9, y: 0.9)
                UIView.animate(withDuration: 0.2, delay: 0.06, options: [.allowUserInteraction, .curveEaseOut]) {
                    snapshot.alpha = 1
                    snapshot.transform = .identity
                }
            }
        }

        // The real strip shows its contents over the moving glass; its own glass stays off
        // until the hand-off.
        filmstrip.isUserInteractionEnabled = open
        filmstrip.accessibilityElementsHidden = !open
        filmstrip.isHidden = false
        filmstrip.alpha = 1
        filmstrip.setGlassVisible(false)
        tabPill.alpha = 0

        if open {
            // Contents ride on the glass: they start squeezed into the pill and settle with it.
            stripContent.alpha = 0
            filmstrip.transform = Self.transform(from: stripFrame, to: pillFrame)
            UIView.animate(withDuration: 0.26, delay: 0.14, options: [.allowUserInteraction, .curveEaseOut]) {
                stripContent.alpha = 1
            }
        } else {
            UIView.animate(withDuration: 0.12, delay: 0, options: [.allowUserInteraction, .beginFromCurrentState]) {
                stripContent.alpha = 0
            }
        }

        UIView.animate(springDuration: open ? 0.5 : 0.42, bounce: open ? 0.22 : 0.08, initialSpringVelocity: 0,
                       delay: 0, options: [.allowUserInteraction, .beginFromCurrentState]) {
            strip.frame = open ? stripFrame : pillFrame
            Glass.setCornerRadius(open ? stripRadius : pillRadius, of: strip)
            strip.effect = open ? UIGlassEffect(style: .regular) : nil
            pill.effect = open ? nil : UIGlassEffect(style: .regular)
            self.filmstrip.transform = open ? .identity : Self.transform(from: stripFrame, to: pillFrame)
        } completion: { _ in
            guard generation == self.morphGeneration else { return }
            self.settleMorph()
        }
        if !open {
            // A spring reports completion long after it looks settled: bring the pill's
            // contents back as the glass arrives, not when the callback fires.
            UIView.animate(withDuration: 0.1, delay: 0.26, options: [.allowUserInteraction]) {
                self.tabPill.alpha = 1
                // Cross-fade, so two layers of glass never stack up brighter.
                container.alpha = 0
            } completion: { _ in
                guard generation == self.morphGeneration else { return }
                self.settleMorph()
            }
        }
    }

    /// Maps `frame` onto `target` (scale about the centre, then move).
    private static func transform(from frame: CGRect, to target: CGRect) -> CGAffineTransform {
        guard frame.width > 0, frame.height > 0 else { return .identity }
        return CGAffineTransform(translationX: target.midX - frame.midX, y: target.midY - frame.midY)
            .scaledBy(x: target.width / frame.width, y: target.height / frame.height)
    }

    /// Ends a morph in progress and settles the pill and strip on their final state.
    private func finishMorph() {
        guard morphSurface != nil else { return }
        morphGeneration += 1
        settleMorph()
    }

    private func settleMorph() {
        morphSurface?.removeFromSuperview()
        morphSurface = nil
        tabPill.alpha = 1
        filmstrip.setGlassVisible(true)
        filmstrip.glassContent.alpha = 1
        filmstrip.transform = .identity
        filmstrip.alpha = filmstrip.isUserInteractionEnabled ? 1 : 0
        filmstrip.isHidden = !filmstrip.isUserInteractionEnabled
    }

    /// Disable outgoing controls immediately, but let the glass finish its exit.
    private func setBottomBar(_ bar: UIView, visible: Bool, animated: Bool) {
        guard bar.isUserInteractionEnabled != visible || !animated else { return }
        bar.isUserInteractionEnabled = visible
        bar.accessibilityElementsHidden = !visible
        // Bars rise from below; the iPhone strip (at the top) drops from above.
        let offset: CGFloat = bar === filmstrip && isCompact ? -12 : 12
        let resting = CGAffineTransform(translationX: 0, y: offset).scaledBy(x: 0.96, y: 0.96)
        let reduceMotion = UIAccessibility.isReduceMotionEnabled
        if visible && bar.isHidden {
            bar.transform = reduceMotion ? .identity : resting
            bar.isHidden = false
        }
        let changes = {
            bar.alpha = visible ? 1 : 0
            bar.transform = visible || reduceMotion ? .identity : resting
        }
        guard animated, view.window != nil else {
            changes()
            bar.isHidden = !visible
            return
        }
        UIView.animate(withDuration: reduceMotion ? 0.12 : 0.24, delay: 0,
                       usingSpringWithDamping: 0.86, initialSpringVelocity: 0,
                       options: [.allowUserInteraction, .beginFromCurrentState], animations: changes) { _ in
            if !bar.isUserInteractionEnabled { bar.isHidden = true }
        }
    }

    private func updateBlurSettings() {
        let pixelated = layerTool?.usesPixelation ?? LayerToolController.defaultPixelated
        let title = pixelated ? "Pixelated" : "Gaussian"
        if styleButton.configuration?.title != title {
            styleButton.configuration?.title = title
            styleButton.accessibilityValue = title
            let styles = [("Gaussian", "drop", false), ("Pixelated", "square.grid.3x3.fill", true)]
            styleButton.menu = UIMenu(options: .singleSelection, children: styles.map { name, icon, enabled in
                UIAction(title: name, image: UIImage(systemName: icon), state: pixelated == enabled ? .on : .off) { [weak self] _ in
                    self?.layerTool?.choosePixelation(enabled)
                    self?.updateBlurSettings()
                }
            })
        }
        let selected = layerTool?.hasDrawingSelection == true ? layerTool?.selectedLayer?.blur : nil
        intensitySlider.setValue(selected?.intensity ?? LayerToolController.defaultIntensity)
    }

    private func configureBrushSize() {
        brushPreview.isUserInteractionEnabled = false
        brushPreview.isHidden = true
        brushPreview.backgroundColor = UIColor.white.withAlphaComponent(0.16)
        brushPreview.layer.borderColor = UIColor.white.cgColor
        brushPreview.layer.borderWidth = 1.5
        brushPreview.layer.shadowColor = UIColor.black.cgColor
        brushPreview.layer.shadowOpacity = 0.9
        brushPreview.layer.shadowRadius = 2
        brushPreview.layer.shadowOffset = .zero
        view.insertSubview(brushPreview, aboveSubview: layerOverlay)

        brushBar.isHidden = true
        brushBar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(brushBar)
        let title = UILabel()
        title.text = "Size"
        title.font = AppTheme.Font.control
        title.textColor = AppTheme.textPrimary
        brushReadout.font = .monospacedDigitSystemFont(ofSize: 14, weight: .medium)
        brushReadout.textColor = AppTheme.textPrimary
        brushReadout.textAlignment = .right
        brushReadout.isAccessibilityElement = false
        brushSizeSlider.minimumValue = 4
        brushSizeSlider.maximumValue = 100
        brushSizeSlider.accessibilityLabel = "Brush size"
        brushSizeSlider.addAction(UIAction { [weak self] _ in
            self?.brushPreview.isHidden = false
            self?.positionBrushPreview()
        }, for: .touchDown)
        brushSizeSlider.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            LayerToolController.brushWidth = CGFloat(self.brushSizeSlider.value.rounded())
            self.updateBrushReadout()
            self.positionBrushPreview()
        }, for: .valueChanged)
        brushSizeSlider.addAction(UIAction { [weak self] _ in
            self?.brushPreview.isHidden = true
        }, for: [.touchUpInside, .touchUpOutside, .touchCancel])

        [title, brushSizeSlider, brushReadout].forEach { sizeRow.addArrangedSubview($0) }
        sizeRow.spacing = AppTheme.Spacing.s
        let strength = UIStackView(arrangedSubviews: [styleButton, intensitySlider])
        strength.spacing = AppTheme.Spacing.m
        strength.alignment = .center
        let row = UIStackView(arrangedSubviews: [strength, sizeRow])
        row.axis = .vertical
        row.translatesAutoresizingMaskIntoConstraints = false
        row.spacing = AppTheme.Spacing.m
        brushBar.contentView.addSubview(row)
        let safe = view.safeAreaLayoutGuide
        let width = brushBar.widthAnchor.constraint(equalToConstant: 360)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            brushBar.centerXAnchor.constraint(equalTo: canvasAreaGuide.centerXAnchor),
            brushBar.widthAnchor.constraint(lessThanOrEqualTo: canvasAreaGuide.widthAnchor),
            brushBar.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: AppTheme.Spacing.l),
            brushBar.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.s),
            styleButton.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),

            width,
            row.leadingAnchor.constraint(equalTo: brushBar.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            row.trailingAnchor.constraint(equalTo: brushBar.contentView.trailingAnchor, constant: -AppTheme.Spacing.l),
            row.topAnchor.constraint(equalTo: brushBar.contentView.topAnchor, constant: 8),
            row.bottomAnchor.constraint(equalTo: brushBar.contentView.bottomAnchor, constant: -8),
            brushReadout.widthAnchor.constraint(equalToConstant: 54),
        ])
    }

    private func updateBrushReadout() {
        let width = Int(LayerToolController.brushWidth)
        brushReadout.text = "\(width) pt"
        brushSizeSlider.accessibilityValue = "\(width) points"
    }

    private func positionBrushPreview() {
        guard !brushPreview.isHidden else { return }
        let visible = canvas.imageFrame.intersection(canvas.bounds.inset(by: canvas.fitInsets))
        guard !visible.isEmpty else { brushPreview.isHidden = true; return }
        // Brush widths are measured in screen points, including when zoomed.
        let diameter = min(LayerToolController.brushWidth, canvas.imageFrame.width, canvas.imageFrame.height)
        brushPreview.bounds.size = CGSize(width: diameter, height: diameter)
        brushPreview.center = canvas.convert(CGPoint(x: visible.midX, y: visible.midY), to: view)
        brushPreview.layer.cornerRadius = diameter / 2
    }

    private func selectionMenu() -> UIMenu {
        var children: [UIMenuElement] = zip(LayerToolController.shapes, Self.shapeOptions).map { shape, option in
            UIAction(title: option.0, image: UIImage(systemName: option.1),
                     state: isSelectingBlur && LayerToolController.defaultShape == shape ? .on : .off) { [weak self] _ in
                self?.selectBlur(shape)
            }
        }
        let detect = UIAction(title: "Detect Faces & Plates", image: UIImage(systemName: "sparkles")) { [weak self] _ in
            self?.setDetecting(true)
        }
        children.append(UIMenu(options: .displayInline, children: [detect]))
        return UIMenu(title: "Blur", children: children)
    }

    private func refreshSelectionMenu() {
        let menu = selectionMenu()
        let current = menu.children.compactMap { $0 as? UIAction }.first { $0.state == .on }
        var config = selectionButton.configuration
        config?.title = current?.title
        config?.image = current?.image
        config?.imagePadding = 6
        config?.indicator = .popup
        selectionButton.configuration = config
        selectionButton.menu = menu
        for (index, button) in shapeButtons.enumerated() {
            let active = LayerToolController.shapes[index] == LayerToolController.defaultShape
            button.configuration?.baseForegroundColor = active ? AppTheme.accentPrimary : AppTheme.textPrimary
            button.accessibilityTraits = active ? [.button, .selected] : .button
        }
        brushBar.isHidden = false
        sizeRow.isHidden = !LayerToolController.defaultShape.isBrush
        updateBlurSettings()
        brushPreview.isHidden = true
        brushSizeSlider.value = Float(LayerToolController.brushWidth)
        updateBrushReadout()
        updateFitInsets()
    }

    func selectBlur(_ shape: BlurShapeDto) {
        LayerToolController.defaultShape = shape
        if isSelectingBlur { refreshSelectionMenu() } else { setDrawBlurArmed(true) }
    }

    /// Selection owns the canvas independently of either Layers presentation.
    func setDrawBlurArmed(_ armed: Bool) {
        guard armed != isSelectingBlur else { return }
        if armed {
            guard activePhotoId != nil, graph != nil else { return }
            finishLightGesture()
            setDetecting(false)
            setChromeHidden(false)
            canvas.showsBefore = false
        }
        isSelectingBlur = armed
        if armed {
            if !isCompact, isInspectorVisible {
                panelPage = .layers
                toolPanel.show(page: .layers)
            }
            if toolSheet != nil { hideToolSheet(animated: true) }
            persistActiveTool(.blur)
        }
        topBar.isHidden = armed
        selectionBar.isHidden = !armed
        if !armed {
            brushBar.isHidden = true
            brushPreview.isHidden = true
        }
        actionsSurface.isHidden = armed
        applyInspectorState(animated: false)
        updateToolMode()
        layerTool?.setDrawArmed(armed)
        if armed { refreshSelectionMenu() }
        updateBeforeState()
        updateInspector()
        if armed {
            UIAccessibility.post(notification: .announcement, argument: "Draw with one finger. Pan and zoom with two fingers.")
        }
    }

    // MARK: Panel actions (each one photo-core transaction = one undo step)

    private func applyLayerChange(select: String?? = nil, _ change: (String) throws -> Void) {
        guard let photoId = activePhotoId else { return }
        do {
            try change(photoId)
            let fresh = try store.editGraph(photoId: photoId)
            graph = fresh
            layerTool?.sync(photoId: photoId, graph: fresh, selectedLayerId: nil)
            if let select { layerTool?.select(select) }
            applyToolGraph(fresh, committed: true)
        } catch {
            presentToolError(error)
        }
    }

    func toggleLayerVisibility(_ id: String) {
        applyLayerChange { try self.store.toggleLayerVisibility(photoId: $0, layerId: id) }
    }

    func duplicateLayer(_ id: String) {
        var copyId: String?
        applyLayerChange { copyId = try self.store.duplicateLayer(photoId: $0, layerId: id).id }
        if let copyId { layerTool?.select(copyId) }
    }

    func deleteLayer(_ id: String) {
        let wasSelected = layerTool?.selectedLayerId == id
        applyLayerChange(select: wasSelected ? .some(nil) : nil) { try self.store.deleteLayer(photoId: $0, layerId: id) }
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
    }

    func moveLayer(_ id: String, toOverlayIndex index: Int) {
        applyLayerChange { try self.store.reorderLayer(photoId: $0, layerId: id, toOverlayIndex: index) }
    }

    private func renameLayer(_ id: String) {
        guard let layer = graph?.layer(id: id) else { return }
        let alert = UIAlertController(title: "Rename Layer", message: nil, preferredStyle: .alert)
        alert.addTextField { field in
            field.text = layer.name
            field.clearButtonMode = .whileEditing
            field.autocapitalizationType = .words
            field.returnKeyType = .done
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Rename", style: .default) { [weak self, weak alert] _ in
            let name = alert?.textFields?.first?.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            guard !name.isEmpty, name != layer.name else { return }
            self?.applyLayerChange { try self?.store.renameLayer(photoId: $0, layerId: id, name: name) }
        })
        toolPresenter.present(alert, animated: true)
    }

    // MARK: Placed images

    /// The controller to present pickers/alerts from (the iPhone tools sheet when it is up).
    private var toolPresenter: UIViewController {
        toolSheet.flatMap { $0.presentingViewController != nil ? $0 : nil } ?? self
    }

    private func presentImagePicker(_ source: PlacedImageSource) {
        if isSelectingBlur { setDrawBlurArmed(false) }
        switch source {
        case .files: imageImporter.presentFiles(from: toolPresenter)
        case .photos: imageImporter.presentPhotos(from: toolPresenter)
        }
    }

    /// Copies the picked file into the project's assets (`photo-core`), then places it centred on
    /// the photo, selected and ready to move.
    private func importPlacedImage(_ picked: PlacedImageImporter.Picked) {
        guard let photoId = activePhotoId else {
            PlacedImageImporter.discard(picked)
            return
        }
        statusCapsule.apply(.activity("Adding \(picked.name)…"))
        Task { [weak self] in
            defer { PlacedImageImporter.discard(picked) }
            guard let self else { return }
            do {
                let assetPath = try await self.store.importProjectAsset(from: picked.url)
                self.statusCapsule.apply(.hidden)
                guard self.activePhotoId == photoId else { return }
                self.placeImage(assetPath: assetPath, name: picked.name)
            } catch {
                self.showTransientMessage("Couldn’t add image: \(error.localizedDescription)")
            }
        }
    }

    func placeImage(assetPath: String, name: String?) {
        guard activePhotoId != nil else { return }
        setDetecting(false)
        if layerTool == nil { openTool(.layers) }
        let assetSize = store.editImages.placedAsset(path: assetPath)?.extent.size ?? .zero
        let canvasSize = canvas.content?.pixelSize ?? .zero
        guard let bounds = LayerToolController.placedImageBounds(assetSize: assetSize, canvasSize: canvasSize) else {
            presentToolError(PlacedImageImporter.ImportError.unreadable)
            return
        }
        let placed = PlacedImageLayerDto(assetPath: assetPath, bounds: bounds, rotationDeg: 0, opacity: 1, aspectLocked: true)
        var layerId: String?
        applyLayerChange { layerId = try self.store.addPlacedImage(photoId: $0, name: name, placed).id }
        if let layerId {
            layerTool?.select(layerId)
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
        }
    }

    private func showTransientMessage(_ message: String) {
        messageResetWork?.cancel()
        statusCapsule.apply(.message(message, isError: true))
        let work = DispatchWorkItem { [weak self] in self?.statusCapsule.apply(.hidden) }
        messageResetWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 4, execute: work)
    }
}

// MARK: - Detect Faces & Plates (Apple Neural Engine)

extension EditWorkspaceViewController {
    func toggleDetection() {
        setDetecting(!wantsDetection)
    }

    /// Turns Detect Faces & Plates on or off. On iPhone the tools sheet steps aside for the
    /// detection bar; on iPad a visible inspector moves to Layers so new blur layers show up.
    func setDetecting(_ on: Bool) {
        guard on != wantsDetection else { return }
        if isSelectingBlur { setDrawBlurArmed(false) }
        if on {
            guard activePhotoId != nil else { return }
            if isCompact, toolSheet != nil {
                hideToolSheet(animated: true)
            } else if !isCompact, isInspectorVisible, toolPanel.page != .layers, toolPanel.page != .info {
                selectPage(.layers)
            }
            wantsDetection = true
            persistActiveTool(.aiDetect)
            UISelectionFeedbackGenerator().selectionChanged()
        } else {
            wantsDetection = false
            let page = isCompact ? (toolSheet?.panel.page ?? .layers) : toolPanel.page
            persistActiveTool(page == .layers ? layersToolKind : page.tool ?? .lightAndColor)
        }
        updateToolMode()
        updateInspector()
        updateActionButtons()
    }

    private func persistActiveTool(_ tool: EditToolDto) {
        guard let tabId = activeTabId, let item = tabItems[tabId], item.viewState.activeTool != tool else { return }
        var state = item.viewState
        state.activeTool = tool
        if let updated = try? store.updateTabViewState(id: tabId, viewState: state) {
            tabItems[tabId] = updated
        }
    }

    /// Enters, re-syncs or leaves detection to match `wantsDetection` and the active photo.
    func updateDetectionMode() {
        guard wantsDetection, cropTool == nil, let photoId = activePhotoId, let graph else {
            exitDetection()
            return
        }
        if let detectionTool {
            detectionTool.sync(photoId: photoId, graph: graph)
            return
        }
        canvas.showsBefore = false
        let editImages = store.editImages
        let tool = DetectionToolController(store: store, canvas: canvas, overlay: detectionOverlay, photoId: photoId, graph: graph) { id in
            editImages.cachedProxy(photoId: id)
        }
        tool.onChange = { [weak self] in self?.updateDetectionBar(animated: true) }
        tool.onPreviewChange = { [weak self] in self?.refreshCanvasContent() }
        tool.onApplied = { [weak self] graph, _ in self?.applyToolGraph(graph, committed: true) }
        tool.onError = { [weak self] error in self?.presentToolError(error) }
        detectionTool = tool
        detectionOverlay.alpha = isChromeHidden ? 0 : 1
        updateDetectionBar(animated: false)
        detectionBar.isHidden = false
        detectionBar.isUserInteractionEnabled = !isChromeHidden
        let show = { self.detectionBar.alpha = self.isChromeHidden ? 0 : 1 }
        if UIAccessibility.isReduceMotionEnabled {
            show()
        } else {
            detectionBar.transform = CGAffineTransform(translationX: 0, y: 12)
            UIView.animate(withDuration: 0.22, delay: 0, usingSpringWithDamping: 0.9, initialSpringVelocity: 0) {
                show()
                self.detectionBar.transform = .identity
            }
        }
        updateBeforeState()
        updateFitInsets()
        UIAccessibility.post(notification: .layoutChanged, argument: detectionBar)
    }

    /// Leaves detection: outlines and bar go, the canvas drops the blur preview. The selection
    /// stays in `photo-core` for when detection is reopened on this photo.
    func exitDetection() {
        guard let detectionTool else { return }
        detectionTool.finish()
        self.detectionTool = nil
        detectionBar.isUserInteractionEnabled = false
        UIView.animate(withDuration: UIAccessibility.isReduceMotionEnabled ? 0 : 0.18) {
            self.detectionBar.alpha = 0
        } completion: { _ in
            if self.detectionTool == nil { self.detectionBar.isHidden = true }
        }
        refreshCanvasContent()
        updateBeforeState()
        updateFitInsets()
    }

    /// Leave the applied regions visible and ready for manual corrections.
    private func applyDetectedBlur() {
        guard detectionTool?.applyBlur() != nil else { return }
        setDrawBlurArmed(true)
    }

    private func wireDetectionBar() {
        detectionBar.onSelectAll = { [weak self] kind in self?.detectionTool?.selectAll(kind) }
        detectionBar.onClear = { [weak self] in self?.detectionTool?.clearSelection() }
        detectionBar.onBorderRadius = { [weak self] value in self?.detectionTool?.setBorderRadius(value) }
        detectionBar.onIntensity = { [weak self] value in self?.detectionTool?.setIntensity(value) }
        detectionBar.onApply = { [weak self] in self?.applyDetectedBlur() }
        detectionBar.onRescan = { [weak self] in self?.detectionTool?.detect(force: true) }
        detectionBar.onDone = { [weak self] in self?.setDetecting(false) }
    }

    private func updateDetectionBar(animated: Bool) {
        guard let detectionTool else { return }
        var state = DetectionBarView.State()
        switch detectionTool.phase {
        case .detecting: state.isDetecting = true
        case .ready: break
        case .failed(let message): state.failure = message
        }
        state.faces = detectionTool.faceCount
        state.plates = detectionTool.plateCount
        state.selected = detectionTool.selectedCount
        state.borderRadius = detectionTool.borderRadius
        state.intensity = detectionTool.intensity
        detectionBar.apply(state, animated: animated)
    }
}

// MARK: - UIGestureRecognizerDelegate

extension EditWorkspaceViewController: UIGestureRecognizerDelegate {
    /// The strip's swipes work alongside its scrolling thumbnails and the photo's own gestures.
    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        [filmstripSwipeUp, canvasSwipeDown, canvasSwipeUp].contains(gestureRecognizer)
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard gestureRecognizer === canvasSwipeDown || gestureRecognizer === canvasSwipeUp else { return true }
        // Only while browsing the photo at Fit: zoomed in, a swipe pans; tools own their touches.
        return isCompact && !isChromeHidden && canvas.isAtFitZoom && toolSheet == nil
            && cropTool == nil && detectionTool == nil && !isSelectingBlur && !canvas.isShowingBefore
    }
}
