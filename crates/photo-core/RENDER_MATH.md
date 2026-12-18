# `photo-core` Canonical Render Math Specification

This document specifies the exact mathematical pipeline implemented by `crates/photo-core/src/render`.
Hardware-accelerated live preview shaders (**Apple Metal / Core Image** on iOS/iPadOS/macOS, **Qt RHI** on desktop, **Vulkan** on Android) MUST implement these equations so live editing matches `photo-core`'s authoritative CPU export output.

## Parity Thresholds

Automated cross-platform render parity tests (using `photo_core::compare_image_buffers` / `PhotoFFI.compareImageBuffers`) should verify:

| Test Case | Minimum PSNR | Maximum Mean CIE76 ΔE |
| --- | --- | --- |
| Light & Color (all 6 sliders active) | `>= 48.0 dB` | `<= 0.35` |
| Crop & Straighten (rotated resampling) | `>= 40.0 dB` | `<= 0.75` |
| Blur Region (Gaussian + rounded SDF mask) | `>= 42.0 dB` | `<= 0.60` |
| Placed Image (premultiplied alpha + rotation) | `>= 44.0 dB` | `<= 0.50` |
| Full composite (all stages combined) | `>= 40.0 dB` | `<= 0.80` |

---

## Pipeline Order

Every photo is evaluated from an **EXIF-oriented** source image `(W_0, H_0)` in three deterministic stages:

1. **Stage 1 — Source Geometry (`CropAndStraighten` + optional `max_long_edge` fit)**
2. **Stage 2 — Canonical Light & Color (`LightAndColor`)**
3. **Stage 3 — Overlay Layer Stack (`layers[1..]` bottom-to-top)**
   - Visible `BlurRegion` layers
   - Visible `PlacedImage` layers

> **Linear RAW path (`render_linear_image`):** When developing a linear floating-point RAW buffer (`DecodedLinearImage`), Stage 2 runs directly on linear `f32` channels prior to 8-bit quantization so HDR highlight headroom (`> 1.0`) is preserved for negative `highlights` recovery.

---

## Stage 1: Crop & Straighten Geometry

Input parameters (sanitized):
- `quarter_turns` ∈ `{0, 1, 2, 3}` (clockwise 90° rotations)
- `crop = NormalizedRect { x, y, width, height }` in `[0, 1]^2` relative to quarter-turned dimensions `(W_q, H_q)`
- `straighten_deg` ∈ `[-45.0, +45.0]` (clockwise image rotation around crop center)

### 1.1 Quarter Turns
Apply clockwise 90° turns first:
- `quarter_turns % 2 == 1` ⇒ `(W_q, H_q) = (H_0, W_0)`, otherwise `(W_q, H_q) = (W_0, H_0)`.

### 1.2 Automatic Safe-Bounds Clamping (Zero Black Triangles)
Let:
- `req_w = clamp(crop.width * W_q, 1.0, W_q)`
- `req_h = clamp(crop.height * H_q, 1.0, H_q)`
- `req_cx = (crop.x + 0.5 * crop.width) * W_q`
- `req_cy = (crop.y + 0.5 * crop.height) * H_q`
- `theta = radians(straighten_deg)`

Axis-aligned half-extents of the rotated crop box in `(W_q, H_q)` pixel space:
```text
half_ext_x = 0.5 * (req_w * |cos(theta)| + req_h * |sin(theta)|)
half_ext_y = 0.5 * (req_w * |sin(theta)| + req_h * |cos(theta)|)
```

Uniform inscribed shrink factor preserving crop aspect ratio:
```text
scale_x = (half_ext_x > 0.5 * W_q) ? (0.5 * W_q / half_ext_x) : 1.0
scale_y = (half_ext_y > 0.5 * H_q) ? (0.5 * H_q / half_ext_y) : 1.0
inscribed_scale = clamp(min(scale_x, scale_y), 1e-4, 1.0)

crop_width  = clamp(req_w * inscribed_scale, 1.0, W_q)
crop_height = clamp(req_h * inscribed_scale, 1.0, H_q)

safe_half_ext_x = min(0.5 * (crop_width * |cos(theta)| + crop_height * |sin(theta)|), 0.5 * W_q)
safe_half_ext_y = min(0.5 * (crop_width * |sin(theta)| + crop_height * |cos(theta)|), 0.5 * H_q)

center_x = clamp(req_cx, safe_half_ext_x, W_q - safe_half_ext_x)
center_y = clamp(req_cy, safe_half_ext_y, H_q - safe_half_ext_y)

output_width  = clamp(round(crop_width),  1, W_q)
output_height = clamp(round(crop_height), 1, H_q)
```

