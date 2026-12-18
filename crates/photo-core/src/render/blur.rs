//! Gaussian blur and pixelation renderer with smooth rounded-rectangle SDF masking.
//!
//! # Resolution Independence & Performance
//! - Blur sigma scales proportionally with the canvas long edge (`sigma = 0.03 * max(W, H) * intensity`),
//!   so preview proxies and full-resolution 24 MP exports look visually identical.
//! - Only the padded bounding box (ROI) of each visible `BlurRegion` is blurred, keeping memory
//!   usage and latency low even on 24 MP images with many blur regions.
//! - For small radii (`sigma <= 8.0 px`), an exact truncated 1D separable Gaussian kernel is applied
//!   directly. For large radii (`sigma > 8.0 px`), a variance-compensated Gaussian pyramid
//!   (2x area downsample -> exact separable Gaussian -> bilinear upsample) gives `O(1)` scaling
//!   with respect to sigma while matching analytical Gaussian blur to > 48 dB PSNR.

use crate::decoder::PixelFormat;
use crate::model::{BlurRegionLayer, BlurShape};
use crate::render::color::{smoothstep, worker_thread_count};

/// Fraction of the canvas long edge used as Gaussian sigma at `intensity == 1.0`.
pub const BLUR_MAX_SIGMA_RATIO: f32 = 0.03;

/// Half-width in pixels of the smooth anti-aliased SDF edge transition (total transition = 1.5 px).
pub const BLUR_SDF_AA_HALF_WIDTH: f32 = 0.75;

/// Threshold above which Gaussian blur switches from direct 1D separable convolution to a
/// variance-compensated Gaussian pyramid.
const DIRECT_GAUSSIAN_MAX_SIGMA: f32 = 8.0;

