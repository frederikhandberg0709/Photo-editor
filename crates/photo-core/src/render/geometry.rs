//! Exact Crop & Straighten geometry, safe-bounds clamping, and high-quality resampling.
//!
//! # Coordinate & Rotation Conventions
//! - Source pixels live on `[0, W_0] x [0, H_0]` where pixel `(x, y)` has center `(x + 0.5, y + 0.5)`.
//! - `quarter_turns` (`0..=3`) rotates the source image clockwise in 90° increments first, producing
//!   the quarter-turned base image of size `(W_q, H_q)`.
//! - `crop` is a `NormalizedRect` in `[0, 1]^2` relative to `(W_q, H_q)`.
//! - `straighten_deg` (`-45.0..=+45.0`) rotates the image **clockwise** around the crop center.
//! - Automatic safe-bounds clamping computes the exact inscribed scale and clamped center so all
//!   four corners of the rotated crop rectangle lie strictly inside `[0, W_q] x [0, H_q]`,
//!   guaranteeing straightening never exposes empty black triangles.

use serde::{Deserialize, Serialize};

use crate::decoder::{fit_long_edge, orient_buffer, PixelFormat};
use crate::model::{CropAndStraighten, NormalizedRect};
use crate::render::color::worker_thread_count;

/// Resampling kernel used for Crop, Straighten, and target-dimension scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ResampleFilter {
    /// 6-tap windowed sinc (`a = 3`), maximum edge sharpness for authoritative export.
    #[default]
    Lanczos3,
    /// 4-tap Catmull-Rom cubic (`B = 0, C = 0.5`), fast crisp resampling with minimal ringing.
    CatmullRom,
    /// 2-tap bilinear filter for ultra-fast interactive previews.
    Bilinear,
}

impl ResampleFilter {
    #[inline]
    pub const fn support_radius(self) -> f32 {
        match self {
            Self::Lanczos3 => 3.0,
            Self::CatmullRom => 2.0,
            Self::Bilinear => 1.0,
        }
    }

    #[inline]
    pub fn weight(self, x: f32) -> f32 {
        let ax = x.abs();
        match self {
            Self::Lanczos3 => {
                if ax >= 3.0 {
                    0.0
                } else if ax < 1e-6 {
                    1.0
                } else {
                    let px = std::f32::consts::PI * ax;
                    let px3 = px / 3.0;
                    (px.sin() / px) * (px3.sin() / px3)
                }
            }
            Self::CatmullRom => {
                if ax >= 2.0 {
                    0.0
                } else if ax < 1.0 {
                    (1.5 * ax - 2.5) * ax * ax + 1.0
                } else {
                    ((-0.5 * ax + 2.5) * ax - 4.0) * ax + 2.0
                }
            }
            Self::Bilinear => (1.0 - ax).max(0.0),
        }
    }
}

/// Exact resolved crop & straighten transform after safe-bounds clamping.
///
/// Exposed publicly so frontends (Metal/Core Image, Qt RHI) use identical crop geometry and
/// bidirectional coordinate mapping (e.g. aligning AI detection boxes across crop/straighten).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SafeCropTransform {
    /// Oriented input source dimensions before `quarter_turns`.
    pub source_width: u32,
    pub source_height: u32,
    /// Dimensions after applying `quarter_turns` (`W_q`, `H_q`).
    pub quarter_turned_width: u32,
    pub quarter_turned_height: u32,
    /// Native cropped output dimensions before any optional `max_long_edge` resize.
    pub output_width: u32,
    pub output_height: u32,
    /// Safe clamped crop center in quarter-turned source pixel coordinates (`[0, W_q] x [0, H_q]`).
    pub center_x: f32,
    pub center_y: f32,
    /// Safe clamped crop extent in quarter-turned source pixels (preserving requested aspect ratio).
    pub crop_width: f32,
    pub crop_height: f32,
    /// Uniform inscribed shrink factor applied (`<= 1.0`) so rotated corners stay inside source bounds.
    pub inscribed_scale: f32,
    /// Sanitized straighten angle in degrees (`-45.0..=45.0`).
    pub straighten_deg: f32,
    /// Sanitized clockwise 90-degree turns (`0..=3`).
    pub quarter_turns: u8,
}

