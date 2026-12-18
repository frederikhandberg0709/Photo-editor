import PhotosUI
import UIKit
import UniformTypeIdentifiers

/// Import screen (docs/DESIGN.md §6.2).
///
/// - Source strip: Photos Library (`PHPickerViewController`), Card / Drive / Folder and individual
///   Files (`UIDocumentPickerViewController`), plus remembered memory cards, USB-C drives and
///   folders (security-scoped bookmarks via `BookmarkManager`).
/// - Multi-select grid with `RAW` / `JPG` pills, tap / swipe / two-finger multi-select, focused
///   high-res preview pane on iPad and long-press peek on iPhone.
/// - Floating Liquid Glass **Import Selected (N)** button; the copy-import then runs in the
///   background through `ImportCoordinator` (it keeps running if this screen is dismissed).
final class ImportViewController: UIViewController {
    /// Thumbnail long edge in pixels (shared by grid cells, preview placeholder, and peek).
    static let thumbnailPixelSize: CGFloat = 360

    private enum Source {
        case folder(locationId: UUID?, url: URL, name: String)
        case files([URL])

        var title: String {
            switch self {
            case .folder(_, _, let name): return name
            case .files(let urls): return urls.count == 1 ? urls[0].lastPathComponent : "\(urls.count) Files"
            }
        }
    }

    private let store: PhotoStore
    private let projectId: String
    private let projectName: String

    // Source & candidates
    private var source: Source?
    private var sourceAccess: [SecurityScopedAccess] = []
    private var candidatesByPath: [String: ImportCandidateDto] = [:]
    private var orderedPaths: [String] = []
    private var flatIndexByPath: [String: Int] = [:]
    private var selectedPaths = Set<String>()
    private var focusedPath: String?
    private var scanTask: Task<Void, Never>?
    private var lastScanReport: ImportScanReportDto?

    // Import state
    private var activeJobId: UInt64?
    private var isStagingPhotos = false
    private var messageResetWork: DispatchWorkItem?

    // Views
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<String, String>!
    private var swipeSelection: SwipeSelectionController?
    private let sourceStrip = UIScrollView()
    private let sourceStack = UIStackView()
    private let previewPane = ImportPreviewPane()
    private let importButton = Glass.makeButton(title: "Import Selected", systemImage: "square.and.arrow.down", prominent: true)
    private let statusCapsule = StatusCapsuleView()
    private var paneConstraints: [NSLayoutConstraint] = []
    private var noPaneConstraints: [NSLayoutConstraint] = []
    private var isShowingPane = false
    private var chipLocations: [ObjectIdentifier: UUID] = [:]
    private var pendingPicker: PickerKind?