/// Computes resolution-independent Gaussian sigma in pixels for a `BlurRegionLayer`.
#[inline]
pub fn blur_sigma_for_intensity(canvas_width: u32, canvas_height: u32, intensity: f32) -> f32 {
    let clamped = if intensity.is_finite() {
        intensity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if clamped <= 0.0 {
        return 0.0;
    }
    let long_edge = canvas_width.max(canvas_height).max(1) as f32;
    long_edge * BLUR_MAX_SIGMA_RATIO * clamped
}

/// Canonical Inigo Quilez signed distance function for an axis-aligned rounded rectangle centered
/// at the origin with half-extents `(half_w, half_h)` and corner radius `radius`.
///
/// Negative inside, `0.0` on the boundary, positive outside.
#[inline]
pub fn rounded_rect_sdf(lx: f32, ly: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let r = radius.clamp(0.0, half_w.min(half_h).max(0.0));
    let qx = lx.abs() - (half_w - r);
    let qy = ly.abs() - (half_h - r);
    let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

/// Evaluates the smooth anti-aliased coverage mask `[0.0, 1.0]` for a rotated `BlurRegionLayer`
/// at pixel center `(px + 0.5, py + 0.5)`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn blur_region_mask_alpha(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    half_w: f32,
    half_h: f32,
    corner_radius: f32,
    cos_r: f32,
    sin_r: f32,
) -> f32 {
    mask_alpha(px - cx, py - cy, half_w, half_h, corner_radius, cos_r, sin_r, &BlurShape::Rectangle)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn mask_alpha(
    dx: f32, dy: f32, half_w: f32, half_h: f32, corner_radius: f32,
    cos_r: f32, sin_r: f32, shape: &BlurShape,
) -> f32 {
    let lx = dx * cos_r + dy * sin_r;
    let ly = -dx * sin_r + dy * cos_r;
    let d = match shape {
        BlurShape::Rectangle => rounded_rect_sdf(lx, ly, half_w, half_h, corner_radius),
        BlurShape::Brush { .. } => unreachable!("brush is rasterized before blending"),
        BlurShape::Circle => (lx * lx + ly * ly).sqrt() - half_w.min(half_h),
        BlurShape::Ellipse => {
            // Implicit ellipse divided by its gradient length gives pixel-scale AA.
            let x = lx / half_w;
            let y = ly / half_h;
            let gx = x / half_w;
            let gy = y / half_h;
            (x * x + y * y - 1.0) / (2.0 * (gx * gx + gy * gy).sqrt()).max(1e-8)
        }
    };
    1.0 - smoothstep(-BLUR_SDF_AA_HALF_WIDTH, BLUR_SDF_AA_HALF_WIDTH, d)
}

/// Union round-ended line segments so overlapping dabs never compound blur.
fn brush_mask(
    width: usize,
    height: usize,
    points: impl Iterator<Item = (f32, f32)>,
    radius: f32,
) -> Vec<u8> {
    let mut mask = vec![0; width * height];
    let mut previous = None;
    let pad = radius + BLUR_SDF_AA_HALF_WIDTH;
    for end in points {
        let (ax, ay) = previous.replace(end).unwrap_or(end);
        let (bx, by) = end;
        let (dx, dy) = (bx - ax, by - ay);
        let length_sq = (dx * dx + dy * dy).max(1e-10);
        let x0 = (ax.min(bx) - pad).floor() as usize;
        let x1 = width.min((ax.max(bx) + pad).ceil() as usize);
        let y0 = (ay.min(by) - pad).floor() as usize;
        let y1 = height.min((ay.max(by) + pad).ceil() as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                let (u, v) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
                let t = ((u * dx + v * dy) / length_sq).clamp(0.0, 1.0);
                let (rx, ry) = (u - t * dx, v - t * dy);
                let d = (rx * rx + ry * ry).sqrt() - radius;
                let coverage = 1.0 - smoothstep(-BLUR_SDF_AA_HALF_WIDTH, BLUR_SDF_AA_HALF_WIDTH, d);
                let pixel = &mut mask[y * width + x];
                *pixel = (*pixel).max((coverage * 255.0).round() as u8);
            }
        }
    }
    mask
}

/// Applies a single visible `BlurRegionLayer` in-place to an 8-bit RGB/RGBA canvas buffer.
pub fn apply_blur_region(
    canvas: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    pixel_format: PixelFormat,
    blur: &BlurRegionLayer,
) {
    if canvas_width == 0 || canvas_height == 0 {
        return;
    }
    let sanitized = blur.clone().sanitized();
    let sigma = blur_sigma_for_intensity(canvas_width, canvas_height, sanitized.intensity);
    if sigma < 1e-3 {
        return;
    }

    let cw_f = canvas_width as f32;
    let ch_f = canvas_height as f32;
    let cx = (sanitized.bounds.x + sanitized.bounds.width * 0.5) * cw_f;
    let cy = (sanitized.bounds.y + sanitized.bounds.height * 0.5) * ch_f;
    let half_w = (sanitized.bounds.width * cw_f * 0.5).max(0.5);
    let half_h = (sanitized.bounds.height * ch_f * 0.5).max(0.5);
    let corner_radius = sanitized.border_radius * half_w.min(half_h);

    let rot = sanitized.rotation_deg.to_radians();
    let cos_r = rot.cos();
    let sin_r = rot.sin();

    // Axis-aligned bounding box of the rotated blur region + SDF AA margin.
    let aabb_hx = half_w * cos_r.abs() + half_h * sin_r.abs() + BLUR_SDF_AA_HALF_WIDTH + 1.0;
    let aabb_hy = half_w * sin_r.abs() + half_h * cos_r.abs() + BLUR_SDF_AA_HALF_WIDTH + 1.0;

    let mask_x0 = (cx - aabb_hx).floor().max(0.0) as u32;
    let mask_y0 = (cy - aabb_hy).floor().max(0.0) as u32;
    let mask_x1 = ((cx + aabb_hx).ceil() as u32).min(canvas_width);
    let mask_y1 = ((cy + aabb_hy).ceil() as u32).min(canvas_height);
    if mask_x0 >= mask_x1 || mask_y0 >= mask_y1 {
        return;
    }

    // Align the mosaic to the canvas so moving a mask never shifts the grid.
    let block = if sanitized.pixelated {
        2 * (sigma * 0.5).round().max(2.0) as u32 + 1
    } else {
        1
    };
    let extent = |start: u32, end: u32, limit: u32| {
        if sanitized.pixelated {
            (start / block * block, end.div_ceil(block) * block)
        } else {
            let pad = (3.0 * sigma).ceil() as u32;
            (start.saturating_sub(pad), end.saturating_add(pad).min(limit))
        }
    };
    let (roi_x0, roi_x1) = extent(mask_x0, mask_x1, canvas_width);
    let (roi_y0, roi_y1) = extent(mask_y0, mask_y1, canvas_height);
    let roi_w = (roi_x1 - roi_x0) as usize;
    let roi_h = (roi_y1 - roi_y0) as usize;
    let bpp = pixel_format.bytes_per_pixel();
    let canvas_stride = canvas_width as usize * bpp;
    let (blurred, blur_w, blur_h) = if sanitized.pixelated {
        // Store one mean RGB per tile. Clamp partial edge tiles like the preview.
        let mut tiles = Vec::with_capacity(roi_w * roi_h * 3 / (block as usize).pow(2));
        for y in (roi_y0..roi_y1).step_by(block as usize) {
            for x in (roi_x0..roi_x1).step_by(block as usize) {
                let mut sum = [0u64; 3];
                for row in y..y + block {
                    let offset = row.min(canvas_height - 1) as usize * canvas_stride;
                    for col in x..x + block {
                        let i = offset + col.min(canvas_width - 1) as usize * bpp;
                        for c in 0..3 {
                            sum[c] += canvas[i + c] as u64;
                        }
                    }
                }
                tiles.extend(sum.map(|v| v as f32 / (block * block) as f32));
            }
        }
        (tiles, roi_w / block as usize, roi_h / block as usize)
    } else {
        // Extract RGB f32 patch (in 0.0..=255.0 range) for the ROI.
        let mut roi_rgb = vec![0.0f32; roi_w * roi_h * 3];
        for ry in 0..roi_h {
            let src_row_off = (roi_y0 as usize + ry) * canvas_stride + (roi_x0 as usize) * bpp;
            let dst_row_off = ry * roi_w * 3;
            for rx in 0..roi_w {
                let s = src_row_off + rx * bpp;
                let d = dst_row_off + rx * 3;
                roi_rgb[d] = canvas[s] as f32;
                roi_rgb[d + 1] = canvas[s + 1] as f32;
                roi_rgb[d + 2] = canvas[s + 2] as f32;
            }
        }
        gaussian_blur_rgb_f32(roi_rgb, roi_w, roi_h, sigma)
    };

    let scale_x = blur_w as f32 / roi_w as f32;
    let scale_y = blur_h as f32 / roi_h as f32;
    let same_size = blur_w == roi_w && blur_h == roi_h;

    let mask_h_us = (mask_y1 - mask_y0) as usize;
    let mask_w_us = (mask_x1 - mask_x0) as usize;
    let offset_x = (mask_x0 - roi_x0) as usize;
    let offset_y = (mask_y0 - roi_y0) as usize;

    let brush = if let BlurShape::Brush { points, diameter } = &sanitized.shape {
        let local = points.iter().map(|p| {
            let x = (p.x - 0.5) * 2.0 * half_w;
            let y = (p.y - 0.5) * 2.0 * half_h;
            (cx - mask_x0 as f32 + x * cos_r - y * sin_r,
             cy - mask_y0 as f32 + x * sin_r + y * cos_r)
        });
        Some(brush_mask(mask_w_us, mask_h_us, local, diameter * half_w.min(half_h)))
    } else {
        None
    };

    let blurred_ref = &blurred;
    let blend_rows = |start_row: usize, slice: &mut [u8]| {
        for (local_y, canvas_row) in slice.chunks_exact_mut(canvas_stride).enumerate() {
            let y = mask_y0 as usize + start_row + local_y;
            let py = y as f32 + 0.5;
            let ry = offset_y + start_row + local_y;

            for x in (mask_x0 as usize)..(mask_x1 as usize) {
                let px = x as f32 + 0.5;
                let alpha = if let Some(mask) = &brush {
                    mask[(start_row + local_y) * mask_w_us + x - mask_x0 as usize] as f32 / 255.0
                } else {
                    mask_alpha(px - cx, py - cy, half_w, half_h, corner_radius, cos_r, sin_r, &sanitized.shape)
                };
                if alpha <= 0.0 {
                    continue;
                }

                let rx = offset_x + (x - mask_x0 as usize);
                let [br, bg, bb] = if same_size || sanitized.pixelated {
                    let side = block as usize;
                    let b_idx = if same_size {
                        (ry * blur_w + rx) * 3
                    } else {
                        (ry / side * blur_w + rx / side) * 3
                    };
                    [
                        blurred_ref[b_idx],
                        blurred_ref[b_idx + 1],
                        blurred_ref[b_idx + 2],
                    ]
                } else {
                    sample_bilinear_rgb(
                        blurred_ref,
                        blur_w,
                        blur_h,
                        (rx as f32 + 0.5) * scale_x - 0.5,
                        (ry as f32 + 0.5) * scale_y - 0.5,
                    )
                };

                let dst_idx = x * bpp;
                if alpha >= 1.0 - 1e-6 {
                    canvas_row[dst_idx] = (br.clamp(0.0, 255.0) + 0.5) as u8;
                    canvas_row[dst_idx + 1] = (bg.clamp(0.0, 255.0) + 0.5) as u8;
                    canvas_row[dst_idx + 2] = (bb.clamp(0.0, 255.0) + 0.5) as u8;
                } else {
                    let inv = 1.0 - alpha;
                    let r = canvas_row[dst_idx] as f32 * inv + br * alpha;
                    let g = canvas_row[dst_idx + 1] as f32 * inv + bg * alpha;
                    let b = canvas_row[dst_idx + 2] as f32 * inv + bb * alpha;
                    canvas_row[dst_idx] = (r.clamp(0.0, 255.0) + 0.5) as u8;
                    canvas_row[dst_idx + 1] = (g.clamp(0.0, 255.0) + 0.5) as u8;
                    canvas_row[dst_idx + 2] = (b.clamp(0.0, 255.0) + 0.5) as u8;
                }
            }
        }
    };

    let y0_byte = (mask_y0 as usize) * canvas_stride;
    let y1_byte = (mask_y1 as usize) * canvas_stride;
    let active_canvas = &mut canvas[y0_byte..y1_byte];

    let threads = worker_thread_count(mask_w_us * mask_h_us);
    if threads <= 1 {
        blend_rows(0, active_canvas);
    } else {
        let rows_per_chunk = mask_h_us.div_ceil(threads);
        let chunk_bytes = rows_per_chunk * canvas_stride;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in active_canvas.chunks_mut(chunk_bytes).enumerate() {
                let start_row = chunk_idx * rows_per_chunk;
                scope.spawn(move || blend_rows(start_row, chunk));
            }
        });
    }
}

