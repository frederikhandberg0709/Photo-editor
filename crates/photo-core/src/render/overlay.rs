//! Premultiplied alpha compositor for rotated and scaled `PlacedImage` overlays (logos, watermarks).
//!
//! # Compositing Contract
//! - Straight 8-bit RGBA overlay buffers are premultiplied into floating-point `[r*a, g*a, b*a, a]`
//!   **before** mipmap downsampling and rotated bilinear sampling, eliminating dark/white edge halos
//!   around transparent PNG artwork.
//! - Samples outside the overlay's `[0, W_o] x [0, H_o]` domain evaluate to `(0, 0, 0, 0)`, giving
//!   clean anti-aliased edges on rotated opaque overlays.
//! - Layer opacity scales all four premultiplied channels uniformly before Porter-Duff Source-Over
//!   compositing onto the canvas.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::decoder::PixelFormat;
use crate::edit::validate_asset_path;
use crate::error::CoreError;
use crate::model::PlacedImageLayer;
use crate::render::color::{srgb_f32_to_u8, worker_thread_count};

/// Decoded straight 8-bit RGBA overlay image (e.g. transparent PNG logo or JPEG watermark).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayImage {
    pub width: u32,
    pub height: u32,
    /// Straight interleaved 8-bit RGBA (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl OverlayImage {
    /// Decodes an overlay asset from raw PNG/JPEG/TIFF bytes into straight RGBA8.
    pub fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, CoreError> {
        if bytes.is_empty() {
            return Err(CoreError::Decode("overlay asset is empty".to_string()));
        }
        let rgba = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .map_err(|err| {
                    CoreError::Decode(format!("failed to inspect overlay asset: {err}"))
                })?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(16_384);
            limits.max_image_height = Some(16_384);
            limits.max_alloc = Some(128 * 1024 * 1024);
            reader.limits(limits);
            let img = reader.decode().map_err(|err| {
                CoreError::Decode(format!("failed to decode overlay asset: {err}"))
            })?;
            Ok::<_, CoreError>(img.to_rgba8())
        }))
        .map_err(|_| {
            CoreError::Decode("overlay asset decoder encountered malformed data".to_string())
        })??;
        Ok(Self {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        })
    }

    /// Loads and decodes an overlay asset file (PNG/JPEG/TIFF) from disk into straight RGBA8.
    pub fn from_file(path: &Path) -> Result<Self, CoreError> {
        if !path.is_file() {
            return Err(CoreError::MissingOverlayAsset {
                path: path.display().to_string(),
            });
        }
        let bytes = std::fs::read(path)?;
        Self::from_encoded_bytes(&bytes)
    }
}

/// Provider abstraction resolving `PlacedImageLayer::asset_path` to a decoded `OverlayImage`.
pub trait OverlayAssetProvider {
    fn load_overlay(&self, asset_path: &str) -> Result<OverlayImage, CoreError>;
}

/// Loads overlay assets from disk, resolving relative paths against an optional `project_dir`.
#[derive(Debug, Clone, Default)]
pub struct FileOverlayAssetProvider {
    project_dir: Option<PathBuf>,
}

impl FileOverlayAssetProvider {
    pub fn new(project_dir: Option<PathBuf>) -> Self {
        Self { project_dir }
    }

    /// Resolves `asset_path` safely on disk, rejecting path-traversal segments (`..`).
    pub fn resolve_path(&self, asset_path: &str) -> Result<PathBuf, CoreError> {
        let clean = validate_asset_path(asset_path)?;
        let candidate = PathBuf::from(&clean);
        if candidate.is_absolute() {
            return Ok(candidate);
        }
        if let Some(ref root) = self.project_dir {
            Ok(root.join(&candidate))
        } else {
            Ok(candidate)
        }
    }
}

impl OverlayAssetProvider for FileOverlayAssetProvider {
    fn load_overlay(&self, asset_path: &str) -> Result<OverlayImage, CoreError> {
        let path = self.resolve_path(asset_path)?;
        OverlayImage::from_file(&path)
    }
}

/// In-memory overlay asset map for headless tests, golden fixtures, and preloaded asset caches.
#[derive(Debug, Clone, Default)]
pub struct MemoryOverlayAssetProvider {
    assets: HashMap<String, OverlayImage>,
}

impl MemoryOverlayAssetProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, asset_path: impl Into<String>, image: OverlayImage) {
        self.assets.insert(asset_path.into(), image);
    }
}

