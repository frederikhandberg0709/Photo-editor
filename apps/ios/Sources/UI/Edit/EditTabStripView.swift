import UIKit

/// iPad / regular-width Liquid Glass tab strip: `thumbnail · filename · flagged dot · close`
/// per tab, drag-to-reorder (long-press), then **+** (add a photo) and **Tab Overview**.
final class EditTabStripView: UIView {
    var onSelect: ((String) -> Void)?
    var onClose: ((String) -> Void)?
    /// A tab was dragged to a new index.
    var onMove: ((String, Int) -> Void)?
    var onAdd: (() -> Void)?
    var onOverview: (() -> Void)?
    var menuProvider: ((String) -> UIMenu?)?

    private weak var pipeline: RenditionPipeline?
    private let container = Glass.makeContainer(spacing: AppTheme.Spacing.s)
    private let stripSurface = Glass.makeSurface(cornerRadius: EditChrome.barHeight / 2)
    private let layout = UICollectionViewFlowLayout()
    private var collectionView: UICollectionView!
    private let buttonsSurface = Glass.makeSurface(cornerRadius: EditChrome.barHeight / 2)
    private let addButton = EditChrome.iconButton(systemImage: "plus", accessibilityLabel: "Add Tab")
    private let overviewButton = EditChrome.iconButton(systemImage: "square.grid.2x2", accessibilityLabel: "Tab Overview")
    private(set) var tabs: [EditTabModel] = []
    private var activeId: String?
    private var movingIndexPath: IndexPath?

    init(pipeline: RenditionPipeline) {
        self.pipeline = pipeline
        super.init(frame: .zero)
        container.translatesAutoresizingMaskIntoConstraints = false
        addSubview(container)

        layout.scrollDirection = .horizontal
        layout.minimumLineSpacing = 2
        layout.sectionInset = UIEdgeInsets(top: 0, left: 4, bottom: 0, right: 4)
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: layout)
        collectionView.backgroundColor = .clear
        collectionView.showsHorizontalScrollIndicator = false
        collectionView.alwaysBounceHorizontal = true
        collectionView.dataSource = self
        collectionView.delegate = self
        collectionView.register(EditTabCell.self, forCellWithReuseIdentifier: EditTabCell.reuseIdentifier)
        collectionView.translatesAutoresizingMaskIntoConstraints = false
        stripSurface.contentView.addSubview(collectionView)

