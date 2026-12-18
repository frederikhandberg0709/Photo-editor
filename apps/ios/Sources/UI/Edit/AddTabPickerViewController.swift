import UIKit

/// Sheet for **+ Add Tab**: the project's photos (under Review's filter) in a compact grid.
/// Photos already open in a tab are marked; picking one opens (or focuses) its tab.
final class AddTabPickerViewController: UIViewController {
    var onPick: ((PhotoItemDto) -> Void)?

    private let store: PhotoStore
    private let photos: [PhotoItemDto]
    private let openPhotoIds: Set<String>
    private var collectionView: UICollectionView!
    private var pixelSize: CGFloat = 256

    init(store: PhotoStore, photos: [PhotoItemDto], openPhotoIds: Set<String>, filter: ReviewFilter) {
        self.store = store
        self.photos = photos
        self.openPhotoIds = openPhotoIds
        super.init(nibName: nil, bundle: nil)
        switch filter {
        case .all: title = "Open Photo"
        case .selects: title = "Open Select"
        case .completed: title = "Open Completed Photo"
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.surfaceBase
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        let layout = UICollectionViewCompositionalLayout { [weak self] _, environment in
            let width = environment.container.effectiveContentSize.width
            let columns = max(3, Int(width / 110))
            let fraction = 1 / CGFloat(columns)
            if let self {
                self.pixelSize = ReviewViewController.bucketedPixelSize(width * fraction * environment.traitCollection.displayScale)
            }
            let item = NSCollectionLayoutItem(layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(fraction), heightDimension: .fractionalWidth(fraction)))
            let group = NSCollectionLayoutGroup.horizontal(
                layoutSize: NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .fractionalWidth(fraction)),
                repeatingSubitem: item,
                count: columns
            )
            group.interItemSpacing = .fixed(2)
            let section = NSCollectionLayoutSection(group: group)
            section.interGroupSpacing = 2
            return section
        }
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: layout)
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.dataSource = self
        collectionView.delegate = self
        collectionView.register(ReviewThumbnailCell.self, forCellWithReuseIdentifier: ReviewThumbnailCell.reuseIdentifier)
        view.addSubview(collectionView)

        if photos.isEmpty {
            collectionView.backgroundView = EmptyStateView(systemImage: "photo.on.rectangle", title: "No photos", message: "Import photos or flag Selects in Review first.")
        }
    }
}

extension AddTabPickerViewController: UICollectionViewDataSource, UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        photos.count
    }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: ReviewThumbnailCell.reuseIdentifier, for: indexPath) as! ReviewThumbnailCell
        let photo = photos[indexPath.item]
        cell.configure(with: photo, pipeline: store.renditions, pixelSize: pixelSize)
        let isOpen = openPhotoIds.contains(photo.id)
        cell.contentView.layer.borderWidth = isOpen ? 2 : 0
        cell.contentView.layer.borderColor = AppTheme.accentPrimary.cgColor
        cell.accessibilityValue = isOpen ? "Open in a tab" : nil
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        let photo = photos[indexPath.item]
        guard !photo.isMissing else { return }
        dismiss(animated: true) { [onPick] in onPick?(photo) }
    }
}