impl OverlayAssetProvider for MemoryOverlayAssetProvider {
    fn load_overlay(&self, asset_path: &str) -> Result<OverlayImage, CoreError> {
        self.assets.get(asset_path).cloned().ok_or_else(|| {
            CoreError::MissingOverlayAsset {
                path: asset_path.to_string(),
            }
        })
    }
}

/// Composites a single visible `PlacedImageLayer` over `canvas` using premultiplied alpha
/// Porter-Duff Source-Over blending.
pub fn composite_placed_image(
    canvas: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    pixel_format: PixelFormat,
    placed: &PlacedImageLayer,
    overlay: &OverlayImage,
) {
    if canvas_width == 0 || canvas_height == 0 || overlay.width == 0 || overlay.height == 0 {
        return;
    }
    let expected_len = (overlay.width as usize) * (overlay.height as usize) * 4;
    if overlay.rgba.len() != expected_len {
        return;
    }

    let sanitized = placed.clone().sanitized();
    let opacity = sanitized.opacity;
    if opacity <= 0.0 {
        return;
    }

    let cw_f = canvas_width as f32;
    let ch_f = canvas_height as f32;
    let dst_w = (sanitized.bounds.width * cw_f).max(1.0);
    let dst_h = (sanitized.bounds.height * ch_f).max(1.0);
    let cx = (sanitized.bounds.x + sanitized.bounds.width * 0.5) * cw_f;
    let cy = (sanitized.bounds.y + sanitized.bounds.height * 0.5) * ch_f;
    let half_w = dst_w * 0.5;
    let half_h = dst_h * 0.5;

    let rot = sanitized.rotation_deg.to_radians();
    let cos_r = rot.cos();
    let sin_r = rot.sin();

    // Rotated AABB in canvas pixel space (+2 px anti-aliasing margin).
    let aabb_hx = half_w * cos_r.abs() + half_h * sin_r.abs() + 2.0;
    let aabb_hy = half_w * sin_r.abs() + half_h * cos_r.abs() + 2.0;
    let x0 = (cx - aabb_hx).floor().max(0.0) as u32;
    let y0 = (cy - aabb_hy).floor().max(0.0) as u32;
    let x1 = ((cx + aabb_hx).ceil() as u32).min(canvas_width);
    let y1 = ((cy + aabb_hy).ceil() as u32).min(canvas_height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    // Premultiply straight RGBA8 -> f32 RGBA, then pre-downsample with premultiplied box mipmaps
    // if the overlay is much larger than its placed destination size (prevents aliasing/shimmer).
    let mut ov_w = overlay.width as usize;
    let mut ov_h = overlay.height as usize;
    let mut premul = to_premultiplied_f32(&overlay.rgba);

    while (ov_w as f32) > dst_w * 2.0 && ov_w >= 2 && (ov_h as f32) > dst_h * 2.0 && ov_h >= 2 {
        let nw = (ov_w / 2).max(1);
        let nh = (ov_h / 2).max(1);
        premul = downsample_premul_rgba(&premul, ov_w, ov_h, nw, nh);
        ov_w = nw;
        ov_h = nh;
    }

    let bpp = pixel_format.bytes_per_pixel();
    let canvas_stride = (canvas_width as usize) * bpp;
    let premul_ref = &premul;
    let inv_dst_w = 1.0 / dst_w;
    let inv_dst_h = 1.0 / dst_h;
    let ov_w_f = ov_w as f32;
    let ov_h_f = ov_h as f32;

    let composite_rows = |start_row: usize, slice: &mut [u8]| {
        for (local_y, canvas_row) in slice.chunks_exact_mut(canvas_stride).enumerate() {
            let y = y0 as usize + start_row + local_y;
            let dy = (y as f32 + 0.5) - cy;

            for x in (x0 as usize)..(x1 as usize) {
                let dx = (x as f32 + 0.5) - cx;

                // Inverse-rotate into overlay-local pixel space.
                let lx = dx * cos_r + dy * sin_r;
                let ly = -dx * sin_r + dy * cos_r;

                let u = (lx * inv_dst_w + 0.5) * ov_w_f - 0.5;
                let v = (ly * inv_dst_h + 0.5) * ov_h_f - 0.5;

                // Skip strictly outside bilinear support of [0..ov_w, 0..ov_h].
                if u <= -1.0 || u >= ov_w_f || v <= -1.0 || v >= ov_h_f {
                    continue;
                }

                let [sr, sg, sb, sa] = sample_premul_bilinear_zero_border(premul_ref, ov_w, ov_h, u, v);
                let src_a = (sa * opacity).clamp(0.0, 1.0);
                if src_a <= 1e-6 {
                    continue;
                }

                let src_r = sr * opacity;
                let src_g = sg * opacity;
                let src_b = sb * opacity;
                let inv_a = 1.0 - src_a;

                let idx = x * bpp;
                let dst_r = canvas_row[idx] as f32 / 255.0;
                let dst_g = canvas_row[idx + 1] as f32 / 255.0;
                let dst_b = canvas_row[idx + 2] as f32 / 255.0;

                canvas_row[idx] = srgb_f32_to_u8(src_r + dst_r * inv_a);
                canvas_row[idx + 1] = srgb_f32_to_u8(src_g + dst_g * inv_a);
                canvas_row[idx + 2] = srgb_f32_to_u8(src_b + dst_b * inv_a);

                if bpp == 4 {
                    let dst_a = canvas_row[idx + 3] as f32 / 255.0;
                    canvas_row[idx + 3] = srgb_f32_to_u8(src_a + dst_a * inv_a);
                }
            }
        }
    };

    let y0_byte = (y0 as usize) * canvas_stride;
    let y1_byte = (y1 as usize) * canvas_stride;
    let active_canvas = &mut canvas[y0_byte..y1_byte];
    let box_h = (y1 - y0) as usize;
    let box_w = (x1 - x0) as usize;

    let threads = worker_thread_count(box_w * box_h);
    if threads <= 1 {
        composite_rows(0, active_canvas);
    } else {
        let rows_per_chunk = box_h.div_ceil(threads);
        let chunk_bytes = rows_per_chunk * canvas_stride;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in active_canvas.chunks_mut(chunk_bytes).enumerate() {
                let start_row = chunk_idx * rows_per_chunk;
                scope.spawn(move || composite_rows(start_row, chunk));
            }
        });
    }
}

