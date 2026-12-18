import CoreImage
import ImageIO
import UIKit

/// Images for the full-screen Review loupe.
///
/// Review culling follows the backend contract (backend Milestone 3): RAW files are shown from
/// their embedded full-size camera JPEG (`DecodeMode.fastPreview`), JPEGs from the original. The
/// demosaiced editing proxy is left to the Edit workspace.
///
/// Edited photos are shown edited, like the grid: the decoded image goes through
/// `EditPreviewRenderer` (crop, straighten, tone, blur, placed images), so 100% inspects the
/// edited frame at full resolution. Cache keys include the edit generation.
///
/// - **Display images** (screen-sized, fit-to-screen) are cached in memory and prefetched for
///   neighbouring pages.
/// - **Full-resolution images** (true 1:1 focus inspection) are decoded on demand for the current
///   page only and never cached here; the page releases them when it scrolls away.
///
/// JPEG originals decode with ImageIO (hardware JPEG, no FFI copy). RAW files decode in
/// `photo-core` (`decode_photo`) with orientation applied. Photos still being imported are not in
/// the catalog yet and fall back to ImageIO on the managed copy.
final class LoupeImageLoader {
    private weak var store: PhotoStore?
    private let cache = NSCache<NSString, UIImage>()
    private let displayQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "org.photoeditor.loupe.display"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 2
        return queue
    }()
    /// One full-resolution decode at a time bounds peak memory (a 45 MP frame is ~135 MB RGB).
    private let fullResolutionQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "org.photoeditor.loupe.full"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 1
        return queue
    }()
    /// Keyed by display cache key (photo, edit generation, size).
    private var prefetchOperations: [NSString: Operation] = [:]

    /// What an edited photo needs to be rendered off the main thread: its graph and the placed
    /// images it references (resolved on the main actor, where the asset cache lives).
    struct EditInput {
        let graph: PhotoEditGraphDto
        let assets: [String: CIImage]
    }

    init(store: PhotoStore) {
        self.store = store
        // Roughly the current page plus both neighbours at iPad Pro / Pro Max screen size.
        cache.totalCostLimit = 90 * 1024 * 1024
        NotificationCenter.default.addObserver(
            forName: UIApplication.didReceiveMemoryWarningNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.cache.removeAllObjects()
        }
    }

    // MARK: - Display images

    func cachedDisplayImage(for photo: PhotoItemDto, maxPixelSize: CGFloat) -> UIImage? {
        cache.object(forKey: displayKey(photo, maxPixelSize))
    }

    /// Loads the fit-to-screen image. Completes on the main queue unless the operation is
    /// cancelled; completes synchronously (returning `nil`) when already cached.
    @discardableResult
    func loadDisplayImage(for photo: PhotoItemDto, maxPixelSize: CGFloat, completion: @escaping (UIImage?) -> Void) -> Operation? {
        let key = displayKey(photo, maxPixelSize)
        if let cached = cache.object(forKey: key) {
            completion(cached)
            return nil
        }
        // Adopt a matching prefetch so the decode isn't repeated.
        let operation = prefetchOperations.removeValue(forKey: key) ?? makeDisplayOperation(photo, maxPixelSize: maxPixelSize, key: key)
        let handoff = BlockOperation { [weak self] in
            let image = self?.cache.object(forKey: key)
            DispatchQueue.main.async { completion(image) }
        }
        handoff.addDependency(operation)
        if !operation.isExecuting, !operation.isFinished, operation.queuePriority != .high {
            operation.queuePriority = .high
        }
        if !displayQueue.operations.contains(operation), !operation.isFinished { displayQueue.addOperation(operation) }
        displayQueue.addOperation(handoff)
        return CompositeOperation(parts: [operation, handoff])
    }

    func prefetchDisplayImages(for photos: [PhotoItemDto], maxPixelSize: CGFloat) {
        for photo in photos where !photo.isMissing {
            let key = displayKey(photo, maxPixelSize)
            guard cache.object(forKey: key) == nil, prefetchOperations[key] == nil else { continue }
            let operation = makeDisplayOperation(photo, maxPixelSize: maxPixelSize, key: key)
            operation.queuePriority = .low
            operation.completionBlock = { [weak self, weak operation] in
                DispatchQueue.main.async {
                    guard let self, let operation, self.prefetchOperations[key] === operation else { return }
                    self.prefetchOperations[key] = nil
                }
            }
            prefetchOperations[key] = operation
            displayQueue.addOperation(operation)
        }
    }

    func cancelPrefetch(photoIds: [String]) {
        let prefixes = photoIds.map { "\($0)#" }
        for key in prefetchOperations.keys where prefixes.contains(where: { (key as String).hasPrefix($0) }) {
            prefetchOperations.removeValue(forKey: key)?.cancel()
        }
    }

    private func makeDisplayOperation(_ photo: PhotoItemDto, maxPixelSize: CGFloat, key: NSString) -> Operation {
        let store = store
        let edits = editInput(for: photo)
        let operation = BlockOperation()
        operation.addExecutionBlock { [weak self, weak operation] in
            guard operation?.isCancelled != true, let self else { return }
            guard let decoded = Self.decode(photo, maxLongEdge: maxPixelSize, store: store, pixelFormat: .rgba8),
                  let image = Self.applyingEdits(edits, to: decoded)
            else { return }
            let uiImage = UIImage(cgImage: image)
            self.cache.setObject(uiImage, forKey: key, cost: image.bytesPerRow * image.height)
        }
        return operation
    }

    // MARK: - Full resolution

    /// Decodes the photo at its full captured resolution for 1:1 inspection. Completes on the
    /// main queue unless the returned operation is cancelled.
    @discardableResult
    func loadFullResolution(for photo: PhotoItemDto, completion: @escaping (CGImage?) -> Void) -> Operation {
        let store = store
        let edits = editInput(for: photo)
        let operation = BlockOperation()
        operation.addExecutionBlock { [weak operation] in
            guard operation?.isCancelled != true else { return }
            let image = Self.decode(photo, maxLongEdge: nil, store: store, pixelFormat: .rgb8)
                .flatMap { Self.applyingEdits(edits, to: $0) }
            DispatchQueue.main.async {
                guard operation?.isCancelled != true else { return }
                completion(image)
            }
        }
        fullResolutionQueue.addOperation(operation)
        return operation
    }

    // MARK: - Edits

    /// The graph and placed-image assets for an edited photo; `nil` shows the original.
    /// Main actor (reads `photo-core` and the asset cache).
    func editInput(for photo: PhotoItemDto) -> EditInput? {
        guard photo.hasEdits, let store, let graph = try? store.editGraph(photoId: photo.id) else { return nil }
        var assets: [String: CIImage] = [:]
        for layer in graph.layers where layer.visible {
            if case .placedImage(let placed) = layer.kind, let asset = store.editImages.placedAsset(path: placed.assetPath) {
                assets[placed.assetPath] = asset
            }
        }
        return EditInput(graph: graph, assets: assets)
    }

    /// Pixel size of the edited frame at full resolution (crop & straighten applied), for
    /// 1:1 zoom before the full-resolution image has loaded. `nil` when unedited.
    func editedPixelSize(for photo: PhotoItemDto) -> CGSize? {
        guard photo.hasEdits, photo.width > 0, photo.height > 0,
              let geometry = (try? store?.editGraph(photoId: photo.id))?.sourceAdjustments?.geometry,
              !geometry.isIdentity
        else { return nil }
        let safe = computeSafeCropTransform(sourceWidth: photo.width, sourceHeight: photo.height, geometry: geometry)
        return CGSize(width: Int(safe.outputWidth), height: Int(safe.outputHeight))
    }

    /// Renders `edits` over a decoded image (background). Unedited images pass through.
    static func applyingEdits(_ edits: EditInput?, to image: CGImage) -> CGImage? {
        guard let edits else { return image }
        let output = EditPreviewRenderer.render(source: CIImage(cgImage: image), graph: edits.graph) { edits.assets[$0] }
        return RenderContext.shared.ciContext.createCGImage(output.image, from: CGRect(origin: .zero, size: output.size)) ?? image
    }

    // MARK: - Decoding (background)

    /// - Parameter maxLongEdge: `nil` decodes at full resolution.
    static func decode(_ photo: PhotoItemDto, maxLongEdge: CGFloat?, store: PhotoStore?, pixelFormat: PixelFormatDto) -> CGImage? {
        let sourceURL = URL(fileURLWithPath: photo.sourcePath)
        if photo.format == .raw, let controller = try? store?.requireController() {
            let edge = maxLongEdge.map { UInt32(max(1, $0.rounded(.up))) }
            if let decoded = try? controller.decodePhoto(photoId: photo.id, mode: .fastPreview, pixelFormat: pixelFormat, maxLongEdge: edge),
               let image = makeCGImage(decoded) {
                return image
            }
        }
        return imageIODecode(url: sourceURL, maxLongEdge: maxLongEdge)
    }

    /// Oriented ImageIO decode; full resolution when `maxLongEdge` is `nil`.
    static func imageIODecode(url: URL, maxLongEdge: CGFloat?) -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary) else { return nil }
        var limit = maxLongEdge.map { Int($0.rounded(.up)) }
        if limit == nil {
            let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
            let width = properties?[kCGImagePropertyPixelWidth] as? Int ?? 0
            let height = properties?[kCGImagePropertyPixelHeight] as? Int ?? 0
            limit = max(width, height)
        }
        guard let limit, limit > 0 else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: limit,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    /// Wraps a `photo-core` pixel buffer (oriented, 8-bit RGB/RGBA) without copying it again.
    static func makeCGImage(_ decoded: DecodedImageDto) -> CGImage? {
        let bytesPerPixel = decoded.pixelFormat == .rgb8 ? 3 : 4
        let width = Int(decoded.width)
        let height = Int(decoded.height)
        guard width > 0, height > 0, decoded.pixels.count >= width * height * bytesPerPixel,
              let provider = CGDataProvider(data: decoded.pixels as CFData)
        else { return nil }
        let embedded = decoded.iccProfile.flatMap { CGColorSpace(iccData: $0 as CFData) }
        let colorSpace = (embedded?.numberOfComponents == 3 ? embedded : nil)
            ?? CGColorSpace(name: CGColorSpace.sRGB)
            ?? CGColorSpaceCreateDeviceRGB()
        let alpha: CGImageAlphaInfo = bytesPerPixel == 3 ? .none : .noneSkipLast
        return CGImage(
            width: width,
            height: height,
            bitsPerComponent: 8,
            bitsPerPixel: bytesPerPixel * 8,
            bytesPerRow: width * bytesPerPixel,
            space: colorSpace,
            bitmapInfo: CGBitmapInfo(rawValue: alpha.rawValue),
            provider: provider,
            decode: nil,
            shouldInterpolate: true,
            intent: .defaultIntent
        )
    }

    /// Includes the edit generation, so committed edits never show a stale display image.
    private func displayKey(_ photo: PhotoItemDto, _ maxPixelSize: CGFloat) -> NSString {
        let generation = store?.renditions.editGeneration(for: photo.id) ?? 0
        return "\(photo.id)#\(photo.hasEdits ? generation : -1)#\(Int(maxPixelSize))" as NSString
    }
}

/// Cancels several queued operations as one.
private final class CompositeOperation: Operation, @unchecked Sendable {
    private let parts: [Operation]

    init(parts: [Operation]) {
        self.parts = parts
        super.init()
    }

    override func cancel() {
        super.cancel()
        parts.forEach { $0.cancel() }
    }
}