    init(store: PhotoStore, projectId: String, projectName: String) {
        self.store = store
        self.projectId = projectId
        self.projectName = projectName
        super.init(nibName: nil, bundle: nil)
        title = "Import"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    deinit {
        scanTask?.cancel()
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.surfaceBase
        configureNavigationItems()
        configureSourceStrip()
        configureCollectionView()
        configurePreviewPane()
        configureBottomBar()
        layoutViews()
        rebuildSourceStrip()
        applyCandidates([], report: nil)

        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(importJobsChanged), name: ImportCoordinator.jobsDidChange, object: nil)
        center.addObserver(self, selector: #selector(importJobFinished(_:)), name: ImportCoordinator.jobDidFinish, object: nil)
        center.addObserver(self, selector: #selector(rebuildSourceStrip), name: BookmarkManager.didChange, object: nil)

        // Resume showing progress for an import still running from an earlier visit.
        if let job = store.imports.activeJob(forProject: projectId) {
            activeJobId = job.id
            importJobsChanged()
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let wantsPane = traitCollection.horizontalSizeClass == .regular && view.bounds.width >= 700
        if wantsPane != isShowingPane {
            isShowingPane = wantsPane
            NSLayoutConstraint.deactivate(wantsPane ? noPaneConstraints : paneConstraints)
            NSLayoutConstraint.activate(wantsPane ? paneConstraints : noPaneConstraints)
            previewPane.isHidden = !wantsPane
            if wantsPane { previewPane.show(focusedPath.flatMap { candidatesByPath[$0] }) }
        }
        // Keep the grid's last row scrollable above the floating Import capsule.
        let bottomInset: CGFloat = 96
        if collectionView.contentInset.bottom != bottomInset {
            collectionView.contentInset.bottom = bottomInset
            collectionView.verticalScrollIndicatorInsets.bottom = bottomInset
        }
    }

    // MARK: - Setup

    private func configureNavigationItems() {
        navigationItem.leftBarButtonItem = UIBarButtonItem(
            systemItem: .done,
            primaryAction: UIAction { [weak self] _ in self?.dismiss(animated: true) }
        )
        let selectMenu = UIMenu(children: [
            UIAction(title: "Select All", image: UIImage(systemName: "checkmark.circle")) { [weak self] _ in self?.select(where: { _ in true }) },
            UIAction(title: "Select All RAW", image: UIImage(systemName: "camera.aperture")) { [weak self] _ in self?.select(where: { $0.format == .raw }) },
            UIAction(title: "Select All JPG", image: UIImage(systemName: "photo")) { [weak self] _ in self?.select(where: { $0.format == .jpeg }) },
            UIAction(title: "Deselect All", image: UIImage(systemName: "circle"), attributes: []) { [weak self] _ in self?.deselectAll() },
        ])
        let selectItem = UIBarButtonItem(title: "Select", image: UIImage(systemName: "checkmark.circle"), menu: selectMenu)
        selectItem.accessibilityLabel = "Selection options"
        navigationItem.rightBarButtonItem = selectItem
    }

    private func configureSourceStrip() {
        sourceStrip.showsHorizontalScrollIndicator = false
        sourceStrip.alwaysBounceHorizontal = true
        sourceStrip.contentInset = UIEdgeInsets(top: 0, left: AppTheme.Spacing.l, bottom: 0, right: AppTheme.Spacing.l)
        sourceStack.axis = .horizontal
        sourceStack.spacing = AppTheme.Spacing.s
        sourceStack.alignment = .center
        sourceStack.translatesAutoresizingMaskIntoConstraints = false
        sourceStrip.addSubview(sourceStack)
        NSLayoutConstraint.activate([
            sourceStack.topAnchor.constraint(equalTo: sourceStrip.contentLayoutGuide.topAnchor),
            sourceStack.bottomAnchor.constraint(equalTo: sourceStrip.contentLayoutGuide.bottomAnchor),
            sourceStack.leadingAnchor.constraint(equalTo: sourceStrip.contentLayoutGuide.leadingAnchor),
            sourceStack.trailingAnchor.constraint(equalTo: sourceStrip.contentLayoutGuide.trailingAnchor),
            sourceStack.heightAnchor.constraint(equalTo: sourceStrip.frameLayoutGuide.heightAnchor),
        ])
    }

    @objc private func rebuildSourceStrip() {
        sourceStack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        chipLocations.removeAll()

        let currentLocationId: UUID? = {
            if case .folder(let id?, _, _) = source { return id }
            return nil
        }()
        let isFilesSource: Bool = {
            if case .files = source { return true }
            return false
        }()

        sourceStack.addArrangedSubview(makeChip(title: "Photos", systemImage: "photo.on.rectangle", selected: false) { [weak self] in
            self?.presentPhotosPicker()
        })
        sourceStack.addArrangedSubview(makeChip(title: "Card / Drive / Folder", systemImage: "externaldrive.badge.plus", selected: false) { [weak self] in
            self?.presentFolderPicker()
        })
        sourceStack.addArrangedSubview(makeChip(title: "Files", systemImage: "doc.on.doc", selected: isFilesSource) { [weak self] in
            self?.presentFilesPicker()
        })

        let recents = store.bookmarks.recentLocations
        if !recents.isEmpty {
            let divider = UIView()
            divider.backgroundColor = AppTheme.borderHairline
            divider.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                divider.widthAnchor.constraint(equalToConstant: 1),
                divider.heightAnchor.constraint(equalToConstant: 24),
            ])
            sourceStack.addArrangedSubview(divider)
        }
        for location in recents {
            let chip = makeChip(title: location.displayName, systemImage: location.kind.systemImage, selected: location.id == currentLocationId) { [weak self] in
                self?.openRemembered(location)
            }
            chip.accessibilityHint = "Recent \(location.kind.title.lowercased())"
            chip.addInteraction(UIContextMenuInteraction(delegate: self))
            chipLocations[ObjectIdentifier(chip)] = location.id
            sourceStack.addArrangedSubview(chip)
            // Dim disconnected cards/drives; resolving bookmarks touches the filesystem, so probe off-main.
            let manager = store.bookmarks
            DispatchQueue.global(qos: .utility).async { [weak chip] in
                let available = manager.isAvailable(location)
                DispatchQueue.main.async { chip?.alpha = available ? 1 : 0.45 }
            }
        }
    }

    private func makeChip(title: String, systemImage: String, selected: Bool, action: @escaping () -> Void) -> UIButton {
        let button = Glass.makeButton(title: title, systemImage: systemImage)
        if var config = button.configuration {
            config.baseForegroundColor = selected ? AppTheme.accentPrimary : AppTheme.textPrimary
            config.contentInsets = NSDirectionalEdgeInsets(top: 9, leading: 14, bottom: 9, trailing: 14)
            config.titleLineBreakMode = .byTruncatingMiddle
            config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
                var attrs = attrs
                attrs.font = UIFont.systemFont(ofSize: 13, weight: selected ? .semibold : .medium)
                return attrs
            }
            button.configuration = config
        }
        button.accessibilityTraits = selected ? [.button, .selected] : .button
        button.widthAnchor.constraint(lessThanOrEqualToConstant: 260).isActive = true
        button.addAction(UIAction { _ in action() }, for: .primaryActionTriggered)
        return button
    }