fn to_premultiplied_f32(straight_rgba: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(straight_rgba.len());
    const INV_255: f32 = 1.0 / 255.0;
    for px in straight_rgba.chunks_exact(4) {
        let a = px[3] as f32 * INV_255;
        out.push(px[0] as f32 * INV_255 * a);
        out.push(px[1] as f32 * INV_255 * a);
        out.push(px[2] as f32 * INV_255 * a);
        out.push(a);
    }
    out
}

fn downsample_premul_rgba(
    src: &[f32],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; dst_w * dst_h * 4];
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;

    for dy in 0..dst_h {
        let sy0 = dy as f32 * scale_y;
        let sy1 = (dy + 1) as f32 * scale_y;
        let iy0 = sy0.floor() as usize;
        let iy1 = (sy1.ceil() as usize).min(src_h);

        for dx in 0..dst_w {
            let sx0 = dx as f32 * scale_x;
            let sx1 = (dx + 1) as f32 * scale_x;
            let ix0 = sx0.floor() as usize;
            let ix1 = (sx1.ceil() as usize).min(src_w);

            let mut acc = [0.0f32; 4];
            let mut w_sum = 0.0f32;
            for sy in iy0..iy1 {
                let wy = ((sy + 1) as f32).min(sy1) - (sy as f32).max(sy0);
                if wy <= 0.0 {
                    continue;
                }
                let row_off = sy * src_w * 4;
                for sx in ix0..ix1 {
                    let wx = ((sx + 1) as f32).min(sx1) - (sx as f32).max(sx0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let weight = wx * wy;
                    let idx = row_off + sx * 4;
                    acc[0] += src[idx] * weight;
                    acc[1] += src[idx + 1] * weight;
                    acc[2] += src[idx + 2] * weight;
                    acc[3] += src[idx + 3] * weight;
                    w_sum += weight;
                }
            }
            let d_idx = (dy * dst_w + dx) * 4;
            let inv = if w_sum > 0.0 { 1.0 / w_sum } else { 1.0 };
            out[d_idx] = acc[0] * inv;
            out[d_idx + 1] = acc[1] * inv;
            out[d_idx + 2] = acc[2] * inv;
            out[d_idx + 3] = acc[3] * inv;
        }
    }
    out
}

