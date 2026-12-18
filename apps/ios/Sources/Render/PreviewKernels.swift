import CoreImage
import Foundation

/// Swift mirror of `photo-core`'s `LightColorUniforms` (`crates/photo-core/src/render/color.rs`).
///
/// These are the canonical constants and precomputed uniforms from `RENDER_MATH.md` §2; the
/// GPU kernel and the LUT fallback both evaluate them so the live preview matches the
/// authoritative Rust export.
struct LightColorUniforms: Equatable {
    static let lumaR: Float = 0.2126
    static let lumaG: Float = 0.7152
    static let lumaB: Float = 0.0722
    static let wbTempStrength: Float = 0.35
    static let wbTintStrength: Float = 0.25
    static let highlightShadowEVRange: Float = 1.5
    static let shadowMaskUpper: Float = 0.65
    static let highlightMaskLower: Float = 0.35
    static let negativeContrastScale: Float = 0.75

    /// White balance × exposure, per channel (linear RGB).
    let gainR: Float
    let gainG: Float
    let gainB: Float
    let highlights: Float
    let shadows: Float
    let contrast: Float
    let contrastGamma: Float
    let contrastNegativeSlope: Float
    let isIdentity: Bool

    init(_ params: LightAndColorDto) {
        let exposure = params.exposureEv.clamped(-5, 5)
        let contrast = params.contrast.clamped(-1, 1)
        let highlights = params.highlights.clamped(-1, 1)
        let shadows = params.shadows.clamped(-1, 1)
        let temperature = params.temperature.clamped(-1, 1)
        let tint = params.tint.clamped(-1, 1)

        isIdentity = exposure == 0 && contrast == 0 && highlights == 0 && shadows == 0 && temperature == 0 && tint == 0
        var wb: (Float, Float, Float) = (1, 1, 1)
        if temperature != 0 || tint != 0 {
            let rawR = expf(Self.wbTempStrength * temperature + 0.5 * Self.wbTintStrength * tint)
            let rawG = expf(-0.5 * Self.wbTintStrength * tint)
            let rawB = expf(-Self.wbTempStrength * temperature + 0.5 * Self.wbTintStrength * tint)
            let luma = Self.lumaR * rawR + Self.lumaG * rawG + Self.lumaB * rawB
            wb = (rawR / luma, rawG / luma, rawB / luma)
        }
        let exposureScale = powf(2, exposure)
        gainR = wb.0 * exposureScale
        gainG = wb.1 * exposureScale
        gainB = wb.2 * exposureScale
        self.highlights = highlights
        self.shadows = shadows
        self.contrast = contrast
        contrastGamma = contrast > 0 ? powf(2, contrast) : 1
        contrastNegativeSlope = contrast < 0 ? 1 + Self.negativeContrastScale * contrast : 1
    }

    // MARK: CPU reference (LUT fallback & tests)

    static func srgbToLinear(_ s: Float) -> Float {
        let c = s.clamped(0, 1)
        return c <= 0.04045 ? c / 12.92 : powf((c + 0.055) / 1.055, 2.4)
    }

    static func linearToSRGB(_ l: Float) -> Float {
        let c = l.clamped(0, 1)
        return c <= 0.0031308 ? 12.92 * c : 1.055 * powf(c, 1 / 2.4) - 0.055
    }

    static func smoothstep(_ edge0: Float, _ edge1: Float, _ x: Float) -> Float {
        let t = ((x - edge0) / (edge1 - edge0)).clamped(0, 1)
        return t * t * (3 - 2 * t)
    }

    func contrastChannel(_ x: Float) -> Float {
        let c = x.clamped(0, 1)
        if contrast > 0 {
            return c <= 0.5 ? 0.5 * powf(2 * c, contrastGamma) : 1 - 0.5 * powf(2 * (1 - c), contrastGamma)
        } else if contrast < 0 {
            return (0.5 + (c - 0.5) * contrastNegativeSlope).clamped(0, 1)
        }
        return c
    }

    /// Full Stage 2 on one sRGB-encoded pixel, returning sRGB-encoded output.
    func apply(r: Float, g: Float, b: Float) -> (Float, Float, Float) {
        var lr = max(Self.srgbToLinear(r), 0) * gainR
        var lg = max(Self.srgbToLinear(g), 0) * gainG
        var lb = max(Self.srgbToLinear(b), 0) * gainB
        if highlights != 0 || shadows != 0 {
            let luma = max(Self.lumaR * lr + Self.lumaG * lg + Self.lumaB * lb, 0)
            let perceptual = luma >= 1 ? 1 : Self.linearToSRGB(luma)
            let st = 1 - Self.smoothstep(0, Self.shadowMaskUpper, perceptual)
            let ht = Self.smoothstep(Self.highlightMaskLower, 1, perceptual)
            let deltaEV = Self.highlightShadowEVRange * (shadows * st * st + highlights * ht * ht)
            let scale = powf(2, deltaEV)
            lr *= scale
            lg *= scale
            lb *= scale
        }
        return (
            contrastChannel(Self.linearToSRGB(lr)),
            contrastChannel(Self.linearToSRGB(lg)),
            contrastChannel(Self.linearToSRGB(lb))
        )
    }
}