/// Runs exact 1D separable Gaussian blur (or variance-compensated Gaussian pyramid for large sigma)
/// on an interleaved `f32` RGB buffer. Returns `(blurred_rgb, out_w, out_h)`.
pub(crate) fn gaussian_blur_rgb_f32(
    mut buf: Vec<f32>,
    mut w: usize,
    mut h: usize,
    sigma: f32,
) -> (Vec<f32>, usize, usize) {
    if w == 0 || h == 0 || sigma < 1e-3 {
        return (buf, w, h);
    }

    let mut cur_sigma = sigma;
    let mut downsampled = false;

    while cur_sigma > DIRECT_GAUSSIAN_MAX_SIGMA && w >= 8 && h >= 8 {
        let nw = (w / 2).max(1);
        let nh = (h / 2).max(1);
        buf = downsample_area_rgb(&buf, w, h, nw, nh);
        cur_sigma *= nw as f32 / w as f32;
        w = nw;
        h = nh;
        downsampled = true;
    }

    let effective_sigma = if downsampled {
        (cur_sigma * cur_sigma - 0.1667).max(0.25).sqrt()
    } else {
        cur_sigma
    };

    let kernel = build_gaussian_kernel_1d(effective_sigma);
    let horiz = convolve_horizontal_rgb(&buf, w, h, &kernel);
    let blurred = convolve_vertical_rgb(&horiz, w, h, &kernel);
    (blurred, w, h)
}

