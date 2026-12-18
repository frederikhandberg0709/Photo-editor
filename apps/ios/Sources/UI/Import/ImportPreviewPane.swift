import UIKit

/// Shared formatting for candidate metadata.
enum ImportCandidateFormatting {
    static let byteFormatter: ByteCountFormatter = {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        return formatter
    }()

    static let dateFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .short
        return formatter
    }()

    static func detail(for candidate: ImportCandidateDto) -> String {
        var parts = [candidate.format.badgeTitle, byteFormatter.string(fromByteCount: Int64(candidate.fileSizeBytes))]
        if let modified = candidate.modifiedUnixSecs {
            parts.append(dateFormatter.string(from: Date(timeIntervalSince1970: TimeInterval(modified))))
        }
        return parts.joined(separator: "  ·  ")
    }

    /// Long edge for the focused high-res preview.
    static let previewPixelSize: CGFloat = 2048
}

/// iPad focused high-res preview pane (floating glass panel beside the import grid).
final class ImportPreviewPane: UIView {
    private let surface = Glass.makeSurface(cornerRadius: AppTheme.Radius.panel)
    private let imageWell = UIView()
    private let imageView = UIImageView()
    private let spinner = UIActivityIndicatorView(style: .medium)
    private let placeholder = UILabel()
    private let nameLabel = UILabel()
    private let detailLabel = UILabel()
    private let folderLabel = UILabel()
    private var request: Operation?
    private(set) var candidatePath: String?

    override init(frame: CGRect) {
        super.init(frame: frame)
        surface.translatesAutoresizingMaskIntoConstraints = false
        addSubview(surface)

        // Photo sits on the neutral calibrated matte, never on glass.
        imageWell.backgroundColor = AppTheme.canvasBackdrop
        imageWell.layer.cornerRadius = AppTheme.Radius.row
        imageWell.layer.cornerCurve = .continuous
        imageWell.clipsToBounds = true
        imageView.contentMode = .scaleAspectFit
        imageView.accessibilityIgnoresInvertColors = true
        spinner.color = AppTheme.textSecondary
        spinner.hidesWhenStopped = true

        placeholder.text = "Tap a photo to preview it"
        placeholder.font = AppTheme.Font.control
        placeholder.textColor = AppTheme.textMuted
        placeholder.textAlignment = .center
        placeholder.numberOfLines = 0

        nameLabel.font = AppTheme.Font.sectionTitle
        nameLabel.adjustsFontForContentSizeCategory = true
        nameLabel.textColor = AppTheme.textPrimary
        nameLabel.lineBreakMode = .byTruncatingMiddle
        detailLabel.font = AppTheme.Font.readout
        detailLabel.adjustsFontForContentSizeCategory = true
        detailLabel.textColor = AppTheme.textSecondary
        detailLabel.numberOfLines = 0
        folderLabel.font = AppTheme.Font.readout
        folderLabel.adjustsFontForContentSizeCategory = true
        folderLabel.textColor = AppTheme.textMuted
        folderLabel.lineBreakMode = .byTruncatingHead

        let infoStack = UIStackView(arrangedSubviews: [nameLabel, detailLabel, folderLabel])
        infoStack.axis = .vertical
        infoStack.spacing = AppTheme.Spacing.xs

        [imageWell, infoStack].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            surface.contentView.addSubview($0)
        }
        [imageView, spinner, placeholder].forEach {
            $0.translatesAutoresizingMaskIntoConstraints = false
            imageWell.addSubview($0)
        }

        let pad = AppTheme.Spacing.m
        NSLayoutConstraint.activate([
            surface.topAnchor.constraint(equalTo: topAnchor),
            surface.leadingAnchor.constraint(equalTo: leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: trailingAnchor),
            surface.bottomAnchor.constraint(equalTo: bottomAnchor),

            imageWell.topAnchor.constraint(equalTo: surface.contentView.topAnchor, constant: pad),
            imageWell.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: pad),
            imageWell.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -pad),