/// Core Image kernels for the live Edit preview, compiled at runtime from Metal source
/// (`CIKernel.kernels(withMetalString:)`) so the project needs no offline Metal toolchain.
///
/// GPUs without dynamic-library support fall back to an exact-math 3D LUT for Light & Color and
/// `CIRoundedRectangleGenerator` for blur masks.
enum PreviewKernels {
    static let metalSource = """
    #include <CoreImage/CoreImage.h>
    using namespace metal;

    static float pe_srgb_to_linear(float s) {
        float c = clamp(s, 0.0f, 1.0f);
        return (c <= 0.04045f) ? (c / 12.92f) : pow((c + 0.055f) / 1.055f, 2.4f);
    }

    static float pe_linear_to_srgb(float l) {
        float c = clamp(l, 0.0f, 1.0f);
        return (c <= 0.0031308f) ? (12.92f * c) : (1.055f * pow(c, 1.0f / 2.4f) - 0.055f);
    }

    static float pe_contrast(float x, float contrast, float gammaValue, float negativeSlope) {
        float c = clamp(x, 0.0f, 1.0f);
        if (contrast > 0.0f) {
            return (c <= 0.5f) ? 0.5f * pow(2.0f * c, gammaValue) : 1.0f - 0.5f * pow(2.0f * (1.0f - c), gammaValue);
        } else if (contrast < 0.0f) {
            return clamp(0.5f + (c - 0.5f) * negativeSlope, 0.0f, 1.0f);
        }
        return c;
    }

    extern "C" {

    // RENDER_MATH.md §2 — gains = white balance x exposure (linear),
    // tone = (highlights, shadows, contrast, 2^contrast), negativeSlope = 1 + 0.75 * contrast.
    [[stitchable]] float4 peLightAndColor(coreimage::sample_t s, float4 gains, float4 tone, float negativeSlope) {
        float alpha = s.a;
        float3 rgb = alpha > 0.0f ? s.rgb / alpha : float3(0.0f);
        float3 lin = float3(pe_srgb_to_linear(rgb.r), pe_srgb_to_linear(rgb.g), pe_srgb_to_linear(rgb.b));
        lin = max(lin, 0.0f) * gains.rgb;

        if (tone.x != 0.0f || tone.y != 0.0f) {
            float Y = max(dot(lin, float3(0.2126f, 0.7152f, 0.0722f)), 0.0f);
            float p = (Y >= 1.0f) ? 1.0f : pe_linear_to_srgb(Y);
            float st = 1.0f - smoothstep(0.0f, 0.65f, p);
            float ht = smoothstep(0.35f, 1.0f, p);
            float deltaEV = 1.5f * (tone.y * st * st + tone.x * ht * ht);
            lin *= exp2(deltaEV);
        }

        float3 srgb = float3(pe_linear_to_srgb(lin.r), pe_linear_to_srgb(lin.g), pe_linear_to_srgb(lin.b));
        srgb = float3(
            pe_contrast(srgb.r, tone.z, tone.w, negativeSlope),
            pe_contrast(srgb.g, tone.z, tone.w, negativeSlope),
            pe_contrast(srgb.b, tone.z, tone.w, negativeSlope)
        );
        return float4(srgb * alpha, alpha);
    }

    // RENDER_MATH.md §3.1 — anti-aliased rounded-rectangle SDF mask in CI (y-up) pixel space.
    // geometry = (centerX, centerY, halfWidth, halfHeight), shape = (cornerRadius, cos, sin, isOval).
    [[stitchable]] float4 peRoundedRectMask(float4 geometry, float4 shape, coreimage::destination dest) {
        float2 d = dest.coord() - geometry.xy;
        float lx = d.x * shape.y + d.y * shape.z;
        float ly = -d.x * shape.z + d.y * shape.y;
        float2 q = abs(float2(lx, ly)) - (geometry.zw - shape.x);
        float dist = length(max(q, 0.0f)) + min(max(q.x, q.y), 0.0f) - shape.x;
        if (shape.w > 0.5f) {
            float2 uv = float2(lx, ly) / geometry.zw;
            dist = (dot(uv, uv) - 1.0f) / max(2.0f * length(uv / geometry.zw), 1e-8f);
        }
        float a = 1.0f - smoothstep(-0.75f, 0.75f, dist);
        return float4(a, a, a, a);
    }

    }
    """