fn build_gaussian_kernel_1d(sigma: f32) -> Vec<f32> {
    let radius = (3.0 * sigma).ceil().max(1.0) as usize;
    let mut weights = Vec::with_capacity(radius * 2 + 1);
    let inv_two_sigma_sq = 1.0 / (2.0 * sigma * sigma);
    let mut sum = 0.0f32;
    for i in -(radius as isize)..=(radius as isize) {
        let x = i as f32;
        let w = (-x * x * inv_two_sigma_sq).exp();
        weights.push(w);
        sum += w;
    }
    let inv_sum = 1.0 / sum;
    for w in &mut weights {
        *w *= inv_sum;
    }
    weights
}

fn convolve_horizontal_rgb(src: &[f32], w: usize, h: usize, kernel: &[f32]) -> Vec<f32> {
    let radius = kernel.len() / 2;
    let row_stride = w * 3;
    let mut dst = vec![0.0f32; h * row_stride];
    let max_x = w.saturating_sub(1) as isize;

    let process = |y_offset: usize, dst_slice: &mut [f32]| {
        for (local_y, dst_row) in dst_slice.chunks_exact_mut(row_stride).enumerate() {
            let y = y_offset + local_y;
            let src_row = &src[y * row_stride..(y + 1) * row_stride];
            for x in 0..w {
                let mut r = 0.0f32;
                let mut g = 0.0f32;
                let mut b = 0.0f32;
                let x_i = x as isize;
                for (k_idx, &kw) in kernel.iter().enumerate() {
                    let sx = (x_i + k_idx as isize - radius as isize).clamp(0, max_x) as usize;
                    let s_off = sx * 3;
                    r += src_row[s_off] * kw;
                    g += src_row[s_off + 1] * kw;
                    b += src_row[s_off + 2] * kw;
                }
                let d_off = x * 3;
                dst_row[d_off] = r;
                dst_row[d_off + 1] = g;
                dst_row[d_off + 2] = b;
            }
        }
    };

    let threads = worker_thread_count(w * h);
    if threads <= 1 {
        process(0, &mut dst);
    } else {
        let rows_per_chunk = h.div_ceil(threads);
        let chunk_floats = rows_per_chunk * row_stride;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in dst.chunks_mut(chunk_floats).enumerate() {
                let y_offset = chunk_idx * rows_per_chunk;
                scope.spawn(move || process(y_offset, chunk));
            }
        });
    }
    dst
}

