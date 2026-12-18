import UIKit

protocol TabOverviewDelegate: AnyObject {
    func tabOverview(_ overview: TabOverviewViewController, didSelect tabId: String)
    func tabOverview(_ overview: TabOverviewViewController, didClose tabId: String)
    func tabOverviewDidRequestCloseOthers(_ overview: TabOverviewViewController, keeping tabId: String)
    func tabOverviewDidRequestAdd(_ overview: TabOverviewViewController)
}

/// Safari-style Tab Overview: a card grid of every open tab (thumbnail rendered with its edits,
/// filename, flagged dot), tap to switch, close buttons, and **+** to open another photo.
final class TabOverviewViewController: UIViewController {
    weak var delegate: TabOverviewDelegate?

    private let store: PhotoStore
    private var tabs: [EditTabModel]
    private let activeId: String?
    private var collectionView: UICollectionView!
    private let addButton = Glass.makeButton(title: "Add Photo", systemImage: "plus", prominent: false)

    init(store: PhotoStore, tabs: [EditTabModel], activeId: String?) {
        self.store = store
        self.tabs = tabs
        self.activeId = activeId
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.surfaceBase
        updateTitle()
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })

        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: makeLayout())
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.dataSource = self
        collectionView.delegate = self
        collectionView.register(TabCardCell.self, forCellWithReuseIdentifier: TabCardCell.reuseIdentifier)
        collectionView.contentInset.bottom = 88
        view.addSubview(collectionView)

        addButton.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.delegate?.tabOverviewDidRequestAdd(self)
        }, for: .primaryActionTriggered)
        addButton.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(addButton)
        NSLayoutConstraint.activate([
            addButton.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            addButton.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -AppTheme.Spacing.l),
        ])
    }

    override func viewIsAppearing(_ animated: Bool) {
        super.viewIsAppearing(animated)
        if let activeId, let index = tabs.firstIndex(where: { $0.id == activeId }) {
            collectionView.layoutIfNeeded()
            collectionView.scrollToItem(at: IndexPath(item: index, section: 0), at: .centeredVertically, animated: false)
        }
    }

    private func updateTitle() {
        title = tabs.count == 1 ? "1 Tab" : "\(tabs.count) Tabs"
    }

    private func makeLayout() -> UICollectionViewCompositionalLayout {
        UICollectionViewCompositionalLayout { _, environment in
            let width = environment.container.effectiveContentSize.width
            let columns = max(2, Int(width / 220))
            let fraction = 1 / CGFloat(columns)
            let item = NSCollectionLayoutItem(layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(fraction), heightDimension: .estimated(200)))
            item.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 8, bottom: 0, trailing: 8)
            let group = NSCollectionLayoutGroup.horizontal(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(200)),
                repeatingSubitem: item,
                count: columns
            )
            let section = NSCollectionLayoutSection(group: group)
            section.interGroupSpacing = AppTheme.Spacing.xl
            section.contentInsets = NSDirectionalEdgeInsets(top: AppTheme.Spacing.l, leading: 8, bottom: AppTheme.Spacing.l, trailing: 8)
            return section
        }
    }

    private func close(tabId: String) {
        guard let index = tabs.firstIndex(where: { $0.id == tabId }) else { return }
        delegate?.tabOverview(self, didClose: tabId)
        tabs.remove(at: index)
        updateTitle()
        if tabs.isEmpty {
            dismiss(animated: true)
            return
        }
        collectionView.performBatchUpdates {
            collectionView.deleteItems(at: [IndexPath(item: index, section: 0)])
        }
    }
}

extension TabOverviewViewController: UICollectionViewDataSource, UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        tabs.count
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: TabCardCell.reuseIdentifier, for: indexPath) as! TabCardCell
        let tab = tabs[indexPath.item]
        cell.configure(with: tab, isActive: tab.id == activeId, store: store)
        cell.onClose = { [weak self] in self?.close(tabId: tab.id) }
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        guard tabs.indices.contains(indexPath.item) else { return }
        delegate?.tabOverview(self, didSelect: tabs[indexPath.item].id)
        dismiss(animated: true)
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard indexPaths.count == 1, tabs.indices.contains(indexPaths[0].item) else { return nil }
        let id = tabs[indexPaths[0].item].id
        return UIContextMenuConfiguration(identifier: id as NSString, previewProvider: nil) { [weak self] _ in
            UIMenu(children: [
                UIAction(title: "Close Tab", image: UIImage(systemName: "xmark")) { _ in self?.close(tabId: id) },
                UIAction(title: "Close Other Tabs", image: UIImage(systemName: "xmark.square"), attributes: (self?.tabs.count ?? 0) > 1 ? [] : .disabled) { _ in
                    guard let self else { return }
                    self.delegate?.tabOverviewDidRequestCloseOthers(self, keeping: id)
                    self.dismiss(animated: true)
                },
            ])
        }
    }
}

/// One card in the Tab Overview.
private final class TabCardCell: UICollectionViewCell {
    static let reuseIdentifier = "TabCardCell"

    var onClose: (() -> Void)?

