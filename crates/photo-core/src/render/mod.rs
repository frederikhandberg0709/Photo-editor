//! Authoritative non-destructive rendering and layer compositing engine for `photo-core`.
//!
//! Every platform exports identical pixels by running this deterministic CPU pipeline:
//! 1. **Stage 1 — Source Geometry (`CropAndStraighten` + optional `max_long_edge`):**
//!    Applies exact `quarter_turns`, clamps rotated crop bounds via [`compute_safe_crop_transform`]
//!    so straightening never exposes black triangles, and resamples with [`ResampleFilter`]
//!    (`Lanczos3` / `CatmullRom` / `Bilinear`).
//! 2. **Stage 2 — Canonical Light & Color (`LightAndColor`):**
//!    Executes deterministic linear-light White Balance, EV Exposure, perceptual-luma-weighted
//!    Highlights/Shadows recovery, sRGB encoding, and midpoint contrast.
//! 3. **Stage 3 — Overlay Layer Stack (`layers[1..]` bottom-to-top):**
//!    Honors `visible` and z-order for every [`LayerKind::BlurRegion`] (Gaussian blur masked by
//!    anti-aliased rounded-rectangle SDF) and [`LayerKind::PlacedImage`] (premultiplied alpha
//!    Source-Over compositing).
//!
//! See `crates/photo-core/RENDER_MATH.md` for the full mathematical specification used for
//! Metal / Core Image live-preview shader parity verification.

pub mod blur;
pub mod color;
pub mod geometry;
pub mod overlay;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::decoder::{DecodedImage, DecodedLinearImage, PixelFormat};
use crate::edit::PhotoEditGraph;
use crate::error::CoreError;
use crate::model::{CropAndStraighten, LayerKind};

pub use blur::{
    apply_blur_region, blur_region_mask_alpha, blur_sigma_for_intensity, rounded_rect_sdf,
    BLUR_MAX_SIGMA_RATIO, BLUR_SDF_AA_HALF_WIDTH,
};
pub use color::{
    apply_contrast_channel, apply_light_and_color_buffer, apply_light_and_color_linear,
    apply_light_and_color_linear_buffer, apply_light_and_color_srgb, compute_wb_gains,
    linear_to_srgb, smoothstep, srgb_to_linear, srgb_u8_to_linear_lut, LightColorUniforms,
    HIGHLIGHT_MASK_LOWER, HIGHLIGHT_SHADOW_EV_RANGE, LUMA_B, LUMA_G, LUMA_R,
    NEGATIVE_CONTRAST_SCALE, SHADOW_MASK_UPPER, WB_TEMP_STRENGTH, WB_TINT_STRENGTH,
};
pub use geometry::{
    apply_quarter_turns, compute_safe_crop_transform, resample_crop_and_straighten, ResampleFilter,
    SafeCropTransform,
};
pub use overlay::{
    composite_placed_image, FileOverlayAssetProvider, MemoryOverlayAssetProvider,
    OverlayAssetProvider, OverlayImage,
};

/// Options controlling how a photo edit graph is rendered to pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderOptions {
    /// Target interleaved 8-bit pixel layout (`Rgb8` for JPEG export, `Rgba8` for UI/GPU textures).
    pub pixel_format: PixelFormat,
    /// Optional target maximum long edge in pixels (never upscales beyond cropped resolution).
    pub max_long_edge: Option<u32>,
    /// High-quality resampling kernel for crop/straighten/scaling (`Lanczos3` by default).
    pub resample_filter: ResampleFilter,
    /// When `false`, renders the unedited source photo ("Before" comparison) while still honoring
    /// `pixel_format` and `max_long_edge`.
    pub apply_edits: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            pixel_format: PixelFormat::Rgb8,
            max_long_edge: None,
            resample_filter: ResampleFilter::Lanczos3,
            apply_edits: true,
        }
    }
}

impl RenderOptions {
    /// Full-resolution authoritative export preset (`Rgb8`, `Lanczos3`, edits enabled).
    pub const fn full_resolution_export(max_long_edge: Option<u32>) -> Self {
        Self {
            pixel_format: PixelFormat::Rgb8,
            max_long_edge,
            resample_filter: ResampleFilter::Lanczos3,
            apply_edits: true,
        }
    }