impl SafeCropTransform {
    /// Returns `true` when the geometry leaves the source image completely unchanged.
    pub fn is_identity(&self) -> bool {
        self.quarter_turns == 0
            && self.straighten_deg.abs() < 1e-5
            && self.output_width == self.source_width
            && self.output_height == self.source_height
            && (self.crop_width - self.quarter_turned_width as f32).abs() < 1e-3
            && (self.crop_height - self.quarter_turned_height as f32).abs() < 1e-3
            && (self.center_x - self.quarter_turned_width as f32 * 0.5).abs() < 1e-3
            && (self.center_y - self.quarter_turned_height as f32 * 0.5).abs() < 1e-3
    }

    /// Returns the four corners of the safe rotated crop rectangle in quarter-turned source pixel
    /// space (`[top_left, top_right, bottom_right, bottom_left]`).
    pub fn source_corners(&self) -> [(f32, f32); 4] {
        let theta = self.straighten_deg.to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let hw = self.crop_width * 0.5;
        let hh = self.crop_height * 0.5;

        let map = |dx: f32, dy: f32| {
            let sx = self.center_x + dx * cos_t + dy * sin_t;
            let sy = self.center_y - dx * sin_t + dy * cos_t;
            (sx, sy)
        };

        [map(-hw, -hh), map(hw, -hh), map(hw, hh), map(-hw, hh)]
    }

    /// Maps a normalized point `(u, v)` in `[0, 1]^2` on the cropped/straightened output canvas
    /// back to normalized coordinates in the oriented source image (before `quarter_turns`).
    pub fn canvas_norm_to_source_norm(&self, u: f32, v: f32) -> (f32, f32) {
        let dx = (u - 0.5) * self.crop_width;
        let dy = (v - 0.5) * self.crop_height;
        let theta = self.straighten_deg.to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();

        let qx = self.center_x + dx * cos_t + dy * sin_t;
        let qy = self.center_y - dx * sin_t + dy * cos_t;
        let qnu = qx / self.quarter_turned_width.max(1) as f32;
        let qnv = qy / self.quarter_turned_height.max(1) as f32;

        // Invert clockwise quarter_turns from quarter-turned space back to oriented source space.
        match self.quarter_turns % 4 {
            0 => (qnu, qnv),
            1 => (qnv, 1.0 - qnu),
            2 => (1.0 - qnu, 1.0 - qnv),
            _ => (1.0 - qnv, qnu),
        }
    }

    /// Maps a normalized point `(sx, sy)` in `[0, 1]^2` on the oriented source image (before
    /// `quarter_turns`) into normalized coordinates on the cropped/straightened output canvas.
    pub fn source_norm_to_canvas_norm(&self, sx: f32, sy: f32) -> (f32, f32) {
        // Apply clockwise quarter_turns into quarter-turned normalized space.
        let (qnu, qnv) = match self.quarter_turns % 4 {
            0 => (sx, sy),
            1 => (1.0 - sy, sx),
            2 => (1.0 - sx, 1.0 - sy),
            _ => (sy, 1.0 - sx),
        };
        let qx = qnu * self.quarter_turned_width.max(1) as f32;
        let qy = qnv * self.quarter_turned_height.max(1) as f32;

        let rel_x = qx - self.center_x;
        let rel_y = qy - self.center_y;
        let theta = self.straighten_deg.to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();

        // Forward clockwise rotation by +theta into output canvas coordinates.
        let dx = rel_x * cos_t - rel_y * sin_t;
        let dy = rel_x * sin_t + rel_y * cos_t;
        let u = dx / self.crop_width.max(1e-6) + 0.5;
        let v = dy / self.crop_height.max(1e-6) + 0.5;
        (u, v)
    }

