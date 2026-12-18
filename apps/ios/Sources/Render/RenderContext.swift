import CoreImage
import Metal

/// The app's single GPU rendering context: one `MTLDevice`, one command queue and one
/// Metal-backed `CIContext` shared by every Edit canvas (and tests).
///
/// The working colour space is **non-linear sRGB** on purpose: `photo-core`'s canonical render
/// math (`crates/photo-core/RENDER_MATH.md`) is specified on sRGB-encoded values — the Light &
/// Color kernel decodes to linear light itself, and Gaussian blur regions mix encoded values —
/// so Core Image must hand kernels and built-in filters the same encoded numbers the CPU
/// pipeline sees. Half-float intermediates keep the precision needed for parity.
final class RenderContext {
    static let shared = RenderContext()

    let device: MTLDevice?
    let commandQueue: MTLCommandQueue?
    let ciContext: CIContext
    let sRGB: CGColorSpace

    private init() {
        sRGB = CGColorSpace(name: CGColorSpace.sRGB)!
        let options: [CIContextOption: Any] = [
            .workingColorSpace: sRGB,
            .workingFormat: CIFormat.RGBAh,
            .outputColorSpace: sRGB,
            .name: "org.photoeditor.canvas",
        ]
        let device = MTLCreateSystemDefaultDevice()
        let queue = device?.makeCommandQueue()
        queue?.label = "org.photoeditor.canvas"
        self.device = device
        self.commandQueue = queue
        if let queue {
            ciContext = CIContext(mtlCommandQueue: queue, options: options)
        } else {
            ciContext = CIContext(options: options)
        }
    }

    /// Renders `image` (CI coordinates) into a tightly packed 8-bit sRGB RGBA buffer, top row
    /// first — the layout `photo-core` uses for `RenderedImageDto` / `compare_image_buffers`.
    func renderRGBA8(_ image: CIImage, width: Int, height: Int) -> Data {
        var data = Data(count: width * height * 4)
        data.withUnsafeMutableBytes { buffer in
            guard let base = buffer.baseAddress else { return }
            ciContext.render(
                image,
                toBitmap: base,
                rowBytes: width * 4,
                bounds: CGRect(x: image.extent.minX, y: image.extent.minY, width: CGFloat(width), height: CGFloat(height)),
                format: .RGBA8,
                colorSpace: sRGB
            )
        }
        return data
    }
}
