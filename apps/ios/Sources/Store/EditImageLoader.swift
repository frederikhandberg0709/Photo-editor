import CoreImage
import ImageIO
import UIKit

/// Source pixels for the Edit canvas.
///
/// - **Editing proxy** (`photo-core`'s `Proxy` tier: demosaiced `FullQuality` decode, 2048 px
///   long edge, cached on disk as an oriented JPEG). Decoded once into memory and kept for every
///   open tab, so switching tabs never waits on a decode. Proxies of all open tabs are
///   prefetched when the workspace opens.
/// - **Full resolution**, for inspecting beyond the proxy's pixel density (true 100% focus
///   check). JPEGs decode with ImageIO; RAW files are demosaiced by `photo-core`
///   (`decode_photo` `FullQuality`) so tones match the proxy. Only the active tab holds one.
///
/// Decoding happens off the main thread; images are fully decoded before they reach the GPU so
/// the first frame never stalls on lazy JPEG decompression.
final class EditImageLoader {
    private weak var store: PhotoStore?
    private let proxies = NSCache<NSString, CGImageBox>()
    private let decodeQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "org.photoeditor.edit.proxy"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 2
        return queue
    }()
    /// One full-resolution decode at a time bounds peak memory (a 45 MP frame is ~180 MB RGBA).
    private let fullResolutionQueue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "org.photoeditor.edit.full"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 1
        return queue
    }()
    private var tickets: [String: RenditionTicket] = [:]
    private var waiters: [String: [(CGImage?) -> Void]] = [:]
    private var placedAssets: [String: CIImage] = [:]
    private var placedThumbnails: [String: UIImage] = [:]

    /// Long edge of the editing proxy (fallback decode size for uncommitted imports).
    var proxyLongEdge: CGFloat = 2048

    init(store: PhotoStore) {
        self.store = store
        // Eight or more tabs' 2048 px proxies (≈11 MB each) with headroom.
        proxies.totalCostLimit = 160 * 1024 * 1024
        if let config = try? store.requireController().cacheConfig() {
            proxyLongEdge = CGFloat(config.proxyLongEdgePx)
        }
        NotificationCenter.default.addObserver(
            forName: UIApplication.didReceiveMemoryWarningNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.proxies.removeAllObjects()
            self?.placedAssets.removeAll()
            self?.placedThumbnails.removeAll()
        }
    }

    // MARK: - Proxy (main actor)

    func cachedProxy(photoId: String) -> CGImage? {
        proxies.object(forKey: photoId as NSString)?.image
    }

    /// Loads the editing proxy, completing on the main queue (synchronously when cached).
    /// Concurrent requests for one photo share a decode.
    func loadProxy(for photo: PhotoItemDto, priority: DecodePriorityDto = .immediate, completion: @escaping (CGImage?) -> Void) {
        dispatchPrecondition(condition: .onQueue(.main))
        if let cached = cachedProxy(photoId: photo.id) {
            completion(cached)
            return
        }
        let id = photo.id
        if waiters[id] != nil {
            waiters[id]?.append(completion)
            return
        }
        waiters[id] = [completion]
        guard let store, !photo.isMissing else {
            finish(id, image: nil)
            return
        }
        let maxEdge = proxyLongEdge
        tickets[id] = store.renditions.requestFile(photo, tier: .proxy, priority: priority) { [weak self] url, isFallback in
            guard let self else { return }
            self.tickets[id] = nil
            guard let url else {
                self.finish(id, image: nil)
                return
            }
            self.decodeQueue.addOperation { [weak self] in
                // The proxy JPEG is already oriented and sized; a source-file fallback is
                // downsampled to proxy size (ImageIO reads embedded RAW previews).
                let image = Self.decodeOriented(url: url, maxLongEdge: isFallback ? maxEdge : nil)
                DispatchQueue.main.async {
                    guard let self else { return }
                    if let image, !isFallback {
                        self.proxies.setObject(CGImageBox(image), forKey: id as NSString, cost: image.bytesPerRow * image.height)
                    }
                    self.finish(id, image: image)
                }
            }
        }
    }

    /// Warms proxies for open tabs in the background (lower priority than the active tab).
    func prefetchProxies(for photos: [PhotoItemDto]) {
        for photo in photos where cachedProxy(photoId: photo.id) == nil && waiters[photo.id] == nil {
            loadProxy(for: photo, priority: .prefetch) { _ in }
        }
    }

    /// Stops waiting for proxies of photos whose tabs were closed.
    func cancelProxyLoads(except photoIds: Set<String>) {
        for (id, ticket) in tickets where !photoIds.contains(id) {
            ticket.cancel()
            tickets[id] = nil
            finish(id, image: nil)
        }
    }

    func evictProxy(photoId: String) {
        proxies.removeObject(forKey: photoId as NSString)
    }

    private func finish(_ id: String, image: CGImage?) {
        let completions = waiters.removeValue(forKey: id) ?? []
        completions.forEach { $0(image) }
    }

    // MARK: - Full resolution

    /// Decodes the photo at full captured resolution. Completes on the main queue unless the
    /// returned operation is cancelled.
    @discardableResult
    func loadFullResolution(for photo: PhotoItemDto, completion: @escaping (CGImage?) -> Void) -> Operation {
        let store = store
        let operation = BlockOperation()
        operation.addExecutionBlock { [weak operation] in
            guard operation?.isCancelled != true else { return }
            let image = Self.decodeFullResolution(photo, store: store)
            DispatchQueue.main.async {
                guard operation?.isCancelled != true else { return }
                completion(image)
            }
        }
        fullResolutionQueue.addOperation(operation)
        return operation
    }

    static func decodeFullResolution(_ photo: PhotoItemDto, store: PhotoStore?) -> CGImage? {
        if photo.format == .raw, let controller = try? store?.requireController(),
           let decoded = try? controller.decodePhoto(photoId: photo.id, mode: .fullQuality, pixelFormat: .rgba8, maxLongEdge: nil),
           let image = LoupeImageLoader.makeCGImage(decoded) {
            return image
        }
        return decodeOriented(url: URL(fileURLWithPath: photo.sourcePath), maxLongEdge: nil)
    }

    // MARK: - Placed image assets

    /// Placed image overlays (logos) by project-relative asset path, loaded lazily.
    ///
    /// Decoded the way `photo-core`'s compositor reads them (raw 8-bit values as sRGB, stored
    /// pixel orientation), so the preview matches export. `PlacedImageImporter` normalizes
    /// non-sRGB and EXIF-rotated images on import, so this is also what the photographer picked.
    func placedAsset(path: String) -> CIImage? {
        if let cached = placedAssets[path] { return cached }
        guard let absolute = try? store?.requireController().resolveProjectAssetPath(assetPath: path),
              let image = CIImage(contentsOf: URL(fileURLWithPath: absolute), options: [.colorSpace: NSNull()])
        else { return nil }
        placedAssets[path] = image
        return image
    }

    /// A small (≤ 96 px) thumbnail of a placed image asset for the Layers panel.
    func placedAssetThumbnail(path: String) -> UIImage? {
        if let cached = placedThumbnails[path] { return cached }
        guard let absolute = try? store?.requireController().resolveProjectAssetPath(assetPath: path),
              let image = Self.decodeOriented(url: URL(fileURLWithPath: absolute), maxLongEdge: 96)
        else { return nil }
        let thumbnail = UIImage(cgImage: image)
        placedThumbnails[path] = thumbnail
        return thumbnail
    }

    // MARK: - Decoding

    /// Fully decoded, EXIF-oriented ImageIO image; `maxLongEdge == nil` keeps the native size.
    static func decodeOriented(url: URL, maxLongEdge: CGFloat?) -> CGImage? {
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
}

/// `NSCache` needs a class wrapper for `CGImage`.
private final class CGImageBox {
    let image: CGImage
    init(_ image: CGImage) { self.image = image }
}