    private static let kernels: (lightAndColor: CIColorKernel, roundedRectMask: CIColorKernel)? = {
        guard RenderContext.shared.device?.supportsDynamicLibraries == true,
              let compiled = try? CIKernel.kernels(withMetalString: metalSource)
        else { return nil }
        let byName = Dictionary(compiled.map { ($0.name, $0) }, uniquingKeysWith: { first, _ in first })
        guard let light = byName["peLightAndColor"] as? CIColorKernel,
              let mask = byName["peRoundedRectMask"] as? CIColorKernel
        else { return nil }
        return (light, mask)
    }()

    /// `true` when the exact GPU kernels compiled (otherwise the LUT / generator fallbacks run).
    static var usesMetalKernels: Bool { kernels != nil }

    // MARK: Light & Color

    static func applyLightAndColor(_ image: CIImage, _ params: LightAndColorDto) -> CIImage {
        let uniforms = LightColorUniforms(params)
        guard !uniforms.isIdentity else { return image }
        if let kernel = kernels?.lightAndColor {
            let output = kernel.apply(extent: image.extent, arguments: [
                image,
                CIVector(x: CGFloat(uniforms.gainR), y: CGFloat(uniforms.gainG), z: CGFloat(uniforms.gainB), w: 1),
                CIVector(x: CGFloat(uniforms.highlights), y: CGFloat(uniforms.shadows), z: CGFloat(uniforms.contrast), w: CGFloat(uniforms.contrastGamma)),
                Float(uniforms.contrastNegativeSlope),
            ])
            if let output { return output }
        }
        return image.applyingFilter("CIColorCube", parameters: [
            "inputCubeDimension": LightColorLUT.dimension,
            "inputCubeData": LightColorLUT.shared.data(for: uniforms),
        ])
    }

    // MARK: Rounded-rect mask

    /// Mask (white = inside) for a rounded rectangle centred at `center` (CI pixel space, y-up),
    /// rotated by `rotationDeg` clockwise as seen on screen, evaluated over `extent`.
    static func blurMask(oval: Bool, center: CGPoint, halfSize: CGSize, cornerRadius: CGFloat, rotationDeg: CGFloat, extent: CGRect) -> CIImage {
        let phi = rotationDeg * .pi / 180
        if let kernel = kernels?.roundedRectMask,
           let mask = kernel.apply(extent: extent, arguments: [
               CIVector(x: center.x, y: center.y, z: halfSize.width, w: halfSize.height),
               // Clockwise on screen (y-down) is a negative angle in CI's y-up space.
               CIVector(x: cornerRadius, y: cos(phi), z: -sin(phi), w: oval ? 1 : 0),
           ]) {
            return mask
        }
        // Scale a circular generator for a true ellipse on devices without Metal kernels.
        let width = oval ? halfSize.height : halfSize.width
        let rect = CGRect(x: -width, y: -halfSize.height, width: width * 2, height: halfSize.height * 2)
        let generated = CIFilter(name: "CIRoundedRectangleGenerator", parameters: [
            "inputExtent": CIVector(cgRect: rect),
            "inputRadius": oval ? width : cornerRadius,
            "inputColor": CIColor.white,
        ])?.outputImage ?? CIImage(color: .white).cropped(to: rect)
        return generated.transformed(by: CGAffineTransform(scaleX: halfSize.width / width, y: 1))
            .transformed(by: CGAffineTransform(rotationAngle: -phi).concatenating(CGAffineTransform(translationX: center.x, y: center.y)))
            .cropped(to: extent)
    }
}

/// Exact-math Light & Color 3D LUT for GPUs without runtime Metal kernels (cached per setting).
final class LightColorLUT {
    static let shared = LightColorLUT()
    static let dimension = 33

    private let lock = NSLock()
    private var cached: (LightColorUniforms, Data)?

    func data(for uniforms: LightColorUniforms) -> Data {
        lock.lock()
        defer { lock.unlock() }
        if let cached, cached.0 == uniforms { return cached.1 }
        let n = Self.dimension
        var values = [Float](repeating: 1, count: n * n * n * 4)
        let step = 1 / Float(n - 1)
        for b in 0..<n {
            for g in 0..<n {
                for r in 0..<n {
                    let out = uniforms.apply(r: Float(r) * step, g: Float(g) * step, b: Float(b) * step)
                    let index = ((b * n + g) * n + r) * 4
                    values[index] = out.0
                    values[index + 1] = out.1
                    values[index + 2] = out.2
                }
            }
        }
        let data = values.withUnsafeBufferPointer { Data(buffer: $0) }
        cached = (uniforms, data)
        return data
    }
}

extension Comparable {
    func clamped(_ lower: Self, _ upper: Self) -> Self {
        min(max(self, lower), upper)
    }
}
