//! Canonical deterministic Light & Color tone/color pipeline.
//!
//! All formulas in this module are specified in `crates/photo-core/RENDER_MATH.md` so hardware
//! shaders (Apple Metal / Core Image, Qt RHI, Vulkan) can reproduce `photo-core`'s authoritative
//! CPU export output within tight PSNR / mean ΔE tolerances.
//!
//! # Stage Order
//! 1. **sRGB EOTF** (`srgb_to_linear`) — convert encoded `[0, 1]` sRGB channels to scene-referred linear light.
//! 2. **White Balance (`temperature`, `tint`)** — luminance-preserving Rec. 709 diagonal gains in linear RGB.
//! 3. **Exposure (`exposure_ev`)** — physically exact EV stop multiplier `2^exposure_ev` in linear RGB.
//! 4. **Highlights & Shadows (`highlights`, `shadows`)** — smooth perceptual-luma-weighted EV scaling
//!    in linear RGB, preserving chromaticity and HDR highlight headroom before display clamp.
//! 5. **Display Clamp & sRGB OETF** (`linear_to_srgb`) — clamp linear channels to `[0, 1]` and encode to sRGB.
//! 6. **Contrast (`contrast`)** — midpoint-`0.5` symmetric S-curve boost (`contrast > 0`) or linear
//!    attenuation toward `0.5` (`contrast < 0`) in perceptual sRGB space.

use std::sync::OnceLock;

use crate::decoder::PixelFormat;
use crate::model::LightAndColor;

/// Rec. 709 / sRGB linear luminance weights.
pub const LUMA_R: f32 = 0.2126;
pub const LUMA_G: f32 = 0.7152;
pub const LUMA_B: f32 = 0.0722;

/// Log-space white-balance strength for temperature (`-1.0..=1.0`).
pub const WB_TEMP_STRENGTH: f32 = 0.35;

/// Log-space white-balance strength for green-magenta tint (`-1.0..=1.0`).
pub const WB_TINT_STRENGTH: f32 = 0.25;

/// Maximum EV shift contributed by `highlights` or `shadows` at `±1.0`.
pub const HIGHLIGHT_SHADOW_EV_RANGE: f32 = 1.5;

/// Upper perceptual-luma threshold where shadow lift weight reaches `0.0`.
pub const SHADOW_MASK_UPPER: f32 = 0.65;

/// Lower perceptual-luma threshold where highlight recovery weight rises above `0.0`.
pub const HIGHLIGHT_MASK_LOWER: f32 = 0.35;

/// Contrast attenuation factor for negative contrast (`-1.0..0.0`).
pub const NEGATIVE_CONTRAST_SCALE: f32 = 0.75;

/// Precomputed deterministic parameters derived from `LightAndColor`.
///
/// Mirrors the exact uniform buffer layout expected by GPU preview shaders.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightColorUniforms {
    pub wb_gain_r: f32,
    pub wb_gain_g: f32,
    pub wb_gain_b: f32,
    pub exposure_scale: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub contrast: f32,
    /// Precomputed exponent `2^contrast` used when `contrast > 0.0`.
    pub contrast_gamma: f32,
    /// Precomputed linear slope `1.0 + 0.75 * contrast` used when `contrast < 0.0`.
    pub contrast_neg_slope: f32,
    pub has_highlights_or_shadows: bool,
    pub has_contrast: bool,
    pub is_identity: bool,
}

impl LightColorUniforms {
    /// Builds canonical shader/CPU uniforms from sanitized `LightAndColor` parameters.
    pub fn from_params(raw: LightAndColor) -> Self {
        let p = raw.sanitized();
        let is_identity = p.exposure_ev == 0.0
            && p.contrast == 0.0
            && p.highlights == 0.0
            && p.shadows == 0.0
            && p.temperature == 0.0
            && p.tint == 0.0;

        let (wb_gain_r, wb_gain_g, wb_gain_b) = compute_wb_gains(p.temperature, p.tint);
        let exposure_scale = 2.0_f32.powf(p.exposure_ev);
        let contrast_gamma = if p.contrast > 0.0 {
            2.0_f32.powf(p.contrast)
        } else {
            1.0
        };
        let contrast_neg_slope = if p.contrast < 0.0 {
            1.0 + NEGATIVE_CONTRAST_SCALE * p.contrast
        } else {
            1.0
        };

        Self {
            wb_gain_r,
            wb_gain_g,
            wb_gain_b,
            exposure_scale,
            highlights: p.highlights,
            shadows: p.shadows,
            contrast: p.contrast,
            contrast_gamma,
            contrast_neg_slope,
            has_highlights_or_shadows: p.highlights != 0.0 || p.shadows != 0.0,
            has_contrast: p.contrast != 0.0,
            is_identity,
        }
    }
}

