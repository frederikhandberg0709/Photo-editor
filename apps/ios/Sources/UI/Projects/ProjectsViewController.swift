import UIKit
import UniformTypeIdentifiers

/// Projects screen (docs/DESIGN.md §6.1): responsive grid of project cards with New Project
/// (prominent) and Open Project actions, plus Rename / Share Project / Delete per card.
final class ProjectsViewController: UIViewController {
    private enum Section { case main }

    private let store: PhotoStore
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, String>!
    private var projects: [String: ProjectSummaryDto] = [:]
    private let statusCapsule = StatusCapsuleView()
    private var emptyState: UIView?
    private var shareTask: Task<Void, Never>?

    init(store: PhotoStore) {
        self.store = store
        super.init(nibName: nil, bundle: nil)
        title = "Projects"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.surfaceBase
        navigationItem.largeTitleDisplayMode = .always
        configureNavigationItems()
        configureCollectionView()
        configureStatusCapsule()

        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(reload), name: PhotoStore.projectsDidChange, object: store)
        center.addObserver(self, selector: #selector(importsChanged), name: ImportCoordinator.jobsDidChange, object: nil)
        center.addObserver(self, selector: #selector(reload), name: UIApplication.willEnterForegroundNotification, object: nil)

        if let error = store.initializationError {
            statusCapsule.apply(.message("Photo engine unavailable: \(error.localizedDescription)", isError: true), animated: false)
        }
        reload()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        reload()
    }

    // MARK: - Setup

    private func configureNavigationItems() {
        let newItem = Glass.prominentBarItem(
            title: "New Project",
            primaryAction: UIAction(title: "New Project") { [weak self] _ in self?.newProject() }
        )
        let openItem = UIBarButtonItem(
            title: "Open Project",
            image: UIImage(systemName: "folder"),
            primaryAction: UIAction(title: "Open Project", image: UIImage(systemName: "folder")) { [weak self] _ in self?.openProjectPackage() }
        )
        openItem.accessibilityLabel = "Open Project"
        navigationItem.rightBarButtonItems = [newItem, openItem]
        navigationItem.backButtonDisplayMode = .minimal
    }

    private func configureCollectionView() {
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: makeLayout())
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.alwaysBounceVertical = true
        collectionView.delegate = self
        collectionView.register(ProjectCardCell.self, forCellWithReuseIdentifier: ProjectCardCell.reuseIdentifier)
        collectionView.register(
            FooterLabelView.self,
            forSupplementaryViewOfKind: UICollectionView.elementKindSectionFooter,
            withReuseIdentifier: FooterLabelView.reuseIdentifier
        )
        view.addSubview(collectionView)

        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { [weak self] collectionView, indexPath, projectId in
            let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ProjectCardCell.reuseIdentifier, for: indexPath) as! ProjectCardCell
            guard let self, let project = self.projects[projectId] else { return cell }
            cell.configure(
                with: project,
                activeImport: self.store.imports.activeJob(forProject: projectId),
                store: self.store,
                menu: self.makeMenu(for: projectId, sourceView: cell)
            )
            return cell
        }
        dataSource.supplementaryViewProvider = { [weak self] collectionView, kind, indexPath in
            let footer = collectionView.dequeueReusableSupplementaryView(ofKind: kind, withReuseIdentifier: FooterLabelView.reuseIdentifier, for: indexPath) as! FooterLabelView
            if let self {
                let summary = self.store.workspaceSummary()
                footer.label.text = "photo-core v\(summary?.coreVersion ?? self.store.coreVersion)  ·  schema v\(summary?.schemaVersion ?? 0)"
            }
            return footer
        }
    }

    private func makeLayout() -> UICollectionViewCompositionalLayout {
        UICollectionViewCompositionalLayout { _, environment in
            let width = environment.container.effectiveContentSize.width
            let inset: CGFloat = width > 600 ? AppTheme.Spacing.xxl : AppTheme.Spacing.l
            let spacing: CGFloat = AppTheme.Spacing.l
            let usable = width - inset * 2
            let columns = max(1, Int((usable + spacing) / (300 + spacing)))
            let cardWidth = (usable - spacing * CGFloat(columns - 1)) / CGFloat(columns)
            // 16:10 cover + text block.
            let height = cardWidth * 10 / 16 + 92

            let item = NSCollectionLayoutItem(layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1.0 / CGFloat(columns)), heightDimension: .estimated(height)))
            let group = NSCollectionLayoutGroup.horizontal(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(height)),
                repeatingSubitem: item,
                count: columns
            )
            group.interItemSpacing = .fixed(spacing)
            let section = NSCollectionLayoutSection(group: group)
            section.interGroupSpacing = spacing
            section.contentInsets = NSDirectionalEdgeInsets(top: AppTheme.Spacing.s, leading: inset, bottom: 96, trailing: inset)
            let footer = NSCollectionLayoutBoundarySupplementaryItem(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(32)),
                elementKind: UICollectionView.elementKindSectionFooter,
                alignment: .bottom
            )
            section.boundarySupplementaryItems = [footer]
            return section
        }
    }

    private func configureStatusCapsule() {
        statusCapsule.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(statusCapsule)
        NSLayoutConstraint.activate([
            statusCapsule.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statusCapsule.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.leadingAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.leadingAnchor, constant: AppTheme.Spacing.l),
            statusCapsule.trailingAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -AppTheme.Spacing.l),
            statusCapsule.widthAnchor.constraint(lessThanOrEqualToConstant: 460),
        ])
    }

    // MARK: - Data

    @objc private func reload() {
        let list = (try? store.listProjects()) ?? []
        let sorted = list.sorted { $0.lastEditedUnixSecs > $1.lastEditedUnixSecs }
        let previous = projects
        projects = Dictionary(uniqueKeysWithValues: sorted.map { ($0.id, $0) })

        var snapshot = NSDiffableDataSourceSnapshot<Section, String>()
        snapshot.appendSections([.main])
        snapshot.appendItems(sorted.map(\.id))
        let changed = sorted.filter { previous[$0.id] != nil && previous[$0.id] != $0 }.map(\.id)
        snapshot.reconfigureItems(changed)
        dataSource.apply(snapshot, animatingDifferences: !previous.isEmpty)
        updateEmptyState(isEmpty: sorted.isEmpty)
    }

    @objc private func importsChanged() {
        var snapshot = dataSource.snapshot()
        let ids = snapshot.itemIdentifiers
        guard !ids.isEmpty else { return }
        snapshot.reconfigureItems(ids)
        dataSource.apply(snapshot, animatingDifferences: false)
    }

    private func updateEmptyState(isEmpty: Bool) {
        if isEmpty, emptyState == nil {
            let button = Glass.makeButton(title: "New Project", systemImage: "plus", prominent: true)
            button.addAction(UIAction { [weak self] _ in self?.newProject() }, for: .primaryActionTriggered)
            let empty = EmptyStateView(
                systemImage: "photo.stack",
                title: "No projects yet",
                message: "Create a project for each assignment, then import photos from a memory card, USB-C drive, Files, or your Photos library.",
                action: button
            )
            collectionView.backgroundView = empty
            emptyState = empty
        } else if !isEmpty, emptyState != nil {
            collectionView.backgroundView = nil
            emptyState = nil
        }
    }

    // MARK: - Actions

    private func newProject() {
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .none
        presentNameAlert(title: "New Project", initialText: "Assignment – \(formatter.string(from: Date()))", actionTitle: "Create") { [weak self] name in
            guard let self else { return }
            do {
                let project = try self.store.createProject(name: name.isEmpty ? "Untitled Project" : name)
                self.open(projectId: project.id)
            } catch {
                self.presentError(error, title: "Couldn’t create project")
            }
        }
    }

    private func open(projectId: String) {
        do {
            let project = try store.openProject(id: projectId)
            navigationController?.pushViewController(ProjectViewController(store: store, project: project), animated: true)
        } catch {
            presentError(error, title: "Couldn’t open project")
        }
    }

    private func openProjectPackage() {
        var types: [UTType] = [.zip, .folder]
        if let projectType = UTType("org.photoeditor.project") { types.insert(projectType, at: 0) }
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: false)
        picker.allowsMultipleSelection = false
        picker.delegate = self
        present(picker, animated: true)
    }

    private func importPackage(at url: URL) {
        let access = store.bookmarks.beginAccess(to: url)
        statusCapsule.apply(.activity("Opening “\(url.deletingPathExtension().deletingPathExtension().lastPathComponent)”…"))
        Task { [weak self] in
            guard let self else { return }
            defer { access.end() }
            do {
                let project = try await self.store.importProjectPackage(at: url)
                self.statusCapsule.apply(.hidden)
                self.reload()
                self.open(projectId: project.id)
            } catch {
                self.statusCapsule.apply(.hidden)
                self.presentError(error, title: "Couldn’t open project package")
            }
        }
    }

    private func makeMenu(for projectId: String, sourceView: UIView) -> UIMenu {
        let rename = UIAction(title: "Rename", image: UIImage(systemName: "pencil")) { [weak self] _ in
            self?.rename(projectId: projectId)
        }
        let share = UIAction(title: "Share Project", image: UIImage(systemName: "square.and.arrow.up")) { [weak self, weak sourceView] _ in
            self?.share(projectId: projectId, sourceView: sourceView)
        }
        let delete = UIAction(title: "Delete", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in
            self?.confirmDelete(projectId: projectId)
        }
        return UIMenu(children: [
            UIMenu(options: .displayInline, children: [rename, share]),
            delete,
        ])
    }

    private func rename(projectId: String) {
        guard let project = projects[projectId] else { return }
        presentNameAlert(title: "Rename Project", initialText: project.name, actionTitle: "Rename") { [weak self] name in
            guard let self, !name.isEmpty, name != project.name else { return }
            do {
                try self.store.renameProject(id: projectId, to: name)
            } catch {
                self.presentError(error, title: "Couldn’t rename project")
            }
        }
    }

    private func share(projectId: String, sourceView: UIView?) {
        guard let project = projects[projectId], shareTask == nil else { return }
        statusCapsule.apply(.activity("Packaging “\(project.name)”…"))
        shareTask = Task { [weak self] in
            guard let self else { return }
            defer { self.shareTask = nil }
            do {
                let url = try await self.store.exportProjectPackage(id: projectId, name: project.name)
                self.statusCapsule.apply(.hidden)
                let activity = UIActivityViewController(activityItems: [url], applicationActivities: nil)
                activity.completionWithItemsHandler = { _, _, _, _ in
                    try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
                }
                if let popover = activity.popoverPresentationController {
                    popover.sourceView = sourceView ?? self.view
                    popover.sourceRect = sourceView?.bounds ?? CGRect(x: self.view.bounds.midX, y: self.view.bounds.midY, width: 1, height: 1)
                }
                self.present(activity, animated: true)
            } catch {
                self.statusCapsule.apply(.hidden)
                self.presentError(error, title: "Couldn’t share project")
            }
        }
    }

    private func confirmDelete(projectId: String) {
        guard let project = projects[projectId] else { return }
        let alert = UIAlertController(
            title: "Delete “\(project.name)”?",
            message: "This removes the project, its edits, and the photo copies imported into it. Original files on memory cards, drives, and in Photos are never touched.",
            preferredStyle: .alert
        )
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            guard let self else { return }
            do {
                try self.store.deleteProject(id: projectId)
            } catch {
                self.presentError(error, title: "Couldn’t delete project")
            }
        })
        present(alert, animated: true)
    }
}

