import ImageIO
import UIKit

/// Off-main ImageIO downsampling for display only (never decodes at full resolution on the UI path).
///
/// Used for:
/// - Pre-import previews of files still on a card/drive (ImageIO reads embedded RAW previews).
/// - Displaying `photo-core`'s cached, already-oriented thumbnail JPEGs (`CachedImageInfoDto.diskPath`).
///
/// Authoritative decoding, caching and rendering of imported photos stays in `photo-core`.
final class ImageLoader {
    static let shared = ImageLoader()

    private let cache = NSCache<NSString, UIImage>()
    private let queue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "org.photoeditor.image-loader"
        queue.qualityOfService = .userInitiated
        queue.maxConcurrentOperationCount = 4
        return queue
    }()

    init() {
        cache.totalCostLimit = 96 * 1024 * 1024
    }

    /// Loads a downsampled image whose long edge is at most `maxPixelSize` pixels.
    /// The completion runs on the main queue and is skipped if the returned operation is cancelled.
    @discardableResult
    func load(url: URL, maxPixelSize: CGFloat, completion: @escaping (UIImage?) -> Void) -> Operation? {
        let key = Self.cacheKey(url: url, maxPixelSize: maxPixelSize)
        if let cached = cache.object(forKey: key) {
            completion(cached)
            return nil
        }
        let operation = BlockOperation()
        // `weak`, never `unowned`: the queue releases the operation as soon as the block returns,
        // before the main-queue completion runs. A caller that wants cancellation keeps it alive.
        operation.addExecutionBlock { [weak self, weak operation] in
            guard operation?.isCancelled != true else { return }
            let image = Self.downsample(url: url, maxPixelSize: maxPixelSize)
            if let image {
                self?.cache.setObject(image, forKey: key, cost: Self.cost(of: image))
            }
            DispatchQueue.main.async {
                guard operation?.isCancelled != true else { return }
                completion(image)
            }
        }
        queue.addOperation(operation)
        return operation
    }

    func cachedImage(url: URL, maxPixelSize: CGFloat) -> UIImage? {
        cache.object(forKey: Self.cacheKey(url: url, maxPixelSize: maxPixelSize))
    }

    func removeAll() {
        cache.removeAllObjects()
    }

    /// Synchronous downsample (call off the main thread). Applies EXIF orientation.
    static func downsample(url: URL, maxPixelSize: CGFloat) -> UIImage? {
        let sourceOptions = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: max(1, Int(maxPixelSize.rounded(.up))),
        ]
        guard let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        return UIImage(cgImage: cgImage)
    }

    private static func cacheKey(url: URL, maxPixelSize: CGFloat) -> NSString {
        "\(url.path)#\(Int(maxPixelSize))" as NSString
    }

    private static func cost(of image: UIImage) -> Int {
        guard let cg = image.cgImage else { return 1 }
        return cg.bytesPerRow * cg.height
    }
}