    /// Projects a source-space `NormalizedRect` (e.g. an AI detection box) into the cropped and
    /// straightened canvas coordinate space, returning `None` if completely outside the crop.
    pub fn project_source_rect_to_canvas(&self, rect: NormalizedRect) -> Option<NormalizedRect> {
        let corners = [
            self.source_norm_to_canvas_norm(rect.x, rect.y),
            self.source_norm_to_canvas_norm(rect.x + rect.width, rect.y),
            self.source_norm_to_canvas_norm(rect.x + rect.width, rect.y + rect.height),
            self.source_norm_to_canvas_norm(rect.x, rect.y + rect.height),
        ];
        let min_x = corners
            .iter()
            .map(|c| c.0)
            .fold(f32::INFINITY, f32::min)
            .clamp(0.0, 1.0);
        let max_x = corners
            .iter()
            .map(|c| c.0)
            .fold(f32::NEG_INFINITY, f32::max)
            .clamp(0.0, 1.0);
        let min_y = corners
            .iter()
            .map(|c| c.1)
            .fold(f32::INFINITY, f32::min)
            .clamp(0.0, 1.0);
        let max_y = corners
            .iter()
            .map(|c| c.1)
            .fold(f32::NEG_INFINITY, f32::max)
            .clamp(0.0, 1.0);

        let w = max_x - min_x;
        let h = max_y - min_y;
        if w <= 1e-4 || h <= 1e-4 {
            None
        } else {
            Some(NormalizedRect {
                x: min_x,
                y: min_y,
                width: w,
                height: h,
            })
        }
    }
}

/// Computes the exact safe-bounds crop & straighten transform for an oriented source image.
///
/// Guarantees that every corner of the rotated crop rectangle lies within `[0, W_q] x [0, H_q]`.
pub fn compute_safe_crop_transform(
    source_width: u32,
    source_height: u32,
    geometry: CropAndStraighten,
) -> SafeCropTransform {
    let geom = geometry.sanitized();
    let sw = source_width.max(1);
    let sh = source_height.max(1);
    let (qw, qh) = if geom.quarter_turns % 2 == 1 {
        (sh, sw)
    } else {
        (sw, sh)
    };

    let qw_f = qw as f32;
    let qh_f = qh as f32;

    let req_w = (geom.crop.width * qw_f).clamp(1.0, qw_f);
    let req_h = (geom.crop.height * qh_f).clamp(1.0, qh_f);
    let req_cx = (geom.crop.x + geom.crop.width * 0.5) * qw_f;
    let req_cy = (geom.crop.y + geom.crop.height * 0.5) * qh_f;

    let theta = geom.straighten_deg.to_radians();
    let abs_cos = theta.cos().abs();
    let abs_sin = theta.sin().abs();

    // Axis-aligned half-extents of the rotated crop box in quarter-turned pixel space.
    let half_ext_x = 0.5 * (req_w * abs_cos + req_h * abs_sin);
    let half_ext_y = 0.5 * (req_w * abs_sin + req_h * abs_cos);

    // Uniform scale factor ensuring the rotated crop fits inside [0, W_q] x [0, H_q].
    // Leave a tiny floating-point epsilon margin so rotated corners never exceed bounds.
    let max_half_x = (qw_f * 0.5).max(0.5);
    let max_half_y = (qh_f * 0.5).max(0.5);
    let scale_x = if half_ext_x > max_half_x {
        max_half_x / half_ext_x
    } else {
        1.0
    };
    let scale_y = if half_ext_y > max_half_y {
        max_half_y / half_ext_y
    } else {
        1.0
    };
    let inscribed_scale = scale_x.min(scale_y).clamp(1e-4, 1.0);

    let safe_w = (req_w * inscribed_scale).clamp(1.0, qw_f);
    let safe_h = (req_h * inscribed_scale).clamp(1.0, qh_f);

    let safe_half_ext_x = (0.5 * (safe_w * abs_cos + safe_h * abs_sin)).min(max_half_x);
    let safe_half_ext_y = (0.5 * (safe_w * abs_sin + safe_h * abs_cos)).min(max_half_y);

    let min_cx = safe_half_ext_x;
    let max_cx = (qw_f - safe_half_ext_x).max(min_cx);
    let min_cy = safe_half_ext_y;
    let max_cy = (qh_f - safe_half_ext_y).max(min_cy);

    let center_x = req_cx.clamp(min_cx, max_cx);
    let center_y = req_cy.clamp(min_cy, max_cy);

    let output_width = (safe_w.round() as u32).clamp(1, qw);
    let output_height = (safe_h.round() as u32).clamp(1, qh);

    SafeCropTransform {
        source_width: sw,
        source_height: sh,
        quarter_turned_width: qw,
        quarter_turned_height: qh,
        output_width,
        output_height,
        center_x,
        center_y,
        crop_width: safe_w,
        crop_height: safe_h,
        inscribed_scale,
        straighten_deg: geom.straighten_deg,
        quarter_turns: geom.quarter_turns,
    }
}