    /// Interactive preview / parity preset (`Rgba8`, `CatmullRom`, edits enabled).
    pub const fn preview(max_long_edge: Option<u32>) -> Self {
        Self {
            pixel_format: PixelFormat::Rgba8,
            max_long_edge,
            resample_filter: ResampleFilter::CatmullRom,
            apply_edits: true,
        }
    }
}

/// Deterministic rendered image output produced by `photo-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedImage {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub pixels: Vec<u8>,
    pub icc_profile: Option<Vec<u8>>,
    /// Number of visible overlay layers (`BlurRegion` + `PlacedImage`) composited into this frame.
    pub applied_overlay_count: u32,
}

impl RenderedImage {
    /// Computes the deterministic lowercase hex SHA-256 digest of the rendered pixel buffer.
    pub fn sha256_hex(&self) -> String {
        sha256_hex(&self.pixels)
    }

    /// Encodes this rendered image as an 8-bit RGB JPEG at `quality` (`1..=100`).
    pub fn encode_jpeg(&self, quality: u8) -> Result<Vec<u8>, CoreError> {
        DecodedImage {
            width: self.width,
            height: self.height,
            pixel_format: self.pixel_format,
            pixels: self.pixels.clone(),
            original_width: self.width,
            original_height: self.height,
            exif_orientation: 1,
            icc_profile: self.icc_profile.clone(),
            used_embedded_preview: false,
        }
        .encode_jpeg(quality)
    }
}

/// Quantitative comparison metrics between two rendered buffers (for golden & GPU shader parity).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImageParityMetrics {
    /// Peak Signal-to-Noise Ratio in decibels (`f64::INFINITY` when buffers match identically).
    pub psnr_db: f64,
    /// Mean perceptual CIE76 Lab ΔE across all pixels (`0.0` when identical; `< 1.0` imperceptible).
    pub mean_delta_e: f64,
    /// Maximum per-pixel CIE76 Lab ΔE observed across the image.
    pub max_delta_e: f64,
    /// Maximum absolute per-channel 8-bit difference (`0..=255`).
    pub max_channel_diff: u8,
    /// `true` iff every RGB/RGBA byte matches identically.
    pub exact_match: bool,
}

/// Renders an oriented 8-bit [`DecodedImage`] through `edit_graph` according to `options`.
pub fn render_decoded_image(
    source: &DecodedImage,
    edit_graph: &PhotoEditGraph,
    options: &RenderOptions,
    asset_provider: Option<&dyn OverlayAssetProvider>,
) -> Result<RenderedImage, CoreError> {
    render_decoded_image_cancellable(source, edit_graph, options, asset_provider, None)
}