    private func configureCollectionView() {
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: makeLayout())
        collectionView.backgroundColor = .clear
        collectionView.allowsMultipleSelection = true
        collectionView.alwaysBounceVertical = true
        collectionView.delegate = self
        collectionView.register(ImportCandidateCell.self, forCellWithReuseIdentifier: ImportCandidateCell.reuseIdentifier)
        collectionView.register(ImportSectionHeader.self, forSupplementaryViewOfKind: UICollectionView.elementKindSectionHeader, withReuseIdentifier: ImportSectionHeader.reuseIdentifier)

        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { [weak self] collectionView, indexPath, path in
            let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ImportCandidateCell.reuseIdentifier, for: indexPath) as! ImportCandidateCell
            guard let self, let candidate = self.candidatesByPath[path] else { return cell }
            cell.configure(with: candidate, thumbnailPixelSize: Self.thumbnailPixelSize)
            cell.isPreviewFocused = self.isShowingPane && path == self.focusedPath
            return cell
        }
        dataSource.supplementaryViewProvider = { [weak self] collectionView, kind, indexPath in
            let header = collectionView.dequeueReusableSupplementaryView(ofKind: kind, withReuseIdentifier: ImportSectionHeader.reuseIdentifier, for: indexPath) as! ImportSectionHeader
            guard let self, let sectionId = self.dataSource.sectionIdentifier(for: indexPath.section) else { return header }
            let paths = self.dataSource.snapshot().itemIdentifiers(inSection: sectionId)
            let title = sectionId.isEmpty ? (self.source?.title ?? "") : sectionId
            let allSelected = !paths.isEmpty && paths.allSatisfy { self.selectedPaths.contains($0) }
            header.configure(title: title, count: paths.count, allSelected: allSelected) { [weak self] in
                guard let self else { return }
                let everySelected = paths.allSatisfy { self.selectedPaths.contains($0) }
                self.setSelection(Set(paths), selected: !everySelected)
            }
            return header
        }

        swipeSelection = SwipeSelectionController(collectionView: collectionView, hooks: .init(
            index: { [weak self] indexPath in
                guard let self, let path = self.dataSource.itemIdentifier(for: indexPath) else { return nil }
                return self.flatIndexByPath[path]
            },
            indexPath: { [weak self] index in
                guard let self, self.orderedPaths.indices.contains(index) else { return nil }
                return self.dataSource.indexPath(for: self.orderedPaths[index])
            },
            isSelected: { [weak self] index in
                guard let self, self.orderedPaths.indices.contains(index) else { return false }
                return self.selectedPaths.contains(self.orderedPaths[index])
            },
            setSelected: { [weak self] index, selected in
                guard let self, self.orderedPaths.indices.contains(index) else { return }
                self.setSelection([self.orderedPaths[index]], selected: selected, refreshHeaders: false)
            },
            didFinish: { [weak self] in self?.refreshSectionHeaders() }
        ))
    }

    private func makeLayout() -> UICollectionViewCompositionalLayout {
        UICollectionViewCompositionalLayout { [weak self] _, environment in
            let width = environment.container.effectiveContentSize.width
            let inset = AppTheme.Spacing.l
            let spacing = AppTheme.Spacing.s
            let target: CGFloat = environment.traitCollection.horizontalSizeClass == .regular ? 140 : 104
            let usable = width - inset * 2
            let columns = max(3, Int((usable + spacing) / (target + spacing)))
            let itemWidth = (usable - spacing * CGFloat(columns - 1)) / CGFloat(columns)
            let nameHeight = ceil(AppTheme.Font.readout.lineHeight) + 6
            let height = itemWidth + nameHeight

            let item = NSCollectionLayoutItem(layoutSize: NSCollectionLayoutSize(widthDimension: .absolute(itemWidth), heightDimension: .absolute(height)))
            let group = NSCollectionLayoutGroup.horizontal(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .absolute(height)),
                repeatingSubitem: item,
                count: columns
            )
            group.interItemSpacing = .fixed(spacing)
            let section = NSCollectionLayoutSection(group: group)
            section.interGroupSpacing = AppTheme.Spacing.m
            section.contentInsets = NSDirectionalEdgeInsets(top: AppTheme.Spacing.xs, leading: inset, bottom: AppTheme.Spacing.xl, trailing: inset)
            if self?.source != nil {
                let header = NSCollectionLayoutBoundarySupplementaryItem(
                    layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(40)),
                    elementKind: UICollectionView.elementKindSectionHeader,
                    alignment: .top
                )
                header.pinToVisibleBounds = true
                section.boundarySupplementaryItems = [header]
            }
            return section
        }
    }

    private func configurePreviewPane() {
        previewPane.isHidden = true
    }

    private func configureBottomBar() {
        importButton.addAction(UIAction { [weak self] _ in self?.importSelected() }, for: .primaryActionTriggered)
        statusCapsule.onCancel = { [weak self] in
            guard let self, let jobId = self.activeJobId else { return }
            self.store.imports.cancel(jobId: jobId)
        }
    }

    private func layoutViews() {
        let stripContainer = Glass.makeContainer(spacing: AppTheme.Spacing.s)
        [stripContainer, collectionView, previewPane, importButton, statusCapsule].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview($0)
        }
        sourceStrip.translatesAutoresizingMaskIntoConstraints = false
        stripContainer.contentView.addSubview(sourceStrip)

        let safe = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            stripContainer.topAnchor.constraint(equalTo: safe.topAnchor, constant: AppTheme.Spacing.xs),
            stripContainer.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            stripContainer.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stripContainer.heightAnchor.constraint(equalToConstant: 56),
            sourceStrip.topAnchor.constraint(equalTo: stripContainer.contentView.topAnchor),
            sourceStrip.bottomAnchor.constraint(equalTo: stripContainer.contentView.bottomAnchor),
            sourceStrip.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            sourceStrip.trailingAnchor.constraint(equalTo: safe.trailingAnchor),

            collectionView.topAnchor.constraint(equalTo: stripContainer.bottomAnchor),
            collectionView.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            collectionView.bottomAnchor.constraint(equalTo: view.bottomAnchor),

            previewPane.topAnchor.constraint(equalTo: stripContainer.bottomAnchor, constant: AppTheme.Spacing.s),
            previewPane.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -AppTheme.Spacing.m),
            previewPane.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.m),
            previewPane.widthAnchor.constraint(equalTo: view.widthAnchor, multiplier: 0.36).withPriority(.defaultHigh),
            previewPane.widthAnchor.constraint(greaterThanOrEqualToConstant: 300),
            previewPane.widthAnchor.constraint(lessThanOrEqualToConstant: 460),

            importButton.centerXAnchor.constraint(equalTo: collectionView.centerXAnchor),
            importButton.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.l),
            importButton.heightAnchor.constraint(greaterThanOrEqualToConstant: 50),

            statusCapsule.centerXAnchor.constraint(equalTo: collectionView.centerXAnchor),
            statusCapsule.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.leadingAnchor.constraint(greaterThanOrEqualTo: collectionView.leadingAnchor, constant: AppTheme.Spacing.l),
            statusCapsule.trailingAnchor.constraint(lessThanOrEqualTo: collectionView.trailingAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.widthAnchor.constraint(lessThanOrEqualToConstant: 460),
        ])
        noPaneConstraints = [collectionView.trailingAnchor.constraint(equalTo: safe.trailingAnchor)]
        paneConstraints = [collectionView.trailingAnchor.constraint(equalTo: previewPane.leadingAnchor, constant: -AppTheme.Spacing.xs)]
        NSLayoutConstraint.activate(noPaneConstraints)
    }

    // MARK: - Sources

    private func presentPhotosPicker() {
        var configuration = PHPickerConfiguration(photoLibrary: .shared())
        configuration.filter = .images
        configuration.selectionLimit = 0
        configuration.selection = .ordered
        // Keep originals (RAW/ProRAW stay RAW); PhotoLibraryStager transcodes HEIC → JPEG itself.
        configuration.preferredAssetRepresentationMode = .current
        let picker = PHPickerViewController(configuration: configuration)
        picker.delegate = self
        present(picker, animated: true)
    }

    private func presentFolderPicker() {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder], asCopy: false)
        picker.allowsMultipleSelection = false
        picker.delegate = self
        pendingPicker = .folder
        present(picker, animated: true)
    }

    private func presentFilesPicker() {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.rawImage, .jpeg], asCopy: false)
        picker.allowsMultipleSelection = true
        picker.delegate = self
        pendingPicker = .files
        present(picker, animated: true)
    }

    private enum PickerKind {
        case folder
        case files
    }

    private func openRemembered(_ location: BookmarkManager.Location) {
        do {
            let url = try store.bookmarks.resolve(location.id)
            openFolder(url, locationId: location.id, name: location.displayName)
        } catch {
            presentError(error, title: "Location unavailable")
        }
    }

    private func openFolder(_ url: URL, locationId: UUID?, name: String) {
        let access = store.bookmarks.beginAccess(to: url)
        var locationId = locationId
        var name = name
        if locationId == nil, let remembered = try? store.bookmarks.remember(folder: url) {
            locationId = remembered.id
            name = remembered.displayName
        }
        setSource(.folder(locationId: locationId, url: url, name: name), access: [access])
        startScan { store in try await store.scanImportFolder(url) }
    }

    private func openFiles(_ urls: [URL]) {
        let access = urls.map { store.bookmarks.beginAccess(to: $0) }
        setSource(.files(urls), access: access)
        startScan(selectAll: true) { store in try await store.classifyImportFiles(urls) }
    }

    private func setSource(_ newSource: Source, access: [SecurityScopedAccess]) {
        scanTask?.cancel()
        sourceAccess.forEach { $0.end() }
        sourceAccess = access
        source = newSource
        focusedPath = nil
        previewPane.show(nil)
        rebuildSourceStrip()
        collectionView.setCollectionViewLayout(makeLayout(), animated: false)
    }

    private func startScan(selectAll: Bool = false, _ scan: @escaping (PhotoStore) async throws -> ImportScanReportDto) {
        applyCandidates([], report: nil)
        let spinner = UIActivityIndicatorView(style: .large)
        spinner.color = AppTheme.textSecondary
        spinner.startAnimating()
        collectionView.backgroundView = spinner
        scanTask = Task { [weak self] in
            guard let self else { return }
            do {
                let report = try await scan(self.store)
                guard !Task.isCancelled else { return }
                self.applyCandidates(report.candidates, report: report)
                if selectAll { self.select(where: { _ in true }) }
            } catch {
                guard !Task.isCancelled else { return }
                self.applyCandidates([], report: nil)
                self.presentError(error, title: "Couldn’t read this location")
            }
        }
    }

    // MARK: - Candidates & selection

    private func applyCandidates(_ candidates: [ImportCandidateDto], report: ImportScanReportDto?) {
        lastScanReport = report
        candidatesByPath = Dictionary(candidates.map { ($0.path, $0) }, uniquingKeysWith: { first, _ in first })
        orderedPaths = candidates.map(\.path)
        flatIndexByPath = Dictionary(orderedPaths.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        selectedPaths = selectedPaths.filter { candidatesByPath[$0] != nil }

        var snapshot = NSDiffableDataSourceSnapshot<String, String>()
        var seen = Set<String>()
        for candidate in candidates where seen.insert(candidate.path).inserted {
            if snapshot.indexOfSection(candidate.relativeDir) == nil {
                snapshot.appendSections([candidate.relativeDir])
            }
            snapshot.appendItems([candidate.path], toSection: candidate.relativeDir)
        }
        dataSource.apply(snapshot, animatingDifferences: false)
        syncCollectionSelection()
        updateBackground()
        updateBottomBar()
    }

    private func updateBackground() {
        guard orderedPaths.isEmpty else {
            collectionView.backgroundView = nil
            updateTitle()
            return
        }
        if source == nil {
            collectionView.backgroundView = EmptyStateView(
                systemImage: "sdcard",
                title: "Choose a source",
                message: "Connect a USB-C card reader or drive and choose Card / Drive / Folder, pick individual Files, or choose from Photos. Photos are copied into “\(projectName)” — originals are never modified."
            )
        } else if let report = lastScanReport {
            var message = "This location has no RAW or JPEG photos."
            if report.skippedUnsupported > 0 {
                message += " \(report.skippedUnsupported) unsupported \(report.skippedUnsupported == 1 ? "file was" : "files were") skipped."
            }
            collectionView.backgroundView = EmptyStateView(systemImage: "photo.badge.exclamationmark", title: "No photos found", message: message)
        }
        updateTitle()
    }

    private func updateTitle() {
        guard let report = lastScanReport, !orderedPaths.isEmpty else {
            navigationItem.title = "Import"
            return
        }
        var parts = ["\(orderedPaths.count) photos"]
        if report.rawCount > 0 { parts.append("\(report.rawCount) RAW") }
        if report.jpegCount > 0 { parts.append("\(report.jpegCount) JPG") }
        navigationItem.title = parts.joined(separator: " · ")
    }

    private func select(where predicate: (ImportCandidateDto) -> Bool) {
        let matches = Set(orderedPaths.filter { candidatesByPath[$0].map(predicate) ?? false })
        selectedPaths = matches
        syncCollectionSelection()
        refreshSectionHeaders()
        updateBottomBar()
    }

    private func deselectAll() {
        selectedPaths.removeAll()
        syncCollectionSelection()
        refreshSectionHeaders()
        updateBottomBar()
    }

    private func setSelection(_ paths: Set<String>, selected: Bool, refreshHeaders: Bool = true) {
        if selected {
            selectedPaths.formUnion(paths)
        } else {
            selectedPaths.subtract(paths)
        }
        for path in paths {
            guard let indexPath = dataSource.indexPath(for: path) else { continue }
            if selected {
                collectionView.selectItem(at: indexPath, animated: false, scrollPosition: [])
            } else {
                collectionView.deselectItem(at: indexPath, animated: false)
            }
        }
        if refreshHeaders { refreshSectionHeaders() }
        updateBottomBar()
    }

    private func syncCollectionSelection() {
        let current = Set((collectionView.indexPathsForSelectedItems ?? []).compactMap { dataSource.itemIdentifier(for: $0) })
        for path in current.subtracting(selectedPaths) {
            if let indexPath = dataSource.indexPath(for: path) { collectionView.deselectItem(at: indexPath, animated: false) }
        }
        for path in selectedPaths.subtracting(current) {
            if let indexPath = dataSource.indexPath(for: path) { collectionView.selectItem(at: indexPath, animated: false, scrollPosition: []) }
        }
    }

    private func refreshSectionHeaders() {
        let snapshot = dataSource.snapshot()
        guard !snapshot.sectionIdentifiers.isEmpty else { return }
        for indexPath in collectionView.indexPathsForVisibleSupplementaryElements(ofKind: UICollectionView.elementKindSectionHeader) {
            guard let header = collectionView.supplementaryView(forElementKind: UICollectionView.elementKindSectionHeader, at: indexPath) as? ImportSectionHeader,
                  let sectionId = dataSource.sectionIdentifier(for: indexPath.section)
            else { continue }
            let paths = snapshot.itemIdentifiers(inSection: sectionId)
            header.setAllSelected(!paths.isEmpty && paths.allSatisfy { selectedPaths.contains($0) })
        }
    }

    private func focus(path: String) {
        let previous = focusedPath
        focusedPath = path
        guard isShowingPane else { return }
        previewPane.show(candidatesByPath[path])
        for item in [previous, path].compactMap({ $0 }) {
            if let indexPath = dataSource.indexPath(for: item), let cell = collectionView.cellForItem(at: indexPath) as? ImportCandidateCell {
                cell.isPreviewFocused = item == path
            }
        }
    }

    // MARK: - Bottom bar & import

    private func updateBottomBar() {
        let busy = activeJobId != nil || isStagingPhotos || statusCapsule.state != .hidden
        let count = selectedPaths.count
        importButton.isHidden = busy || source == nil || orderedPaths.isEmpty
        importButton.isEnabled = count > 0
        importButton.configuration?.title = count > 0 ? "Import Selected (\(count.formatted()))" : "Import Selected"
        importButton.accessibilityLabel = importButton.configuration?.title
    }

    private func importSelected() {
        let paths = orderedPaths.filter { selectedPaths.contains($0) }
        guard !paths.isEmpty, let source else { return }
        // Fresh access grants owned by the background job (released when it finishes).
        let access: [SecurityScopedAccess]
        switch source {
        case .folder(_, let url, _):
            access = [store.bookmarks.beginAccess(to: url)]
        case .files(let urls):
            let selected = Set(paths)
            access = urls.filter { selected.contains($0.path) }.map { store.bookmarks.beginAccess(to: $0) }
        }
        do {
            let job = try store.imports.startImport(paths: paths, access: access)
            activeJobId = job.id
            deselectAll()
            importJobsChanged()
        } catch {
            access.forEach { $0.end() }
            presentError(error, title: "Couldn’t start import")
        }
    }

    @objc private func importJobsChanged() {
        guard let jobId = activeJobId, let job = store.imports.jobs[jobId], !job.isFinished else { return }
        messageResetWork?.cancel()
        statusCapsule.apply(.progress(job.progressText, fraction: job.fraction, cancellable: true))
        updateBottomBar()
    }

    @objc private func importJobFinished(_ notification: Notification) {
        guard let job = notification.userInfo?[ImportCoordinator.jobUserInfoKey] as? ImportCoordinator.Job,
              job.id == activeJobId
        else { return }
        activeJobId = nil
        showMessage(job.resultText, isError: job.failed > 0)
        if job.failed > 0 {
            UINotificationFeedbackGenerator().notificationOccurred(.warning)
        } else {
            UINotificationFeedbackGenerator().notificationOccurred(.success)
        }
    }

    private func showMessage(_ text: String, isError: Bool) {
        statusCapsule.apply(.message(text, isError: isError))
        updateBottomBar()
        messageResetWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            self?.statusCapsule.apply(.hidden)
            self?.updateBottomBar()
        }
        messageResetWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 4, execute: work)
    }

    private func importFromPhotos(_ results: [PHPickerResult]) {
        guard !results.isEmpty else { return }
        isStagingPhotos = true
        messageResetWork?.cancel()
        statusCapsule.apply(.progress("Preparing \(results.count) from Photos…", fraction: 0, cancellable: false))
        updateBottomBar()
        let stager = PhotoLibraryStager()
        Task { [weak self] in
            let staged = await stager.stage(results) { done, total in
                self?.statusCapsule.apply(.progress("Preparing \(done) of \(total) from Photos…", fraction: Float(done) / Float(max(total, 1)), cancellable: false))
            }
            guard let self else {
                try? FileManager.default.removeItem(at: staged.stagingDirectory)
                return
            }
            self.isStagingPhotos = false
            guard !staged.files.isEmpty else {
                try? FileManager.default.removeItem(at: staged.stagingDirectory)
                self.statusCapsule.apply(.hidden)
                self.showMessage("Couldn’t read the selected photos", isError: true)
                return
            }
            do {
                let job = try self.store.imports.startImport(paths: staged.files.map(\.path), cleanupURLs: [staged.stagingDirectory])
                self.activeJobId = job.id
                self.importJobsChanged()
            } catch {
                try? FileManager.default.removeItem(at: staged.stagingDirectory)
                self.statusCapsule.apply(.hidden)
                self.updateBottomBar()
                self.presentError(error, title: "Couldn’t start import")
            }
        }
    }
}