/// Applies exact clockwise 90-degree rotation steps (`0..=3`) using `orient_buffer`.
pub fn apply_quarter_turns(
    src: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    quarter_turns: u8,
) -> (u32, u32, Vec<u8>) {
    match quarter_turns % 4 {
        0 => (width, height, src.to_vec()),
        1 => orient_buffer(src, width, height, channels, 6), // 90 CW
        2 => orient_buffer(src, width, height, channels, 3), // 180
        _ => orient_buffer(src, width, height, channels, 8), // 270 CW / 90 CCW
    }
}

/// Executes Crop & Straighten (plus optional `max_long_edge` fit) in a single high-quality
/// resampling pass, returning `(final_width, final_height, pixels, transform)`.
pub fn resample_crop_and_straighten(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    pixel_format: PixelFormat,
    geometry: CropAndStraighten,
    max_long_edge: Option<u32>,
    filter: ResampleFilter,
) -> (u32, u32, Vec<u8>, SafeCropTransform) {
    let transform = compute_safe_crop_transform(src_width, src_height, geometry);
    let bpp = pixel_format.bytes_per_pixel();

    let (final_w, final_h) = match max_long_edge {
        Some(edge) => fit_long_edge(transform.output_width, transform.output_height, edge)
            .unwrap_or((transform.output_width, transform.output_height)),
        None => (transform.output_width, transform.output_height),
    };

    // Fast path: identity geometry and no resize needed.
    if transform.is_identity() && final_w == src_width && final_h == src_height {
        return (final_w, final_h, src.to_vec(), transform);
    }

    // Apply exact lossless 90-degree turns if needed.
    let owned_turned: Vec<u8>;
    let (qt_w, qt_h, qt_pixels): (u32, u32, &[u8]) = if transform.quarter_turns == 0 {
        (src_width, src_height, src)
    } else {
        let (w, h, buf) = apply_quarter_turns(src, src_width, src_height, bpp, transform.quarter_turns);
        owned_turned = buf;
        (w, h, &owned_turned)
    };

    // Axis-aligned fast path when straighten_deg == 0.
    if transform.straighten_deg.abs() < 1e-5 {
        let left = (transform.center_x - transform.crop_width * 0.5).clamp(0.0, qt_w as f32);
        let top = (transform.center_y - transform.crop_height * 0.5).clamp(0.0, qt_h as f32);

        // Exact 1:1 integer pixel copy when crop is unscaled and pixel-aligned.
        let is_exact_1to1 = (transform.crop_width - final_w as f32).abs() < 1e-3
            && (transform.crop_height - final_h as f32).abs() < 1e-3
            && (left - left.round()).abs() < 1e-3
            && (top - top.round()).abs() < 1e-3;

        if is_exact_1to1 {
            let x0 = (left.round() as u32).min(qt_w.saturating_sub(final_w));
            let y0 = (top.round() as u32).min(qt_h.saturating_sub(final_h));
            let mut out = vec![0u8; (final_w as usize) * (final_h as usize) * bpp];
            let src_stride = (qt_w as usize) * bpp;
            let dst_stride = (final_w as usize) * bpp;
            let x_byte = (x0 as usize) * bpp;
            for y in 0..(final_h as usize) {
                let s_off = (y0 as usize + y) * src_stride + x_byte;
                let d_off = y * dst_stride;
                out[d_off..d_off + dst_stride]
                    .copy_from_slice(&qt_pixels[s_off..s_off + dst_stride]);
            }
            return (final_w, final_h, out, transform);
        }

        // Separable high-quality 2-pass (H then V) resampling of the axis-aligned crop region.
        let pixels = resample_axis_aligned_separable(
            qt_pixels,
            qt_w,
            qt_h,
            bpp,
            left,
            top,
            transform.crop_width,
            transform.crop_height,
            final_w,
            final_h,
            filter,
        );
        return (final_w, final_h, pixels, transform);
    }

    // General rotated-crop resampling (straighten_deg != 0).
    let pixels = resample_rotated_2d(
        qt_pixels,
        qt_w,
        qt_h,
        bpp,
        &transform,
        final_w,
        final_h,
        filter,
    );
    (final_w, final_h, pixels, transform)
}