/// Computes luminance-preserving Rec. 709 white balance channel gains in linear RGB.
#[inline]
pub fn compute_wb_gains(temperature: f32, tint: f32) -> (f32, f32, f32) {
    if temperature == 0.0 && tint == 0.0 {
        return (1.0, 1.0, 1.0);
    }
    let raw_r = (WB_TEMP_STRENGTH * temperature + 0.5 * WB_TINT_STRENGTH * tint).exp();
    let raw_g = (-0.5 * WB_TINT_STRENGTH * tint).exp();
    let raw_b = (-WB_TEMP_STRENGTH * temperature + 0.5 * WB_TINT_STRENGTH * tint).exp();
    let luma = LUMA_R * raw_r + LUMA_G * raw_g + LUMA_B * raw_b;
    (raw_r / luma, raw_g / luma, raw_b / luma)
}

/// IEC 61966-2-1 sRGB EOTF: converts encoded sRGB `[0.0, 1.0]` to linear light `[0.0, 1.0]`.
#[inline]
pub fn srgb_to_linear(s: f32) -> f32 {
    let c = s.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// IEC 61966-2-1 sRGB OETF: converts linear light `[0.0, 1.0]` to encoded sRGB `[0.0, 1.0]`.
#[inline]
pub fn linear_to_srgb(l: f32) -> f32 {
    let c = l.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Returns a 256-entry exact lookup table mapping 8-bit sRGB bytes to linear `f32`.
#[inline]
pub fn srgb_u8_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = srgb_to_linear(i as f32 / 255.0);
        }
        table
    })
}

/// Standard Hermite smoothstep on `[edge0, edge1]`.
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Applies canonical contrast in perceptual sRGB space (`[0.0, 1.0]`).
#[inline]
pub fn apply_contrast_channel(x: f32, uniforms: &LightColorUniforms) -> f32 {
    let c = x.clamp(0.0, 1.0);
    if uniforms.contrast > 0.0 {
        if c <= 0.5 {
            0.5 * (2.0 * c).powf(uniforms.contrast_gamma)
        } else {
            1.0 - 0.5 * (2.0 * (1.0 - c)).powf(uniforms.contrast_gamma)
        }
    } else if uniforms.contrast < 0.0 {
        (0.5 + (c - 0.5) * uniforms.contrast_neg_slope).clamp(0.0, 1.0)
    } else {
        c
    }
}

/// Evaluates the full canonical Light & Color pipeline on a single linear RGB triplet,
/// returning encoded sRGB `[0.0, 1.0]`.
#[inline]
pub fn apply_light_and_color_linear(
    r: f32,
    g: f32,
    b: f32,
    uniforms: &LightColorUniforms,
) -> [f32; 3] {
    // Stage 1 + 2: White balance + Exposure (combined linear scale per channel).
    let mut lr = r.max(0.0) * uniforms.wb_gain_r * uniforms.exposure_scale;
    let mut lg = g.max(0.0) * uniforms.wb_gain_g * uniforms.exposure_scale;
    let mut lb = b.max(0.0) * uniforms.wb_gain_b * uniforms.exposure_scale;

    // Stage 3: Highlights recovery & Shadows lift (chromaticity-preserving EV scale).
    if uniforms.has_highlights_or_shadows {
        let luma = (LUMA_R * lr + LUMA_G * lg + LUMA_B * lb).max(0.0);
        let perceptual_luma = if luma >= 1.0 {
            1.0
        } else {
            linear_to_srgb(luma)
        };

        let s_t = 1.0 - smoothstep(0.0, SHADOW_MASK_UPPER, perceptual_luma);
        let w_shadows = s_t * s_t;

        let h_t = smoothstep(HIGHLIGHT_MASK_LOWER, 1.0, perceptual_luma);
        let w_highlights = h_t * h_t;

        let delta_ev = HIGHLIGHT_SHADOW_EV_RANGE
            * (uniforms.shadows * w_shadows + uniforms.highlights * w_highlights);
        if delta_ev != 0.0 {
            let scale = 2.0_f32.powf(delta_ev);
            lr *= scale;
            lg *= scale;
            lb *= scale;
        }
    }

    // Stage 4: Display clamp & sRGB OETF.
    let mut sr = linear_to_srgb(lr);
    let mut sg = linear_to_srgb(lg);
    let mut sb = linear_to_srgb(lb);

    // Stage 5: Perceptual sRGB contrast.
    if uniforms.has_contrast {
        sr = apply_contrast_channel(sr, uniforms);
        sg = apply_contrast_channel(sg, uniforms);
        sb = apply_contrast_channel(sb, uniforms);
    }

    [sr, sg, sb]
}