/// Cancellable variant of [`render_decoded_image`].
pub fn render_decoded_image_cancellable(
    source: &DecodedImage,
    edit_graph: &PhotoEditGraph,
    options: &RenderOptions,
    asset_provider: Option<&dyn OverlayAssetProvider>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<RenderedImage, CoreError> {
    check_cancelled(cancel)?;
    if source.width == 0 || source.height == 0 {
        return Err(CoreError::InvalidArgument(
            "cannot render image with zero dimensions".to_string(),
        ));
    }
    let expected = (source.width as usize)
        .checked_mul(source.height as usize)
        .and_then(|px| px.checked_mul(source.pixel_format.bytes_per_pixel()))
        .ok_or_else(|| CoreError::InvalidArgument("source buffer dimensions overflow".to_string()))?;
    if source.pixels.len() != expected {
        return Err(CoreError::InvalidArgument(format!(
            "source pixel buffer length mismatch: expected {expected}, got {}",
            source.pixels.len()
        )));
    }

    // Ensure source pixels are in the target pixel format so every stage works in place without
    // redundant full-frame conversions.
    let converted_holder: DecodedImage;
    let working_source: &DecodedImage = if source.pixel_format == options.pixel_format {
        source
    } else {
        converted_holder = source.to_pixel_format(options.pixel_format);
        &converted_holder
    };

    let effective_graph = if options.apply_edits {
        edit_graph.clone().sanitized()
    } else {
        PhotoEditGraph::new()
    };
    let adjustments = effective_graph.source_adjustments();

    // Stage 1: Crop & Straighten (+ optional max_long_edge resample).
    check_cancelled(cancel)?;
    let (canvas_w, canvas_h, mut canvas, _transform) = resample_crop_and_straighten(
        &working_source.pixels,
        working_source.width,
        working_source.height,
        options.pixel_format,
        adjustments.geometry,
        options.max_long_edge,
        options.resample_filter,
    );

    // Stage 2: Canonical Light & Color pipeline.
    check_cancelled(cancel)?;
    if options.apply_edits {
        apply_light_and_color_buffer(
            &mut canvas,
            options.pixel_format,
            adjustments.light_and_color,
        );
    }

    // Stage 3: Overlay Layer Stack (bottom-to-top z-order).
    let mut applied_overlay_count = 0u32;
    if options.apply_edits {
        for layer in effective_graph.overlay_layers() {
            check_cancelled(cancel)?;
            if !layer.visible {
                continue;
            }
            match &layer.kind {
                LayerKind::SourcePhoto(_) => {}
                LayerKind::BlurRegion(blur) => {
                    apply_blur_region(&mut canvas, canvas_w, canvas_h, options.pixel_format, blur);
                    applied_overlay_count += 1;
                }
                LayerKind::PlacedImage(placed) => {
                    if placed.opacity <= 0.0 {
                        continue;
                    }
                    let provider = asset_provider.ok_or_else(|| {
                        CoreError::NotFound(format!(
                            "no overlay asset provider available to load '{}'",
                            placed.asset_path
                        ))
                    })?;
                    let overlay_img = provider.load_overlay(&placed.asset_path)?;
                    composite_placed_image(
                        &mut canvas,
                        canvas_w,
                        canvas_h,
                        options.pixel_format,
                        placed,
                        &overlay_img,
                    );
                    applied_overlay_count += 1;
                }
            }
        }
    }

    Ok(RenderedImage {
        width: canvas_w,
        height: canvas_h,
        pixel_format: options.pixel_format,
        pixels: canvas,
        icc_profile: working_source.icc_profile.clone(),
        applied_overlay_count,
    })
}

/// Renders an oriented linear `f32` RAW buffer ([`DecodedLinearImage`]) directly through the
/// canonical Light & Color pipeline (retaining full linear highlight headroom), followed by
/// Crop & Straighten and the overlay layer stack.
pub fn render_linear_image(
    source: &DecodedLinearImage,
    edit_graph: &PhotoEditGraph,
    options: &RenderOptions,
    asset_provider: Option<&dyn OverlayAssetProvider>,
) -> Result<RenderedImage, CoreError> {
    if source.width == 0 || source.height == 0 {
        return Err(CoreError::InvalidArgument(
            "cannot render linear image with zero dimensions".to_string(),
        ));
    }
    let expected = (source.width as usize)
        .checked_mul(source.height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| CoreError::InvalidArgument("linear source dimensions overflow".to_string()))?;
    if source.pixels.len() != expected {
        return Err(CoreError::InvalidArgument(format!(
            "linear pixel buffer length mismatch: expected {expected}, got {}",
            source.pixels.len()
        )));
    }

    let effective_graph = if options.apply_edits {
        edit_graph.clone().sanitized()
    } else {
        PhotoEditGraph::new()
    };
    let adjustments = effective_graph.source_adjustments();

    // Develop linear RAW pixels directly through canonical Light & Color to preserve full
    // floating-point HDR highlight recovery headroom before 8-bit quantization.
    let graded_pixels = apply_light_and_color_linear_buffer(
        &source.pixels,
        options.pixel_format,
        if options.apply_edits {
            adjustments.light_and_color
        } else {
            Default::default()
        },
    );

    // Run geometry + overlays using a graph with identity Light & Color (already applied linearly).
    let mut post_color_graph = effective_graph;
    post_color_graph.set_light_and_color(Default::default());

    let intermediate = DecodedImage {
        width: source.width,
        height: source.height,
        pixel_format: options.pixel_format,
        pixels: graded_pixels,
        original_width: source.width,
        original_height: source.height,
        exif_orientation: source.exif_orientation,
        icc_profile: source.icc_profile.clone(),
        used_embedded_preview: false,
    };

    render_decoded_image(&intermediate, &post_color_graph, options, asset_provider)
}

/// Computes lowercase hex SHA-256 digest of arbitrary bytes (for golden snapshot assertions).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Computes PSNR (dB), mean/max CIE76 ΔE, and max channel difference between two identically-sized
/// 8-bit RGB or RGBA buffers.
///
/// Designed for both golden reference tests and automated iOS Metal / Core Image shader parity
/// verification.
pub fn compare_image_buffers(
    width: u32,
    height: u32,
    pixel_format: PixelFormat,
    pixels_a: &[u8],
    pixels_b: &[u8],
) -> Result<ImageParityMetrics, CoreError> {
    let bpp = pixel_format.bytes_per_pixel();
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(bpp))
        .ok_or_else(|| CoreError::InvalidArgument("image dimensions overflow".to_string()))?;
    if pixels_a.len() != expected || pixels_b.len() != expected {
        return Err(CoreError::InvalidArgument(format!(
            "buffer length mismatch for {width}x{height} {pixel_format:?}: expected {expected}, got {} and {}",
            pixels_a.len(),
            pixels_b.len()
        )));
    }
    if expected == 0 {
        return Ok(ImageParityMetrics {
            psnr_db: f64::INFINITY,
            mean_delta_e: 0.0,
            max_delta_e: 0.0,
            max_channel_diff: 0,
            exact_match: true,
        });
    }

    let lut = srgb_u8_to_linear_lut();
    let mut sq_err_sum = 0.0f64;
    let mut delta_e_sum = 0.0f64;
    let mut max_delta_e = 0.0f64;
    let mut max_channel_diff = 0u8;
    let mut exact_match = true;

    for (a, b) in pixels_a.chunks_exact(bpp).zip(pixels_b.chunks_exact(bpp)) {
        for c in 0..bpp {
            let diff = a[c].abs_diff(b[c]);
            if diff != 0 {
                exact_match = false;
                if diff > max_channel_diff {
                    max_channel_diff = diff;
                }
            }
            if c < 3 {
                let d = a[c] as f64 - b[c] as f64;
                sq_err_sum += d * d;
            }
        }

        if a[0] != b[0] || a[1] != b[1] || a[2] != b[2] {
            let lab_a = linear_rgb_to_lab(lut[a[0] as usize], lut[a[1] as usize], lut[a[2] as usize]);
            let lab_b = linear_rgb_to_lab(lut[b[0] as usize], lut[b[1] as usize], lut[b[2] as usize]);
            let dl = lab_a[0] - lab_b[0];
            let da = lab_a[1] - lab_b[1];
            let db = lab_a[2] - lab_b[2];
            let de = (dl * dl + da * da + db * db).sqrt();
            delta_e_sum += de;
            if de > max_delta_e {
                max_delta_e = de;
            }
        }
    }

    let pixel_count = (width as usize * height as usize) as f64;
    let mse = sq_err_sum / (pixel_count * 3.0);
    let psnr_db = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * ((255.0_f64 * 255.0) / mse).log10()
    };

    Ok(ImageParityMetrics {
        psnr_db,
        mean_delta_e: delta_e_sum / pixel_count,
        max_delta_e,
        max_channel_diff,
        exact_match,
    })
}