// MARK: - UICollectionViewDelegate

extension ProjectsViewController: UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        guard let projectId = dataSource.itemIdentifier(for: indexPath) else { return }
        open(projectId: projectId)
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard indexPaths.count == 1,
              let indexPath = indexPaths.first,
              let projectId = dataSource.itemIdentifier(for: indexPath),
              let cell = collectionView.cellForItem(at: indexPath)
        else { return nil }
        return UIContextMenuConfiguration(identifier: projectId as NSString, previewProvider: nil) { [weak self] _ in
            self?.makeMenu(for: projectId, sourceView: cell)
        }
    }
}

// MARK: - UIDocumentPickerDelegate

extension ProjectsViewController: UIDocumentPickerDelegate {
    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first else { return }
        importPackage(at: url)
    }
}

/// Small muted footer label (version info).
final class FooterLabelView: UICollectionReusableView {
    static let reuseIdentifier = "FooterLabelView"
    let label = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        label.font = AppTheme.Font.readout
        label.adjustsFontForContentSizeCategory = true
        label.textColor = AppTheme.textMuted
        label.textAlignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        addSubview(label)
        NSLayoutConstraint.activate([
            label.topAnchor.constraint(equalTo: topAnchor, constant: AppTheme.Spacing.xl),
            label.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -AppTheme.Spacing.s),
            label.leadingAnchor.constraint(equalTo: leadingAnchor),
            label.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }
}