/// Evaluates the canonical Light & Color pipeline on a single encoded sRGB `[0.0, 1.0]` triplet.
#[inline]
pub fn apply_light_and_color_srgb(
    sr: f32,
    sg: f32,
    sb: f32,
    uniforms: &LightColorUniforms,
) -> [f32; 3] {
    if uniforms.is_identity {
        return [sr.clamp(0.0, 1.0), sg.clamp(0.0, 1.0), sb.clamp(0.0, 1.0)];
    }
    apply_light_and_color_linear(
        srgb_to_linear(sr),
        srgb_to_linear(sg),
        srgb_to_linear(sb),
        uniforms,
    )
}

#[inline]
pub(crate) fn srgb_f32_to_u8(v: f32) -> u8 {
    if !v.is_finite() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Applies `LightAndColor` in-place to an 8-bit interleaved RGB or RGBA sRGB pixel buffer.
///
/// Uses deterministic row-parallel execution across available CPU cores for large buffers while
/// producing bit-for-bit identical output regardless of thread count.
pub fn apply_light_and_color_buffer(
    pixels: &mut [u8],
    pixel_format: PixelFormat,
    params: LightAndColor,
) {
    let uniforms = LightColorUniforms::from_params(params);
    if uniforms.is_identity || pixels.is_empty() {
        return;
    }

    let bpp = pixel_format.bytes_per_pixel();
    let total_pixels = pixels.len() / bpp;
    let lut = srgb_u8_to_linear_lut();

    let process_slice = |slice: &mut [u8]| {
        if bpp == 3 {
            for px in slice.chunks_exact_mut(3) {
                let [sr, sg, sb] = apply_light_and_color_linear(
                    lut[px[0] as usize],
                    lut[px[1] as usize],
                    lut[px[2] as usize],
                    &uniforms,
                );
                px[0] = srgb_f32_to_u8(sr);
                px[1] = srgb_f32_to_u8(sg);
                px[2] = srgb_f32_to_u8(sb);
            }
        } else {
            for px in slice.chunks_exact_mut(4) {
                let [sr, sg, sb] = apply_light_and_color_linear(
                    lut[px[0] as usize],
                    lut[px[1] as usize],
                    lut[px[2] as usize],
                    &uniforms,
                );
                px[0] = srgb_f32_to_u8(sr);
                px[1] = srgb_f32_to_u8(sg);
                px[2] = srgb_f32_to_u8(sb);
            }
        }
    };

    let threads = worker_thread_count(total_pixels);
    if threads <= 1 {
        process_slice(pixels);
        return;
    }

    let pixels_per_chunk = total_pixels.div_ceil(threads);
    let bytes_per_chunk = pixels_per_chunk * bpp;

    std::thread::scope(|scope| {
        for chunk in pixels.chunks_mut(bytes_per_chunk) {
            scope.spawn(move || process_slice(chunk));
        }
    });
}

/// Applies `LightAndColor` to a linear `f32` RGB buffer (e.g. from `DecodedLinearImage`) and
/// outputs an encoded 8-bit sRGB buffer in `pixel_format`.
pub fn apply_light_and_color_linear_buffer(
    linear_rgb: &[f32],
    pixel_format: PixelFormat,
    params: LightAndColor,
) -> Vec<u8> {
    let uniforms = LightColorUniforms::from_params(params);
    let bpp = pixel_format.bytes_per_pixel();
    let total_pixels = linear_rgb.len() / 3;
    let mut out = vec![255u8; total_pixels * bpp];

    let process_pair = |src: &[f32], dst: &mut [u8]| {
        for (s, d) in src.chunks_exact(3).zip(dst.chunks_exact_mut(bpp)) {
            let [sr, sg, sb] = apply_light_and_color_linear(s[0], s[1], s[2], &uniforms);
            d[0] = srgb_f32_to_u8(sr);
            d[1] = srgb_f32_to_u8(sg);
            d[2] = srgb_f32_to_u8(sb);
        }
    };

    let threads = worker_thread_count(total_pixels);
    if threads <= 1 {
        process_pair(linear_rgb, &mut out);
        return out;
    }

    let pixels_per_chunk = total_pixels.div_ceil(threads);
    std::thread::scope(|scope| {
        for (src_chunk, dst_chunk) in linear_rgb
            .chunks(pixels_per_chunk * 3)
            .zip(out.chunks_mut(pixels_per_chunk * bpp))
        {
            scope.spawn(move || process_pair(src_chunk, dst_chunk));
        }
    });

    out
}

#[inline]
pub(crate) fn worker_thread_count(total_pixels: usize) -> usize {
    if total_pixels < 65_536 {
        return 1;
    }
    std::thread::available_parallelism()
        .map(|n| n.get().min(16))
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_linear_roundtrip_is_exact_for_all_256_values() {
        let lut = srgb_u8_to_linear_lut();
        for v in 0..=255u8 {
            let lin = lut[v as usize];
            assert!((lin - srgb_to_linear(v as f32 / 255.0)).abs() <= f32::EPSILON);
            let back = srgb_f32_to_u8(linear_to_srgb(lin));
            assert_eq!(back, v, "sRGB roundtrip mismatch at {v}");
        }
    }

    #[test]
    fn identity_uniforms_and_zero_math_produce_exact_roundtrip() {
        let mut uniforms = LightColorUniforms::from_params(LightAndColor::default());
        assert!(uniforms.is_identity);
        // Force full evaluation path even with zero sliders.
        uniforms.is_identity = false;
        let lut = srgb_u8_to_linear_lut();
        for v in 0..=255u8 {
            let lin = lut[v as usize];
            let [r, g, b] = apply_light_and_color_linear(lin, lin, lin, &uniforms);
            assert_eq!(srgb_f32_to_u8(r), v);
            assert_eq!(srgb_f32_to_u8(g), v);
            assert_eq!(srgb_f32_to_u8(b), v);
        }
    }

    #[test]
    fn white_balance_preserves_neutral_luminance_and_shifts_directionally() {
        let (wr, wg, wb) = compute_wb_gains(0.8, 0.0);
        let luma = LUMA_R * wr + LUMA_G * wg + LUMA_B * wb;
        assert!((luma - 1.0).abs() < 1e-6);
        assert!(wr > wb, "positive temperature must warm (R > B)");

        let (cr, _, cb) = compute_wb_gains(-0.8, 0.0);
        assert!(cb > cr, "negative temperature must cool (B > R)");

        let (mr, mg, mb) = compute_wb_gains(0.0, 0.8);
        assert!(mr > mg && mb > mg, "positive tint must shift toward magenta");

        let (gr, gg, gb) = compute_wb_gains(0.0, -0.8);
        assert!(gg > gr && gg > gb, "negative tint must shift toward green");
    }

    #[test]
    fn exposure_highlights_shadows_and_contrast_behave_monotonically() {
        // +1 EV doubles linear luminance on mid-gray.
        let mid_lin = srgb_to_linear(0.5);
        let u_plus1 = LightColorUniforms::from_params(LightAndColor {
            exposure_ev: 1.0,
            ..Default::default()
        });
        let [r_plus, _, _] = apply_light_and_color_linear(mid_lin, mid_lin, mid_lin, &u_plus1);
        assert!((srgb_to_linear(r_plus) - mid_lin * 2.0).abs() < 1e-4);

        // Shadows lift brightens dark pixel without moving bright highlight.
        let dark = srgb_to_linear(0.15);
        let bright = srgb_to_linear(0.85);
        let u_shad = LightColorUniforms::from_params(LightAndColor {
            shadows: 1.0,
            ..Default::default()
        });
        let [dark_lifted, _, _] = apply_light_and_color_linear(dark, dark, dark, &u_shad);
        let [bright_same, _, _] = apply_light_and_color_linear(bright, bright, bright, &u_shad);
        assert!(dark_lifted > 0.20, "shadows lift should brighten dark tone");
        assert!((bright_same - 0.85).abs() < 1e-5, "shadows lift must not alter bright highlight");

        // Highlights recovery pulls down overexposed HDR pixel without moving deep shadow.
        let u_high = LightColorUniforms::from_params(LightAndColor {
            exposure_ev: 1.0,
            highlights: -1.0,
            ..Default::default()
        });
        let [recovered, _, _] = apply_light_and_color_linear(0.8, 0.8, 0.8, &u_high);
        assert!(recovered < 0.99, "highlights recovery should recover HDR headroom > 1.0");

        let u_high_only = LightColorUniforms::from_params(LightAndColor {
            highlights: -1.0,
            ..Default::default()
        });
        let [dark_same, _, _] = apply_light_and_color_linear(dark, dark, dark, &u_high_only);
        assert!((dark_same - 0.15).abs() < 1e-5, "highlights recovery must not alter deep shadow");

        // Positive contrast pushes 0.25 down and 0.75 up while fixing 0.5.
        let u_con_pos = LightColorUniforms::from_params(LightAndColor {
            contrast: 0.8,
            ..Default::default()
        });
        assert!(apply_contrast_channel(0.25, &u_con_pos) < 0.25);
        assert!((apply_contrast_channel(0.5, &u_con_pos) - 0.5).abs() < 1e-6);
        assert!(apply_contrast_channel(0.75, &u_con_pos) > 0.75);

        // Negative contrast compresses both 0.25 and 0.75 toward 0.5.
        let u_con_neg = LightColorUniforms::from_params(LightAndColor {
            contrast: -0.8,
            ..Default::default()
        });
        assert!(apply_contrast_channel(0.25, &u_con_neg) > 0.25);
        assert!(apply_contrast_channel(0.75, &u_con_neg) < 0.75);
    }
}