// MARK: - UICollectionViewDelegate

extension ImportViewController: UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        guard let path = dataSource.itemIdentifier(for: indexPath) else { return }
        selectedPaths.insert(path)
        focus(path: path)
        refreshSectionHeaders()
        updateBottomBar()
    }

    func collectionView(_ collectionView: UICollectionView, didDeselectItemAt indexPath: IndexPath) {
        guard let path = dataSource.itemIdentifier(for: indexPath) else { return }
        selectedPaths.remove(path)
        focus(path: path)
        refreshSectionHeaders()
        updateBottomBar()
    }

    // Two-finger pan multi-select (system interaction) in addition to one-finger swipe selection.
    func collectionView(_ collectionView: UICollectionView, shouldBeginMultipleSelectionInteractionAt indexPath: IndexPath) -> Bool {
        true
    }

    func collectionView(_ collectionView: UICollectionView, didBeginMultipleSelectionInteractionAt indexPath: IndexPath) {}

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard indexPaths.count == 1, let indexPath = indexPaths.first,
              let path = dataSource.itemIdentifier(for: indexPath),
              let candidate = candidatesByPath[path]
        else { return nil }
        let isSelected = selectedPaths.contains(path)
        // iPhone long-press peek: large preview (iPad uses the focused preview pane instead).
        let showsPeek = !isShowingPane
        return UIContextMenuConfiguration(
            identifier: path as NSString,
            previewProvider: showsPeek ? { ImportPeekViewController(candidate: candidate) } : nil
        ) { [weak self] _ in
            guard let self else { return nil }
            let toggle = UIAction(
                title: isSelected ? "Deselect" : "Select",
                image: UIImage(systemName: isSelected ? "circle" : "checkmark.circle")
            ) { [weak self] _ in
                self?.setSelection([path], selected: !isSelected)
            }
            let folderPaths = Set(self.orderedPaths.filter { self.candidatesByPath[$0]?.relativeDir == candidate.relativeDir })
            let selectFolder = UIAction(title: "Select All in Folder", image: UIImage(systemName: "checkmark.circle.badge.plus")) { [weak self] _ in
                self?.setSelection(folderPaths, selected: true)
            }
            let info = UIAction(title: ImportCandidateFormatting.detail(for: candidate), attributes: .disabled) { _ in }
            return UIMenu(title: candidate.fileName, children: [toggle, selectFolder, UIMenu(options: .displayInline, children: [info])])
        }
    }
}