        let reorder = UILongPressGestureRecognizer(target: self, action: #selector(handleReorder(_:)))
        reorder.minimumPressDuration = 0.25
        collectionView.addGestureRecognizer(reorder)

        addButton.addAction(UIAction { [weak self] _ in self?.onAdd?() }, for: .primaryActionTriggered)
        overviewButton.addAction(UIAction { [weak self] _ in self?.onOverview?() }, for: .primaryActionTriggered)
        let buttons = UIStackView(arrangedSubviews: [addButton, overviewButton])
        buttons.axis = .horizontal
        buttons.translatesAutoresizingMaskIntoConstraints = false
        buttonsSurface.contentView.addSubview(buttons)

        [stripSurface, buttonsSurface].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            container.contentView.addSubview($0)
        }
        let stripWidth = stripSurface.widthAnchor.constraint(equalToConstant: 200)
        stripWidth.priority = .defaultHigh
        self.stripWidth = stripWidth
        NSLayoutConstraint.activate([
            container.topAnchor.constraint(equalTo: topAnchor),
            container.bottomAnchor.constraint(equalTo: bottomAnchor),
            container.leadingAnchor.constraint(equalTo: leadingAnchor),
            container.trailingAnchor.constraint(equalTo: trailingAnchor),
            stripSurface.leadingAnchor.constraint(equalTo: container.contentView.leadingAnchor),
            stripSurface.topAnchor.constraint(equalTo: container.contentView.topAnchor),
            stripSurface.bottomAnchor.constraint(equalTo: container.contentView.bottomAnchor),
            stripSurface.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),
            stripWidth,
            buttonsSurface.leadingAnchor.constraint(equalTo: stripSurface.trailingAnchor, constant: AppTheme.Spacing.s),
            buttonsSurface.trailingAnchor.constraint(lessThanOrEqualTo: container.contentView.trailingAnchor),
            buttonsSurface.centerYAnchor.constraint(equalTo: stripSurface.centerYAnchor),
            buttonsSurface.heightAnchor.constraint(equalToConstant: EditChrome.barHeight),
            buttons.topAnchor.constraint(equalTo: buttonsSurface.contentView.topAnchor),
            buttons.bottomAnchor.constraint(equalTo: buttonsSurface.contentView.bottomAnchor),
            buttons.leadingAnchor.constraint(equalTo: buttonsSurface.contentView.leadingAnchor, constant: 2),
            buttons.trailingAnchor.constraint(equalTo: buttonsSurface.contentView.trailingAnchor, constant: -2),
            collectionView.topAnchor.constraint(equalTo: stripSurface.contentView.topAnchor),
            collectionView.bottomAnchor.constraint(equalTo: stripSurface.contentView.bottomAnchor),
            collectionView.leadingAnchor.constraint(equalTo: stripSurface.contentView.leadingAnchor),
            collectionView.trailingAnchor.constraint(equalTo: stripSurface.contentView.trailingAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private var stripWidth: NSLayoutConstraint!

    // MARK: - Data

    func apply(tabs newTabs: [EditTabModel], activeId newActiveId: String?) {
        let structureChanged = newTabs.map(\.id) != tabs.map(\.id)
        let previousActive = activeId
        tabs = newTabs
        activeId = newActiveId
        guard movingIndexPath == nil else { return }
        if structureChanged {
            collectionView.reloadData()
        } else {
            for cell in collectionView.visibleCells {
                guard let cell = cell as? EditTabCell, let indexPath = collectionView.indexPath(for: cell), tabs.indices.contains(indexPath.item) else { continue }
                configure(cell, at: indexPath)
            }
        }
        updateStripWidth()
        if structureChanged || previousActive != newActiveId {
            scrollToActive(animated: !structureChanged)
        }
    }

    private func updateStripWidth() {
        let contentWidth = tabs.indices.reduce(CGFloat(8)) { $0 + itemSize(at: $1).width + layout.minimumLineSpacing }
        stripWidth.constant = max(120, contentWidth)
        setNeedsLayout()
    }

    private func scrollToActive(animated: Bool) {
        guard let activeId, let index = tabs.firstIndex(where: { $0.id == activeId }) else { return }
        layoutIfNeeded()
        collectionView.scrollToItem(at: IndexPath(item: index, section: 0), at: .centeredHorizontally, animated: animated)
    }

    private func configure(_ cell: EditTabCell, at indexPath: IndexPath) {
        let tab = tabs[indexPath.item]
        cell.configure(with: tab, isActive: tab.id == activeId, pipeline: pipeline)
        cell.onClose = { [weak self] in self?.onClose?(tab.id) }
    }

    private func itemSize(at index: Int) -> CGSize {
        let tab = tabs[index]
        let textWidth = EditChrome.tabTitle(tab.title).boundingRect(with: CGSize(width: 400, height: 40), options: [.usesLineFragmentOrigin], context: nil).width
        // thumbnail 20 + gaps + text + dot + close 28 + padding
        let dots = (tab.isFlagged ? 12 : 0) + (tab.isEdited ? 11 : 0)
        let width = 10 + 20 + 8 + ceil(textWidth) + CGFloat(dots) + 6 + 28 + 4
        return CGSize(width: min(max(width, 120), 260), height: EditChrome.barHeight - 8)
    }

    // MARK: - Reorder

    @objc private func handleReorder(_ gesture: UILongPressGestureRecognizer) {
        let location = gesture.location(in: collectionView)
        switch gesture.state {
        case .began:
            guard let indexPath = collectionView.indexPathForItem(at: location),
                  collectionView.beginInteractiveMovementForItem(at: indexPath)
            else { return }
            movingIndexPath = indexPath
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        case .changed:
            // Keep the dragged tab inside the strip.
            collectionView.updateInteractiveMovementTargetPosition(CGPoint(x: location.x, y: collectionView.bounds.midY))
        case .ended:
            collectionView.endInteractiveMovement()
            movingIndexPath = nil
        default:
            collectionView.cancelInteractiveMovement()
            movingIndexPath = nil
            collectionView.reloadData()
        }
    }
}

extension EditTabStripView: UICollectionViewDataSource, UICollectionViewDelegateFlowLayout {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        tabs.count
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: EditTabCell.reuseIdentifier, for: indexPath) as! EditTabCell
        configure(cell, at: indexPath)
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, layout collectionViewLayout: UICollectionViewLayout, sizeForItemAt indexPath: IndexPath) -> CGSize {
        itemSize(at: indexPath.item)
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: false)
        guard tabs.indices.contains(indexPath.item) else { return }
        onSelect?(tabs[indexPath.item].id)
    }

    func collectionView(_ collectionView: UICollectionView, canMoveItemAt indexPath: IndexPath) -> Bool {
        true
    }

    func collectionView(_ collectionView: UICollectionView, moveItemAt sourceIndexPath: IndexPath, to destinationIndexPath: IndexPath) {
        guard sourceIndexPath != destinationIndexPath, tabs.indices.contains(sourceIndexPath.item) else { return }
        let tab = tabs.remove(at: sourceIndexPath.item)
        tabs.insert(tab, at: destinationIndexPath.item)
        onMove?(tab.id, destinationIndexPath.item)
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard indexPaths.count == 1, tabs.indices.contains(indexPaths[0].item) else { return nil }
        let id = tabs[indexPaths[0].item].id
        return UIContextMenuConfiguration(identifier: id as NSString, previewProvider: nil) { [weak self] _ in
            self?.menuProvider?(id)
        }
    }
}