#[derive(Clone)]
struct AxisKernel {
    start: i32,
    weights: Vec<f32>,
}

fn build_1d_kernels(
    src_len: u32,
    roi_origin: f32,
    roi_extent: f32,
    dst_len: u32,
    filter: ResampleFilter,
) -> Vec<AxisKernel> {
    let step = roi_extent / dst_len.max(1) as f32;
    let downscale = step.max(1.0);
    let base_support = filter.support_radius();
    let support = base_support * downscale;
    let inv_scale = 1.0 / downscale;
    let max_idx = src_len.saturating_sub(1) as i32;

    let mut kernels = Vec::with_capacity(dst_len as usize);
    for d in 0..dst_len {
        let center = roi_origin + (d as f32 + 0.5) * step - 0.5;
        let first = (center - support).floor() as i32;
        let last = (center + support).ceil() as i32;
        let clamped_first = first.max(0);
        let clamped_last = last.min(max_idx);

        let mut weights = Vec::with_capacity((clamped_last - clamped_first + 1).max(1) as usize);
        let mut sum = 0.0f32;
        for s in clamped_first..=clamped_last {
            let w = filter.weight((s as f32 - center) * inv_scale);
            weights.push(w);
            sum += w;
        }
        if sum.abs() > 1e-8 {
            let inv = 1.0 / sum;
            for w in &mut weights {
                *w *= inv;
            }
        } else {
            weights.clear();
            let nearest = (center.round() as i32).clamp(0, max_idx);
            kernels.push(AxisKernel {
                start: nearest,
                weights: vec![1.0],
            });
            continue;
        }

        kernels.push(AxisKernel {
            start: clamped_first,
            weights,
        });
    }
    kernels
}