/// Converts linear sRGB `[0, 1]^3` to CIE L*a*b* (D65 illuminant) for CIE76 ΔE calculation.
#[inline]
fn linear_rgb_to_lab(r: f32, g: f32, b: f32) -> [f64; 3] {
    let r = r as f64;
    let g = g as f64;
    let b = b as f64;
    // IEC 61966-2-1 sRGB -> CIE XYZ (D65)
    let x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) / 1.08883;

    let f = |t: f64| -> f64 {
        const EPSILON: f64 = 216.0 / 24389.0; // (6/29)^3
        const KAPPA: f64 = 24389.0 / 27.0;
        if t > EPSILON {
            t.cbrt()
        } else {
            (KAPPA * t + 16.0) / 116.0
        }
    };

    let fx = f(x);
    let fy = f(y);
    let fz = f(z);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

#[inline]
fn check_cancelled(cancel: Option<&Arc<AtomicBool>>) -> Result<(), CoreError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(CoreError::Cancelled);
    }
    Ok(())
}

/// Convenience helper computing safe crop bounds for arbitrary source dimensions.
pub fn safe_crop_bounds(
    source_width: u32,
    source_height: u32,
    geometry: CropAndStraighten,
) -> SafeCropTransform {
    compute_safe_crop_transform(source_width, source_height, geometry)
}