/// One tab in the strip.
final class EditTabCell: UICollectionViewCell {
    static let reuseIdentifier = "EditTabCell"

    var onClose: (() -> Void)?

    private let highlight = UIView()
    private let thumbnail = UIImageView()
    private let titleLabel = UILabel()
    private let flagDot = EditChrome.dot(color: AppTheme.flagSelect)
    private let editedDot = EditChrome.dot(color: AppTheme.textMuted, size: 5)
    private let closeButton = UIButton(type: .system)
    private var ticket: RenditionTicket?
    private var photoId: String?

    override init(frame: CGRect) {
        super.init(frame: frame)
        highlight.layer.cornerRadius = (EditChrome.barHeight - 8) / 2
        highlight.layer.cornerCurve = .continuous
        highlight.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(highlight)

        thumbnail.contentMode = .scaleAspectFill
        thumbnail.clipsToBounds = true
        thumbnail.layer.cornerRadius = 4
        thumbnail.layer.cornerCurve = .continuous
        thumbnail.backgroundColor = AppTheme.canvasBackdrop
        thumbnail.accessibilityIgnoresInvertColors = true

        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        var closeConfig = UIButton.Configuration.plain()
        closeConfig.image = UIImage(systemName: "xmark")
        closeConfig.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(pointSize: 10, weight: .bold)
        closeConfig.baseForegroundColor = AppTheme.textSecondary
        closeConfig.contentInsets = .zero
        closeButton.configuration = closeConfig
        closeButton.accessibilityLabel = "Close Tab"
        closeButton.addAction(UIAction { [weak self] _ in self?.onClose?() }, for: .primaryActionTriggered)

        let stack = UIStackView(arrangedSubviews: [thumbnail, titleLabel, flagDot, editedDot, closeButton])
        stack.axis = .horizontal
        stack.alignment = .center
        stack.spacing = 6
        stack.setCustomSpacing(8, after: thumbnail)
        stack.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(stack)

        NSLayoutConstraint.activate([
            highlight.topAnchor.constraint(equalTo: contentView.topAnchor),
            highlight.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            highlight.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            highlight.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            stack.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 10),
            stack.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -4),
            stack.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            thumbnail.widthAnchor.constraint(equalToConstant: 20),
            thumbnail.heightAnchor.constraint(equalToConstant: 20),
            closeButton.widthAnchor.constraint(equalToConstant: 28),
            closeButton.heightAnchor.constraint(equalToConstant: 28),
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
        thumbnail.image = nil
        photoId = nil
        onClose = nil
    }

    func configure(with tab: EditTabModel, isActive: Bool, pipeline: RenditionPipeline?) {
        titleLabel.attributedText = EditChrome.tabTitle(tab.title, color: isActive ? AppTheme.textPrimary : AppTheme.textSecondary)
        highlight.backgroundColor = isActive ? AppTheme.borderHover : .clear
        flagDot.isHidden = !tab.isFlagged
        editedDot.isHidden = !tab.isEdited
        closeButton.alpha = isActive ? 1 : 0.6
        accessibilityLabel = tab.accessibilityLabel
        accessibilityTraits = isActive ? [.button, .selected] : .button
        accessibilityCustomActions = [UIAccessibilityCustomAction(name: "Close Tab") { [weak self] _ in
            self?.onClose?()
            return true
        }]

        guard photoId != tab.photoId || thumbnail.image == nil else { return }
        photoId = tab.photoId
        ticket?.cancel()
        thumbnail.image = nil
        guard let photo = tab.photo, !photo.isMissing, let pipeline else { return }
        let id = photo.id
        ticket = pipeline.request(photo, priority: .visible, maxPixelSize: 128) { [weak self] image in
            guard let self, self.photoId == id else { return }
            self.thumbnail.image = image
        }
    }
}