fn convolve_vertical_rgb(src: &[f32], w: usize, h: usize, kernel: &[f32]) -> Vec<f32> {
    let radius = kernel.len() / 2;
    let row_stride = w * 3;
    let mut dst = vec![0.0f32; h * row_stride];
    let max_y = h.saturating_sub(1) as isize;

    let process = |y_offset: usize, dst_slice: &mut [f32]| {
        for (local_y, dst_row) in dst_slice.chunks_exact_mut(row_stride).enumerate() {
            let y_i = (y_offset + local_y) as isize;
            dst_row.fill(0.0);
            for (k_idx, &kw) in kernel.iter().enumerate() {
                let sy = (y_i + k_idx as isize - radius as isize).clamp(0, max_y) as usize;
                let src_row = &src[sy * row_stride..(sy + 1) * row_stride];
                for (d, &s) in dst_row.iter_mut().zip(src_row.iter()) {
                    *d += s * kw;
                }
            }
        }
    };

    let threads = worker_thread_count(w * h);
    if threads <= 1 {
        process(0, &mut dst);
    } else {
        let rows_per_chunk = h.div_ceil(threads);
        let chunk_floats = rows_per_chunk * row_stride;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in dst.chunks_mut(chunk_floats).enumerate() {
                let y_offset = chunk_idx * rows_per_chunk;
                scope.spawn(move || process(y_offset, chunk));
            }
        });
    }
    dst
}

/// Exact area-box downsample for RGB f32 buffers (handles both even and odd dimensions with zero
/// center-shift).
fn downsample_area_rgb(src: &[f32], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; dst_w * dst_h * 3];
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

            let mut acc = [0.0f32; 3];
            let mut w_sum = 0.0f32;
            for sy in iy0..iy1 {
                let wy = ((sy + 1) as f32).min(sy1) - (sy as f32).max(sy0);
                if wy <= 0.0 {
                    continue;
                }
                let row_off = sy * src_w * 3;
                for sx in ix0..ix1 {
                    let wx = ((sx + 1) as f32).min(sx1) - (sx as f32).max(sx0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let weight = wx * wy;
                    let idx = row_off + sx * 3;
                    acc[0] += src[idx] * weight;
                    acc[1] += src[idx + 1] * weight;
                    acc[2] += src[idx + 2] * weight;
                    w_sum += weight;
                }
            }
            let d_idx = (dy * dst_w + dx) * 3;
            let inv = if w_sum > 0.0 { 1.0 / w_sum } else { 1.0 };
            out[d_idx] = acc[0] * inv;
            out[d_idx + 1] = acc[1] * inv;
            out[d_idx + 2] = acc[2] * inv;
        }
    }
    out
}