// MARK: - Pickers

extension ImportViewController: PHPickerViewControllerDelegate, UIDocumentPickerDelegate {
    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        importFromPhotos(results)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        let kind = pendingPicker
        pendingPicker = nil
        guard !urls.isEmpty else { return }
        if kind == .folder, let folder = urls.first {
            openFolder(folder, locationId: nil, name: folder.lastPathComponent)
        } else {
            openFiles(urls)
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        pendingPicker = nil
    }
}

// MARK: - Recent location context menu (Forget)

extension ImportViewController: UIContextMenuInteractionDelegate {
    func contextMenuInteraction(_ interaction: UIContextMenuInteraction, configurationForMenuAtLocation location: CGPoint) -> UIContextMenuConfiguration? {
        guard let chip = interaction.view,
              let locationId = chipLocations[ObjectIdentifier(chip)],
              let remembered = store.bookmarks.recentLocations.first(where: { $0.id == locationId })
        else { return nil }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { [weak self] _ in
            UIMenu(title: remembered.displayName, children: [
                UIAction(title: "Forget Location", image: UIImage(systemName: "minus.circle"), attributes: .destructive) { [weak self] _ in
                    self?.store.bookmarks.forget(remembered.id)
                },
            ])
        }
    }
}

/// Folder section header with count and per-folder Select All / Deselect toggle.
final class ImportSectionHeader: UICollectionReusableView {
    static let reuseIdentifier = "ImportSectionHeader"