### 1.3 Inverse Mapping (Destination Pixel → Quarter-Turned Source Pixel)
For output pixel `(px, py)` in `[0, final_w) x [0, final_h)` with pixel center `(px + 0.5, py + 0.5)`:
```text
dx = (px + 0.5) * (crop_width  / final_w) - 0.5 * crop_width
dy = (py + 0.5) * (crop_height / final_h) - 0.5 * crop_height

sx = center_x + dx * cos(theta) + dy * sin(theta) - 0.5
sy = center_y - dx * sin(theta) + dy * cos(theta) - 0.5
```
Sample at `(sx, sy)` with `Lanczos3` (authoritative export) or `CatmullRom` (preview), widening filter support by `max(1.0, max(crop_width / final_w, crop_height / final_h))` when downscaling.

---

## Stage 2: Canonical Light & Color Pipeline

Constants:
- Rec. 709 luma weights: `LUMA = (0.2126, 0.7152, 0.0722)`
- `WB_TEMP_STRENGTH = 0.35`
- `WB_TINT_STRENGTH = 0.25`
- `HIGHLIGHT_SHADOW_EV_RANGE = 1.5`
- `SHADOW_MASK_UPPER = 0.65`
- `HIGHLIGHT_MASK_LOWER = 0.35`
- `NEGATIVE_CONTRAST_SCALE = 0.75`

### 2.1 sRGB Transfer Functions (IEC 61966-2-1)
```glsl
float srgb_to_linear(float s) {
    float c = clamp(s, 0.0, 1.0);
    return (c <= 0.04045) ? (c / 12.92) : pow((c + 0.055) / 1.055, 2.4);
}

float linear_to_srgb(float l) {
    float c = clamp(l, 0.0, 1.0);
    return (c <= 0.0031308) ? (12.92 * c) : (1.055 * pow(c, 1.0 / 2.4) - 0.055);
}
```

### 2.2 White Balance Gains (Precomputed Uniforms)
For `temperature ∈ [-1.0, 1.0]` and `tint ∈ [-1.0, 1.0]`:
```glsl
float raw_r = exp( 0.35 * temperature + 0.125 * tint);
float raw_g = exp(                    - 0.125 * tint);
float raw_b = exp(-0.35 * temperature + 0.125 * tint);
float luma  = 0.2126 * raw_r + 0.7152 * raw_g + 0.0722 * raw_b;
vec3 wb_gain = vec3(raw_r, raw_g, raw_b) / luma;
```

### 2.3 Exposure (EV Stops)
For `exposure_ev ∈ [-5.0, +5.0]`:
```glsl
float exposure_scale = exp2(exposure_ev);
vec3 lin = max(linear_rgb, 0.0) * wb_gain * exposure_scale;
```

### 2.4 Highlights & Shadows (Chromaticity-Preserving EV Scaling)
For `highlights ∈ [-1.0, 1.0]` and `shadows ∈ [-1.0, 1.0]`:
```glsl
float Y = max(dot(lin, vec3(0.2126, 0.7152, 0.0722)), 0.0);
float p = (Y >= 1.0) ? 1.0 : linear_to_srgb(Y);

float s_t = 1.0 - smoothstep(0.0, 0.65, p);
float w_shadows = s_t * s_t;

float h_t = smoothstep(0.35, 1.0, p);
float w_highlights = h_t * h_t;

float delta_ev = 1.5 * (shadows * w_shadows + highlights * w_highlights);
lin *= exp2(delta_ev);
```

