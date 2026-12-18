import UIKit

/// Loads display renditions of a catalog photo off the main thread.
///
/// Prefers `photo-core`'s cached thumbnail/proxy tiers (oriented JPEGs on disk). Photos that are
/// still being imported (copied but not yet committed to the catalog) fall back to downsampling
/// the managed copy at `sourcePath` with ImageIO so they can be shown immediately.
final class RenditionRequest {
    fileprivate var operations: [Operation] = []
    fileprivate(set) var isCancelled = false

    func cancel() {
        isCancelled = true
        operations.forEach { $0.cancel() }
        operations.removeAll()
    }
}

enum RenditionLoader {
    /// Fallback long edge used when the proxy tier is unavailable.
    static let fallbackProxyPixelSize: CGFloat = 2560

    /// - Parameters:
    ///   - maxPixelSize: Long edge to display at. For `.proxy`, `nil` uses the cached proxy's full size.
    @discardableResult
    static func load(
        _ photo: PhotoItemDto,
        tier: ImageTierDto,
        maxPixelSize: CGFloat?,
        store: PhotoStore,
        completion: @escaping (UIImage?) -> Void
    ) -> RenditionRequest {
        let request = RenditionRequest()
        let photoId = photo.id
        let sourceURL = URL(fileURLWithPath: photo.sourcePath)
        let fallbackSize = maxPixelSize ?? fallbackProxyPixelSize

        func loadFile(_ url: URL, size: CGFloat) {
            guard !request.isCancelled else { return }
            if let operation = ImageLoader.shared.load(url: url, maxPixelSize: size, completion: { image in
                guard !request.isCancelled else { return }
                completion(image)
            }) {
                request.operations.append(operation)
            }
        }

        let operation = store.runThumbnail({ try $0.getOrGenerateRenditionInfo(photoId: photoId, tier: tier) }) { result in
            guard !request.isCancelled else { return }
            switch result {
            case .success(let info):
                guard let path = info.diskPath else {
                    loadFile(sourceURL, size: fallbackSize)
                    return
                }
                let size = maxPixelSize ?? CGFloat(max(info.width, info.height))
                loadFile(URL(fileURLWithPath: path), size: size)
            case .failure:
                // Not yet in the catalog (import still running) or cache unavailable.
                loadFile(sourceURL, size: fallbackSize)
            }
        }
        if let operation { request.operations.append(operation) }
        return request
    }
}