/// Bilinear sampler on premultiplied RGBA where taps outside `[0..w, 0..h]` are transparent black
/// `(0, 0, 0, 0)`, yielding clean anti-aliased borders for rotated overlays.
#[inline]
fn sample_premul_bilinear_zero_border(
    src: &[f32],
    w: usize,
    h: usize,
    x: f32,
    y: f32,
) -> [f32; 4] {
    let x0 = x.floor() as isize;
    let y0 = y.floor() as isize;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let x1 = x0 + 1;
    let y1 = y0 + 1;

    let fetch = |ix: isize, iy: isize| -> [f32; 4] {
        if ix < 0 || iy < 0 || ix >= w as isize || iy >= h as isize {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            let idx = ((iy as usize) * w + (ix as usize)) * 4;
            [src[idx], src[idx + 1], src[idx + 2], src[idx + 3]]
        }
    };

    let c00 = fetch(x0, y0);
    let c10 = fetch(x1, y0);
    let c01 = fetch(x0, y1);
    let c11 = fetch(x1, y1);

    let w00 = (1.0 - fx) * (1.0 - fy);
    let w10 = fx * (1.0 - fy);
    let w01 = (1.0 - fx) * fy;
    let w11 = fx * fy;

    [
        c00[0] * w00 + c10[0] * w10 + c01[0] * w01 + c11[0] * w11,
        c00[1] * w00 + c10[1] * w10 + c01[1] * w01 + c11[1] * w11,
        c00[2] * w00 + c10[2] * w10 + c01[2] * w01 + c11[2] * w11,
        c00[3] * w00 + c10[3] * w10 + c01[3] * w01 + c11[3] * w11,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NormalizedRect;

    #[test]
    fn premultiplied_compositing_avoids_dark_halos_on_white_over_white() {
        // White canvas 64x64.
        let mut canvas = vec![255u8; 64 * 64 * 3];

        // Transparent PNG logo: left half opaque white (255,255,255,255), right half transparent black (0,0,0,0).
        let mut logo_rgba = vec![0u8; 16 * 16 * 4];
        for y in 0..16 {
            for x in 0..8 {
                let idx = (y * 16 + x) * 4;
                logo_rgba[idx] = 255;
                logo_rgba[idx + 1] = 255;
                logo_rgba[idx + 2] = 255;
                logo_rgba[idx + 3] = 255;
            }
        }
        let overlay = OverlayImage {
            width: 16,
            height: 16,
            rgba: logo_rgba,
        };
        let placed = PlacedImageLayer {
            asset_path: "assets/white_logo.png".to_string(),
            bounds: NormalizedRect::new(0.2, 0.2, 0.6, 0.6),
            rotation_deg: 17.0,
            opacity: 0.75,
            aspect_locked: true,
        };

        composite_placed_image(&mut canvas, 64, 64, PixelFormat::Rgb8, &placed, &overlay);

        // White logo composited over white background must remain pure white everywhere (no dark halo!).
        assert!(
            canvas.iter().all(|&b| b == 255),
            "premultiplied white-on-white must have zero dark halo"
        );
    }

    #[test]
    fn opacity_blending_honors_alpha_and_leaves_outside_untouched() {
        let mut canvas = vec![0u8; 40 * 40 * 3]; // black background
        let mut red_logo = vec![0u8; 10 * 10 * 4];
        for px in red_logo.chunks_exact_mut(4) {
            px[0] = 200;
            px[1] = 0;
            px[2] = 0;
            px[3] = 255;
        }
        let overlay = OverlayImage {
            width: 10,
            height: 10,
            rgba: red_logo,
        };
        let placed = PlacedImageLayer {
            asset_path: "assets/red.png".to_string(),
            bounds: NormalizedRect::new(0.25, 0.25, 0.5, 0.5),
            rotation_deg: 0.0,
            opacity: 0.5,
            aspect_locked: true,
        };
        composite_placed_image(&mut canvas, 40, 40, PixelFormat::Rgb8, &placed, &overlay);

        // Center pixel should be 50% of 200 = 100.
        let center = (20 * 40 + 20) * 3;
        assert!((canvas[center] as i32 - 100).abs() <= 1);
        assert_eq!(canvas[center + 1], 0);
        assert_eq!(canvas[center + 2], 0);

        // Corner outside overlay remains black.
        assert_eq!(&canvas[0..3], &[0, 0, 0]);
    }
}