    private let card = UIView()
    private let imageView = UIImageView()
    private let titleLabel = UILabel()
    private let flagDot = EditChrome.dot(color: AppTheme.flagSelect, size: 8)
    private let editedLabel = UILabel()
    private let closeButton = UIButton(type: .system)
    private var ticket: RenditionTicket?
    private var photoId: String?

    override init(frame: CGRect) {
        super.init(frame: frame)
        card.backgroundColor = AppTheme.canvasBackdrop
        card.layer.cornerRadius = AppTheme.Radius.card
        card.layer.cornerCurve = .continuous
        card.clipsToBounds = true
        imageView.contentMode = .scaleAspectFit
        imageView.accessibilityIgnoresInvertColors = true

        titleLabel.lineBreakMode = .byTruncatingMiddle
        editedLabel.attributedText = AppTheme.microText("Edited", color: AppTheme.textMuted)

        var closeConfig = UIButton.Configuration.plain()
        closeConfig.image = UIImage(systemName: "xmark.circle.fill")
        closeConfig.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 22, weight: .regular)
            .applying(UIImage.SymbolConfiguration(paletteColors: [.white, UIColor.black.withAlphaComponent(0.55)]))
        closeButton.configuration = closeConfig
        closeButton.accessibilityLabel = "Close Tab"
        closeButton.addAction(UIAction { [weak self] _ in self?.onClose?() }, for: .primaryActionTriggered)

        let titleRow = UIStackView(arrangedSubviews: [flagDot, titleLabel, editedLabel])
        titleRow.axis = .horizontal
        titleRow.alignment = .center
        titleRow.spacing = 6

        [card, titleRow].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview($0)
        }
        [imageView, closeButton].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            card.addSubview($0)
        }
        NSLayoutConstraint.activate([
            card.topAnchor.constraint(equalTo: contentView.topAnchor),
            card.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            card.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            card.heightAnchor.constraint(equalTo: card.widthAnchor, multiplier: 3.0 / 4.0),
            imageView.topAnchor.constraint(equalTo: card.topAnchor, constant: 6),
            imageView.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -6),
            imageView.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: 6),
            imageView.trailingAnchor.constraint(equalTo: card.trailingAnchor, constant: -6),
            closeButton.topAnchor.constraint(equalTo: card.topAnchor),
            closeButton.trailingAnchor.constraint(equalTo: card.trailingAnchor),
            closeButton.widthAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            closeButton.heightAnchor.constraint(equalToConstant: AppTheme.minimumTouchTarget),
            titleRow.topAnchor.constraint(equalTo: card.bottomAnchor, constant: AppTheme.Spacing.s),
            titleRow.centerXAnchor.constraint(equalTo: contentView.centerXAnchor),
            titleRow.leadingAnchor.constraint(greaterThanOrEqualTo: contentView.leadingAnchor),
            titleRow.trailingAnchor.constraint(lessThanOrEqualTo: contentView.trailingAnchor),
            titleRow.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .button
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func prepareForReuse() {
        super.prepareForReuse()
        ticket?.cancel()
        ticket = nil
        imageView.image = nil
        photoId = nil
        onClose = nil
    }

    func configure(with tab: EditTabModel, isActive: Bool, store: PhotoStore) {
        titleLabel.attributedText = EditChrome.tabTitle(tab.title, color: isActive ? AppTheme.textPrimary : AppTheme.textSecondary)
        flagDot.isHidden = !tab.isFlagged
        editedLabel.isHidden = !tab.isEdited
        card.layer.borderWidth = isActive ? 2.5 : 0.5
        card.layer.borderColor = (isActive ? AppTheme.accentPrimary : AppTheme.borderHairline).cgColor
        accessibilityLabel = tab.accessibilityLabel
        accessibilityTraits = isActive ? [.button, .selected] : .button
        accessibilityCustomActions = [UIAccessibilityCustomAction(name: "Close Tab") { [weak self] _ in
            self?.onClose?()
            return true
        }]

        guard let photo = tab.photo, !photo.isMissing else { return }
        photoId = photo.id
        let id = photo.id
        let isEdited = tab.isEdited
        ticket = store.renditions.request(photo, priority: .visible, maxPixelSize: PhotoStore.minimumThumbnailLongEdgePxCG) { [weak self, weak store] image in
            guard let self, self.photoId == id, let image else { return }
            self.imageView.image = image
            // Show the card with its edits (crop, tone, blur) like the canvas does.
            guard isEdited, let store, let cgImage = image.cgImage, let graph = try? store.editGraph(photoId: id) else { return }
            DispatchQueue.global(qos: .userInitiated).async {
                let output = EditPreviewRenderer.render(source: CIImage(cgImage: cgImage), graph: graph, assets: nil)
                let rendered = RenderContext.shared.ciContext.createCGImage(output.image, from: CGRect(origin: .zero, size: output.size))
                DispatchQueue.main.async {
                    guard self.photoId == id, let rendered else { return }
                    self.imageView.image = UIImage(cgImage: rendered)
                }
            }
        }
    }
}