            imageView.topAnchor.constraint(equalTo: imageWell.topAnchor),
            imageView.leadingAnchor.constraint(equalTo: imageWell.leadingAnchor),
            imageView.trailingAnchor.constraint(equalTo: imageWell.trailingAnchor),
            imageView.bottomAnchor.constraint(equalTo: imageWell.bottomAnchor),
            spinner.centerXAnchor.constraint(equalTo: imageWell.centerXAnchor),
            spinner.centerYAnchor.constraint(equalTo: imageWell.centerYAnchor),
            placeholder.centerYAnchor.constraint(equalTo: imageWell.centerYAnchor),
            placeholder.leadingAnchor.constraint(equalTo: imageWell.leadingAnchor, constant: AppTheme.Spacing.l),
            placeholder.trailingAnchor.constraint(equalTo: imageWell.trailingAnchor, constant: -AppTheme.Spacing.l),

            infoStack.topAnchor.constraint(equalTo: imageWell.bottomAnchor, constant: pad),
            infoStack.leadingAnchor.constraint(equalTo: surface.contentView.leadingAnchor, constant: AppTheme.Spacing.l),
            infoStack.trailingAnchor.constraint(equalTo: surface.contentView.trailingAnchor, constant: -AppTheme.Spacing.l),
            infoStack.bottomAnchor.constraint(equalTo: surface.contentView.bottomAnchor, constant: -AppTheme.Spacing.l),
        ])
        show(nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func show(_ candidate: ImportCandidateDto?) {
        guard candidate?.path != candidatePath || candidate == nil else { return }
        request?.cancel()
        candidatePath = candidate?.path
        guard let candidate else {
            imageView.image = nil
            placeholder.isHidden = false
            spinner.stopAnimating()
            nameLabel.text = " "
            detailLabel.text = nil
            folderLabel.text = nil
            return
        }
        placeholder.isHidden = true
        nameLabel.text = candidate.fileName
        detailLabel.text = ImportCandidateFormatting.detail(for: candidate)
        folderLabel.text = candidate.relativeDir.isEmpty ? nil : candidate.relativeDir

        let url = URL(fileURLWithPath: candidate.path)
        // Show the grid thumbnail immediately while the high-res preview decodes.
        imageView.image = ImageLoader.shared.cachedImage(url: url, maxPixelSize: ImportViewController.thumbnailPixelSize)
        spinner.startAnimating()
        let path = candidate.path
        request = ImageLoader.shared.load(url: url, maxPixelSize: ImportCandidateFormatting.previewPixelSize) { [weak self] image in
            guard let self, self.candidatePath == path else { return }
            self.spinner.stopAnimating()
            if let image { self.imageView.image = image }
        }
    }
}

/// iPhone long-press peek: large aspect-fit preview inside a context-menu preview.
final class ImportPeekViewController: UIViewController {
    private let candidate: ImportCandidateDto
    private let imageView = UIImageView()
    private var request: Operation?

    init(candidate: ImportCandidateDto) {
        self.candidate = candidate
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = AppTheme.canvasBackdrop
        imageView.contentMode = .scaleAspectFit
        imageView.frame = view.bounds
        imageView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        imageView.accessibilityIgnoresInvertColors = true
        view.addSubview(imageView)

        let url = URL(fileURLWithPath: candidate.path)
        let thumbnail = ImageLoader.shared.cachedImage(url: url, maxPixelSize: ImportViewController.thumbnailPixelSize)
        imageView.image = thumbnail
        if let size = thumbnail?.size, size.width > 0, size.height > 0 {
            let width: CGFloat = 360
            preferredContentSize = CGSize(width: width, height: width * size.height / size.width)
        }
        request = ImageLoader.shared.load(url: url, maxPixelSize: 1600) { [weak self] image in
            guard let self, let image else { return }
            self.imageView.image = image
            if self.preferredContentSize == .zero, image.size.width > 0 {
                let width: CGFloat = 360
                self.preferredContentSize = CGSize(width: width, height: width * image.size.height / image.size.width)
            }
        }
    }

    deinit {
        request?.cancel()
    }
}