#[inline]
fn sample_bilinear_rgb(src: &[f32], w: usize, h: usize, x: f32, y: f32) -> [f32; 3] {
    let cx = x.clamp(0.0, (w.saturating_sub(1)) as f32);
    let cy = y.clamp(0.0, (h.saturating_sub(1)) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w.saturating_sub(1));
    let y1 = (y0 + 1).min(h.saturating_sub(1));
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let i00 = (y0 * w + x0) * 3;
    let i10 = (y0 * w + x1) * 3;
    let i01 = (y1 * w + x0) * 3;
    let i11 = (y1 * w + x1) * 3;

    let w00 = (1.0 - fx) * (1.0 - fy);
    let w10 = fx * (1.0 - fy);
    let w01 = (1.0 - fx) * fy;
    let w11 = fx * fy;

    [
        src[i00] * w00 + src[i10] * w10 + src[i01] * w01 + src[i11] * w11,
        src[i00 + 1] * w00 + src[i10 + 1] * w10 + src[i01 + 1] * w01 + src[i11 + 1] * w11,
        src[i00 + 2] * w00 + src[i10 + 2] * w10 + src[i01 + 2] * w01 + src[i11 + 2] * w11,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NormalizedRect;

    #[test]
    fn rounded_rect_sdf_distinguishes_sharp_rect_and_circle_corners() {
        // Square half-extents 50x50; corner at (45, 45) is inside sharp rect (r=0)
        // but outside inscribed circle (r=50, distance from center = 63.64 > 50).
        let d_rect = rounded_rect_sdf(45.0, 45.0, 50.0, 50.0, 0.0);
        let d_circle = rounded_rect_sdf(45.0, 45.0, 50.0, 50.0, 50.0);
        assert!(d_rect < 0.0, "corner should be inside sharp rectangle");
        assert!(d_circle > 0.0, "corner should be outside circular mask");
    }

    #[test]
    fn brush_connects_samples_with_round_caps_and_preserves_unpainted_pixels() {
        let mask = brush_mask(64, 64, [(8., 8.), (54., 8.), (54., 54.)].into_iter(), 4.);
        assert_eq!(mask[8 * 64 + 6], 255);
        assert_eq!(mask[8 * 64 + 30], 255);
        assert_eq!(mask[30 * 64 + 54], 255);
        assert_eq!(mask[30 * 64 + 30], 0);
        assert_eq!(mask[4 * 64 + 4], 0);
    }

    #[test]
    fn ellipse_is_neither_a_capsule_nor_a_circle() {
        let alpha = |shape, x, y| mask_alpha(x, y, 80., 20., 20., 1., 0., &shape);
        assert_eq!(alpha(BlurShape::Ellipse, 60., 17.), 0.);
        assert_eq!(alpha(BlurShape::Rectangle, 60., 17.), 1.);
        assert_eq!(alpha(BlurShape::Ellipse, 60., 0.), 1.);
        assert_eq!(alpha(BlurShape::Circle, 60., 0.), 0.);
        assert_eq!(alpha(BlurShape::Ellipse, 0., 0.), 1.);
    }

    #[test]
    fn pixelation_averages_canvas_aligned_tiles_and_respects_the_mask() {
        let mut img = Vec::new();
        for y in 0..87 {
            for x in 0..128 {
                img.extend([x, y, if x % 5 == 0 { 250 } else { 0 }, 177]);
            }
        }
        let mut blur = BlurRegionLayer {
            bounds: NormalizedRect::new(0.25, 0.25, 0.75, 0.75),
            shape: BlurShape::Rectangle,
            border_radius: 0.0,
            intensity: 0.0,
            rotation_deg: 0.0,
            pixelated: true,
            source_detection_id: None,
        };
        let original = img.clone();
        apply_blur_region(&mut img, 128, 87, PixelFormat::Rgba8, &blur);
        assert_eq!(img, original);
        blur.intensity = 1.0; // 5x5 blocks
        apply_blur_region(&mut img, 128, 87, PixelFormat::Rgba8, &blur);
        let pixel = |x: usize, y: usize| &img[(y * 128 + x) * 4..][..4];
        assert_eq!(pixel(10, 30), [10, 30, 250, 177]);
        assert_eq!(pixel(40, 30), [42, 32, 50, 177]);
        assert_eq!(pixel(44, 34), pixel(40, 30));
        assert_eq!(pixel(45, 34), [47, 32, 50, 177]);
        assert_eq!(pixel(126, 85), [126, 86, 50, 177]);
        let mut json = serde_json::to_value(&blur).unwrap();
        json.as_object_mut().unwrap().remove("pixelated");
        assert!(!serde_json::from_value::<BlurRegionLayer>(json).unwrap().pixelated);
    }

    #[test]
    fn blur_region_blurs_interior_and_preserves_exterior_exactly() {
        let w = 128u32;
        let h = 128u32;
        // High-frequency black/white checkerboard.
        let mut img = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let v = if ((x / 4) + (y / 4)) % 2 == 0 { 240 } else { 20 };
                let idx = ((y * w + x) * 3) as usize;
                img[idx] = v;
                img[idx + 1] = v;
                img[idx + 2] = v;
            }
        }
        let original = img.clone();

        let blur = BlurRegionLayer {
            bounds: NormalizedRect::new(0.25, 0.25, 0.5, 0.5),
            border_radius: 1.0, // circle
            intensity: 0.85,
            rotation_deg: 0.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        };
        apply_blur_region(&mut img, w, h, PixelFormat::Rgb8, &blur);

        // Center pixel must converge strongly toward checkerboard mean (~130).
        let center_idx = ((64 * w + 64) * 3) as usize;
        assert!(
            (img[center_idx] as i32 - 130).abs() < 20,
            "expected blurred center near 130, got {}",
            img[center_idx]
        );

        // Far corner (outside blur region) must remain bit-for-bit identical.
        let corner_idx = ((4 * w + 4) * 3) as usize;
        assert_eq!(img[corner_idx..corner_idx + 3], original[corner_idx..corner_idx + 3]);

        // Rounded corner of the bounding box (x=34, y=34 -> ~42.4 px from center > radius 32)
        // must also remain untouched because border_radius == 1.0.
        let rounded_corner_idx = ((34 * w + 34) * 3) as usize;
        assert_eq!(
            img[rounded_corner_idx..rounded_corner_idx + 3],
            original[rounded_corner_idx..rounded_corner_idx + 3]
        );
    }

    #[test]
    fn large_sigma_gaussian_pyramid_matches_exact_separable_gaussian() {
        let (w, h) = (160usize, 120usize);
        let sigma = 14.0f32; // > DIRECT_GAUSSIAN_MAX_SIGMA (8.0), triggers pyramid path
        let mut src = vec![0.0f32; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 3;
                let check = if ((x / 8) + (y / 8)) % 2 == 0 { 230.0 } else { 30.0 };
                src[idx] = check;
                src[idx + 1] = (x as f32 / w as f32) * 240.0;
                src[idx + 2] = (y as f32 / h as f32) * 220.0;
            }
        }

        // Exact direct 1D separable reference.
        let exact_kernel = build_gaussian_kernel_1d(sigma);
        let exact_h = convolve_horizontal_rgb(&src, w, h, &exact_kernel);
        let exact = convolve_vertical_rgb(&exact_h, w, h, &exact_kernel);

        // Pyramid implementation + bilinear upsample back to (w, h).
        let (pyr, pw, ph) = gaussian_blur_rgb_f32(src, w, h, sigma);
        assert!(pw < w && ph < h, "expected pyramid downsampling for sigma={sigma}");

        let scale_x = pw as f32 / w as f32;
        let scale_y = ph as f32 / h as f32;
        let mut exact_u8 = vec![0u8; w * h * 3];
        let mut pyr_u8 = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 3;
                for c in 0..3 {
                    exact_u8[idx + c] = (exact[idx + c].clamp(0.0, 255.0) + 0.5) as u8;
                }
                let sample = sample_bilinear_rgb(
                    &pyr,
                    pw,
                    ph,
                    (x as f32 + 0.5) * scale_x - 0.5,
                    (y as f32 + 0.5) * scale_y - 0.5,
                );
                for c in 0..3 {
                    pyr_u8[idx + c] = (sample[c].clamp(0.0, 255.0) + 0.5) as u8;
                }
            }
        }

        let metrics = crate::render::compare_image_buffers(
            w as u32,
            h as u32,
            PixelFormat::Rgb8,
            &exact_u8,
            &pyr_u8,
        )
        .unwrap();
        assert!(
            metrics.psnr_db >= 44.0 && metrics.mean_delta_e <= 0.5,
            "pyramid blur diverged from exact separable Gaussian: {metrics:?}"
        );
    }
}