### 2.5 Display Clamp, sRGB Encode & Perceptual Contrast
For `contrast ∈ [-1.0, 1.0]`:
```glsl
vec3 srgb = vec3(linear_to_srgb(lin.r), linear_to_srgb(lin.g), linear_to_srgb(lin.b));

float apply_contrast(float x, float contrast) {
    float c = clamp(x, 0.0, 1.0);
    if (contrast > 0.0) {
        float gamma = exp2(contrast);
        return (c <= 0.5)
            ? 0.5 * pow(2.0 * c, gamma)
            : 1.0 - 0.5 * pow(2.0 * (1.0 - c), gamma);
    } else if (contrast < 0.0) {
        return clamp(0.5 + (c - 0.5) * (1.0 + 0.75 * contrast), 0.0, 1.0);
    }
    return c;
}
```
Output 8-bit quantization: `uint8(floor(clamp(srgb, 0.0, 1.0) * 255.0 + 0.5))`.

---

## Stage 3: Overlay Layer Compositing

Iterate `layers[1..]` bottom-to-top, skipping any layer with `visible == false`.

### 3.1 Blur Region (`BlurRegionLayer`)
- Resolution-independent Gaussian standard deviation:
  ```text
  sigma = max(canvas_width, canvas_height) * 0.03 * intensity
  ```
- With `pixelated = true`, use square tiles of side `2 * max(2, round(sigma / 2)) + 1` pixels anchored at the canvas top left. Each tile uses the mean RGB of the underlying composite, repeating edge pixels for partial tiles. Both effects use the same mask and leave the canvas unchanged at zero intensity.
- Region pixel geometry:
  - `cx = (bounds.x + 0.5 * bounds.width) * canvas_width`
  - `cy = (bounds.y + 0.5 * bounds.height) * canvas_height`
  - `half_w = max(0.5 * bounds.width * canvas_width, 0.5)`
  - `half_h = max(0.5 * bounds.height * canvas_height, 0.5)`
  - `corner_radius = border_radius * min(half_w, half_h)`
- Local rotated coordinates at pixel center `(x + 0.5, y + 0.5)` for `phi = radians(rotation_deg)`:
  ```glsl
  float dx = (x + 0.5) - cx;
  float dy = (y + 0.5) - cy;
  float lx =  dx * cos(phi) + dy * sin(phi);
  float ly = -dx * sin(phi) + dy * cos(phi);
  ```
- Rounded-rectangle SDF & smooth 1.5 px anti-aliased mask:
  ```glsl
  vec2 q = abs(vec2(lx, ly)) - (vec2(half_w, half_h) - corner_radius);
  float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - corner_radius;
  float alpha = 1.0 - smoothstep(-0.75, 0.75, d);
  ```
- For circles use `d = length(vec2(lx, ly)) - min(half_w, half_h)`.
- For ellipses let `r = vec2(half_w, half_h)`, `uv = vec2(lx, ly) / r` and use
  `d = (dot(uv, uv) - 1.0) / max(2.0 * length(uv / r), 1e-8)`.
  Both use the same smoothstep as rectangles. Missing shape fields default to rectangles.
- Brush centerline samples are normalized to the layer bounds. Transform them to canvas pixels
  and stroke consecutive segments with round caps, using `diameter * min(half_w, half_h)` as
  the radius. Take the maximum coverage across segments, including a circular first dab.
  Each stroke blends once even where the path crosses itself.
- Blend: `out_rgb = mix(canvas_rgb, gaussian_blurred_rgb, alpha)`.

### 3.2 Placed Image (`PlacedImageLayer`)
- Premultiply straight RGBA overlay channels before any downsampling or rotated bilinear sampling:
  `src_premul = vec4(rgb * a, a)`.
- Out-of-bounds overlay samples evaluate to `vec4(0.0)` for clean rotated edge anti-aliasing.
- Scale by `opacity ∈ [0.0, 1.0]`: `src = src_premul * opacity`.
- Porter-Duff Source-Over composite:
  ```glsl
  out_rgb = src.rgb + dst_rgb * (1.0 - src.a);
  out_a   = src.a   + dst_a   * (1.0 - src.a); // RGBA output
  ```