#[allow(clippy::too_many_arguments)]
fn resample_axis_aligned_separable(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    bpp: usize,
    roi_x: f32,
    roi_y: f32,
    roi_w: f32,
    roi_h: f32,
    dst_w: u32,
    dst_h: u32,
    filter: ResampleFilter,
) -> Vec<u8> {
    let x_kernels = build_1d_kernels(src_w, roi_x, roi_w, dst_w, filter);
    let y_kernels = build_1d_kernels(src_h, roi_y, roi_h, dst_h, filter);

    // Restrict horizontal intermediate pass to only the source rows actually referenced by y_kernels.
    let min_src_y = y_kernels
        .iter()
        .map(|k| k.start as usize)
        .min()
        .unwrap_or(0);
    let max_src_y = y_kernels
        .iter()
        .map(|k| k.start as usize + k.weights.len().saturating_sub(1))
        .max()
        .unwrap_or(0)
        .min(src_h.saturating_sub(1) as usize);
    let active_rows = max_src_y - min_src_y + 1;

    // Pass 1: Horizontal resample into f32 intermediate buffer [active_rows x dst_w x bpp].
    let dst_w_us = dst_w as usize;
    let src_w_us = src_w as usize;
    let mut temp = vec![0.0f32; active_rows * dst_w_us * bpp];

    let h_threads = worker_thread_count(active_rows * dst_w_us);
    let h_pass = |row_offset: usize, out_slice: &mut [f32]| {
        let row_stride_f = dst_w_us * bpp;
        for (local_y, dst_row) in out_slice.chunks_exact_mut(row_stride_f).enumerate() {
            let sy = min_src_y + row_offset + local_y;
            let src_row_base = sy * src_w_us * bpp;
            for (dx, xk) in x_kernels.iter().enumerate() {
                let mut acc = [0.0f32; 4];
                let start = xk.start as usize;
                for (i, &w) in xk.weights.iter().enumerate() {
                    let s_idx = src_row_base + (start + i) * bpp;
                    for c in 0..bpp {
                        acc[c] += src[s_idx + c] as f32 * w;
                    }
                }
                let d_idx = dx * bpp;
                dst_row[d_idx..d_idx + bpp].copy_from_slice(&acc[..bpp]);
            }
        }
    };

    if h_threads <= 1 {
        h_pass(0, &mut temp);
    } else {
        let rows_per_chunk = active_rows.div_ceil(h_threads);
        let chunk_floats = rows_per_chunk * dst_w_us * bpp;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in temp.chunks_mut(chunk_floats).enumerate() {
                let row_offset = chunk_idx * rows_per_chunk;
                scope.spawn(move || h_pass(row_offset, chunk));
            }
        });
    }

    // Pass 2: Vertical resample from f32 temp into u8 output [dst_h x dst_w x bpp].
    let dst_h_us = dst_h as usize;
    let mut out = vec![0u8; dst_h_us * dst_w_us * bpp];
    let v_threads = worker_thread_count(dst_h_us * dst_w_us);
    let temp_ref = &temp;
    let yk_ref = &y_kernels;

    let v_pass = |dst_y_offset: usize, out_slice: &mut [u8]| {
        let row_stride = dst_w_us * bpp;
        for (local_y, dst_row) in out_slice.chunks_exact_mut(row_stride).enumerate() {
            let yk = &yk_ref[dst_y_offset + local_y];
            let y_start = yk.start as usize - min_src_y;

            // Accumulate row-wise for cache-friendly sequential memory access.
            let mut row_acc = vec![0.0f32; row_stride];
            for (i, &w) in yk.weights.iter().enumerate() {
                let t_off = (y_start + i) * row_stride;
                let t_row = &temp_ref[t_off..t_off + row_stride];
                for (acc, &val) in row_acc.iter_mut().zip(t_row.iter()) {
                    *acc += val * w;
                }
            }
            for (dst_byte, &val) in dst_row.iter_mut().zip(row_acc.iter()) {
                *dst_byte = (val.clamp(0.0, 255.0) + 0.5) as u8;
            }
        }
    };

    if v_threads <= 1 {
        v_pass(0, &mut out);
    } else {
        let rows_per_chunk = dst_h_us.div_ceil(v_threads);
        let chunk_bytes = rows_per_chunk * dst_w_us * bpp;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in out.chunks_mut(chunk_bytes).enumerate() {
                let row_offset = chunk_idx * rows_per_chunk;
                scope.spawn(move || v_pass(row_offset, chunk));
            }
        });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn resample_rotated_2d(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    bpp: usize,
    transform: &SafeCropTransform,
    dst_w: u32,
    dst_h: u32,
    filter: ResampleFilter,
) -> Vec<u8> {
    let dst_w_us = dst_w as usize;
    let dst_h_us = dst_h as usize;
    let src_w_i = src_w as i32;
    let src_h_i = src_h as i32;
    let src_stride = (src_w as usize) * bpp;

    let step_x = transform.crop_width / dst_w.max(1) as f32;
    let step_y = transform.crop_height / dst_h.max(1) as f32;
    let downscale = step_x.max(step_y).max(1.0);
    let inv_scale = 1.0 / downscale;
    let support = filter.support_radius() * downscale;

    let theta = transform.straighten_deg.to_radians();
    let cos_t = theta.cos();
    let sin_t = theta.sin();
    let half_w = transform.crop_width * 0.5;
    let half_h = transform.crop_height * 0.5;
    let cx = transform.center_x;
    let cy = transform.center_y;

    let mut out = vec![0u8; dst_h_us * dst_w_us * bpp];

    // Stack-allocated tap buffers handle typical scales without heap allocations per pixel.
    const MAX_STACK_TAPS: usize = 32;

    let render_rows = |y_offset: usize, out_slice: &mut [u8]| {
        let row_stride = dst_w_us * bpp;
        let mut wx_buf = [0.0f32; MAX_STACK_TAPS];
        let mut wy_buf = [0.0f32; MAX_STACK_TAPS];
        let mut wx_vec = Vec::new();
        let mut wy_vec = Vec::new();

        for (local_y, dst_row) in out_slice.chunks_exact_mut(row_stride).enumerate() {
            let py = y_offset + local_y;
            let dy = (py as f32 + 0.5) * step_y - half_h;
            let base_sx = cx + dy * sin_t - 0.5;
            let base_sy = cy + dy * cos_t - 0.5;

            for px in 0..dst_w_us {
                let dx = (px as f32 + 0.5) * step_x - half_w;
                let sx = base_sx + dx * cos_t;
                let sy = base_sy - dx * sin_t;

                let x0 = (sx - support).floor() as i32;
                let x1 = (sx + support).ceil() as i32;
                let y0 = (sy - support).floor() as i32;
                let y1 = (sy + support).ceil() as i32;

                let nx = (x1 - x0 + 1).max(1) as usize;
                let ny = (y1 - y0 + 1).max(1) as usize;

                let wx: &mut [f32] = if nx <= MAX_STACK_TAPS {
                    &mut wx_buf[..nx]
                } else {
                    wx_vec.resize(nx, 0.0);
                    &mut wx_vec[..nx]
                };
                let wy: &mut [f32] = if ny <= MAX_STACK_TAPS {
                    &mut wy_buf[..ny]
                } else {
                    wy_vec.resize(ny, 0.0);
                    &mut wy_vec[..ny]
                };

                let mut sum_wx = 0.0f32;
                for (i, slot) in wx.iter_mut().enumerate() {
                    let w = filter.weight(((x0 + i as i32) as f32 - sx) * inv_scale);
                    *slot = w;
                    sum_wx += w;
                }
                let mut sum_wy = 0.0f32;
                for (j, slot) in wy.iter_mut().enumerate() {
                    let w = filter.weight(((y0 + j as i32) as f32 - sy) * inv_scale);
                    *slot = w;
                    sum_wy += w;
                }

                let mut acc = [0.0f32; 4];
                if sum_wx.abs() > 1e-8 && sum_wy.abs() > 1e-8 {
                    let inv_wx = 1.0 / sum_wx;
                    let inv_wy = 1.0 / sum_wy;
                    for slot in wx.iter_mut() {
                        *slot *= inv_wx;
                    }
                    for slot in wy.iter_mut() {
                        *slot *= inv_wy;
                    }

                    for (j, &wj) in wy.iter().enumerate() {
                        if wj == 0.0 {
                            continue;
                        }
                        let iy = (y0 + j as i32).clamp(0, src_h_i - 1) as usize;
                        let row_base = iy * src_stride;
                        let mut row_acc = [0.0f32; 4];
                        for (i, &wi) in wx.iter().enumerate() {
                            if wi == 0.0 {
                                continue;
                            }
                            let ix = (x0 + i as i32).clamp(0, src_w_i - 1) as usize;
                            let s_idx = row_base + ix * bpp;
                            for c in 0..bpp {
                                row_acc[c] += src[s_idx + c] as f32 * wi;
                            }
                        }
                        for c in 0..bpp {
                            acc[c] += row_acc[c] * wj;
                        }
                    }
                } else {
                    let ix = (sx.round() as i32).clamp(0, src_w_i - 1) as usize;
                    let iy = (sy.round() as i32).clamp(0, src_h_i - 1) as usize;
                    let s_idx = iy * src_stride + ix * bpp;
                    for c in 0..bpp {
                        acc[c] = src[s_idx + c] as f32;
                    }
                }

                let d_idx = px * bpp;
                for c in 0..bpp {
                    dst_row[d_idx + c] = (acc[c].clamp(0.0, 255.0) + 0.5) as u8;
                }
            }
        }
    };

    let threads = worker_thread_count(dst_w_us * dst_h_us);
    if threads <= 1 {
        render_rows(0, &mut out);
    } else {
        let rows_per_chunk = dst_h_us.div_ceil(threads);
        let chunk_bytes = rows_per_chunk * dst_w_us * bpp;
        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in out.chunks_mut(chunk_bytes).enumerate() {
                let y_offset = chunk_idx * rows_per_chunk;
                scope.spawn(move || render_rows(y_offset, chunk));
            }
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_crop_transform_never_exposes_out_of_bounds_corners() {
        for &angle in &[-45.0, -22.5, -7.0, 0.0, 5.0, 15.0, 30.0, 45.0] {
            for crop in [
                NormalizedRect::default(),
                NormalizedRect::new(0.0, 0.0, 0.4, 0.4),
                NormalizedRect::new(0.6, 0.6, 0.4, 0.4),
                NormalizedRect::new(0.1, 0.2, 0.7, 0.5),
            ] {
                for turns in 0..4u8 {
                    let geom = CropAndStraighten {
                        crop,
                        straighten_deg: angle,
                        quarter_turns: turns,
                        aspect_ratio_lock: None,
                    };
                    let t = compute_safe_crop_transform(600, 400, geom);
                    let qw = t.quarter_turned_width as f32;
                    let qh = t.quarter_turned_height as f32;
                    for (cx, cy) in t.source_corners() {
                        assert!(
                            cx >= -1e-3 && cx <= qw + 1e-3 && cy >= -1e-3 && cy <= qh + 1e-3,
                            "corner ({cx}, {cy}) escaped [0,{qw}]x[0,{qh}] for angle={angle}, crop={crop:?}, turns={turns}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn straighten_solid_color_image_produces_zero_black_triangles() {
        let w = 240u32;
        let h = 160u32;
        let mut src = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..(w * h) {
            src.extend_from_slice(&[180, 120, 60]);
        }

        for &angle in &[-45.0, -12.5, 8.25, 45.0] {
            let geom = CropAndStraighten {
                crop: NormalizedRect::default(),
                straighten_deg: angle,
                quarter_turns: 0,
                aspect_ratio_lock: None,
            };
            let (ow, oh, pixels, t) = resample_crop_and_straighten(
                &src,
                w,
                h,
                PixelFormat::Rgb8,
                geom,
                None,
                ResampleFilter::Lanczos3,
            );
            assert_eq!((ow, oh), (t.output_width, t.output_height));
            assert!(t.inscribed_scale < 1.0);
            for px in pixels.chunks_exact(3) {
                assert!(
                    (px[0] as i32 - 180).abs() <= 1
                        && (px[1] as i32 - 120).abs() <= 1
                        && (px[2] as i32 - 60).abs() <= 1,
                    "unexpected pixel {px:?} at angle {angle} (possible black triangle)"
                );
            }
        }
    }

    #[test]
    fn source_canvas_coordinate_mapping_roundtrips() {
        let geom = CropAndStraighten {
            crop: NormalizedRect::new(0.15, 0.2, 0.6, 0.5),
            straighten_deg: 12.0,
            quarter_turns: 1,
            aspect_ratio_lock: None,
        };
        let t = compute_safe_crop_transform(1200, 800, geom);
        for &(u, v) in &[(0.1, 0.2), (0.5, 0.5), (0.85, 0.75)] {
            let (sx, sy) = t.canvas_norm_to_source_norm(u, v);
            let (u2, v2) = t.source_norm_to_canvas_norm(sx, sy);
            assert!((u - u2).abs() < 1e-4 && (v - v2).abs() < 1e-4);
        }
    }
}