    private let surface = Glass.makeSurface(style: .regular, cornerRadius: 16)
    private let titleLabel = UILabel()
    private let toggleButton = UIButton(type: .system)
    private var onToggle: (() -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        titleLabel.adjustsFontForContentSizeCategory = true
        titleLabel.lineBreakMode = .byTruncatingHead
        var config = UIButton.Configuration.plain()
        config.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: 8, bottom: 4, trailing: 8)
        config.baseForegroundColor = AppTheme.accentPrimary
        toggleButton.configuration = config
        toggleButton.addAction(UIAction { [weak self] _ in self?.onToggle?() }, for: .primaryActionTriggered)
        toggleButton.setContentHuggingPriority(.required, for: .horizontal)
        toggleButton.setContentCompressionResistancePriority(.required, for: .horizontal)

        let row = UIStackView(arrangedSubviews: [titleLabel, toggleButton])
        row.alignment = .center
        row.spacing = AppTheme.Spacing.s
        row.translatesAutoresizingMaskIntoConstraints = false
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)
        surface.contentView.addSubview(row)
        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor),
            row.topAnchor.constraint(equalTo: surface.contentView.topAnchor, constant: 2),
            row.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor, constant: -2),
            row.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: AppTheme.Spacing.m),
            row.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -AppTheme.Spacing.xs),
            row.heightAnchor.constraint(greaterThanOrEqualToConstant: 28),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func configure(title: String, count: Int, allSelected: Bool, onToggle: @escaping () -> Void) {
        let text = NSMutableAttributedString(attributedString: AppTheme.microText(title, color: AppTheme.textSecondary))
        text.append(NSAttributedString(string: "  \(count.formatted())", attributes: [
            .font: AppTheme.Font.readout,
            .foregroundColor: AppTheme.textMuted,
        ]))
        titleLabel.attributedText = text
        self.onToggle = onToggle
        setAllSelected(allSelected)
    }

    func setAllSelected(_ allSelected: Bool) {
        toggleButton.configuration?.attributedTitle = AttributedString(
            allSelected ? "Deselect" : "Select All",
            attributes: AttributeContainer([.font: AppTheme.Font.control])
        )
    }
}

extension NSLayoutConstraint {
    func withPriority(_ priority: UILayoutPriority) -> NSLayoutConstraint {
        self.priority = priority
        return self
    }
}
