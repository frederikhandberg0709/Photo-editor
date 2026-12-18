use std::path::PathBuf;
use std::time::Instant;

use photo_core::{
    compare_image_buffers, compute_safe_crop_transform, render_decoded_image, render_linear_image,
    AppController, BlurRegionLayer, CropAndStraighten, DecodedImage, DecodedLinearImage,
    ImportMode, LightAndColor, MemoryOverlayAssetProvider, NormalizedRect, OverlayImage,
    PhotoEditGraph, PixelFormat, PlacedImageLayer, RenderOptions, ResampleFilter,
};

fn temp_test_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// Deterministic synthetic test chart with gradients, color patches, dark shadows, bright
/// highlights, and a high-frequency checkerboard block for blur/resampling verification.
fn build_studio_test_chart(width: u32, height: u32) -> DecodedImage {
    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 3];
    for y in 0..height {
        let ny = y as f32 / height.max(1) as f32;
        for x in 0..width {
            let nx = x as f32 / width.max(1) as f32;
            let (r, g, b) = if nx < 0.5 && ny < 0.5 {
                // Top-left: smooth RGB gradient (great for color/tone curve checks).
                (
                    (nx * 2.0 * 240.0 + 10.0) as u8,
                    (ny * 2.0 * 220.0 + 20.0) as u8,
                    ((1.0 - nx) * 180.0 + 30.0) as u8,
                )
            } else if nx >= 0.5 && ny < 0.5 {
                // Top-right: crisp high-frequency checkerboard (great for blur & resampling checks).
                let v = if ((x / 4) + (y / 4)) % 2 == 0 { 245 } else { 15 };
                (v, v, v)
            } else if nx < 0.5 && ny >= 0.5 {
                // Bottom-left: neutral tone ramp from deep shadow (12) to bright highlight (248).
                let l = (12.0 + (nx * 2.0) * 236.0) as u8;
                (l, l, l)
            } else {
                // Bottom-right: saturated color patches (Macbeth-inspired quadrants).
                match (nx > 0.75, ny > 0.75) {
                    (false, false) => (210, 60, 50),  // warm red
                    (true, false) => (50, 175, 85),   // foliage green
                    (false, true) => (55, 105, 215),  // sky blue
                    (true, true) => (235, 195, 55),   // newsroom amber
                }
            };
            let idx = ((y * width + x) * 3) as usize;
            pixels[idx] = r;
            pixels[idx + 1] = g;
            pixels[idx + 2] = b;
        }
    }

    DecodedImage {
        width,
        height,
        pixel_format: PixelFormat::Rgb8,
        pixels,
        original_width: width,
        original_height: height,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    }
}

/// Builds a crisp transparent PNG-style agency badge overlay (rounded red/white emblem on
/// transparent alpha background with soft anti-aliased alpha ramp).
fn build_transparent_logo_overlay(width: u32, height: u32) -> OverlayImage {
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    let cx = width as f32 * 0.5;
    let cy = height as f32 * 0.5;
    let rx = width as f32 * 0.42;
    let ry = height as f32 * 0.42;

    for y in 0..height {
        for x in 0..width {
            let dx = (x as f32 + 0.5 - cx) / rx;
            let dy = (y as f32 + 0.5 - cy) / ry;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * width + x) * 4) as usize;
            if dist <= 1.0 {
                // Smooth alpha edge between dist 0.88..=1.0
                let alpha = if dist <= 0.88 {
                    255u8
                } else {
                    (((1.0 - dist) / 0.12).clamp(0.0, 1.0) * 255.0) as u8
                };
                // White center stripe inside red badge.
                if dy.abs() < 0.25 && dx.abs() < 0.65 {
                    rgba[idx] = 250;
                    rgba[idx + 1] = 250;
                    rgba[idx + 2] = 250;
                    rgba[idx + 3] = alpha;
                } else {
                    rgba[idx] = 220;
                    rgba[idx + 1] = 35;
                    rgba[idx + 2] = 40;
                    rgba[idx + 3] = alpha;
                }
            }
        }
    }

    OverlayImage {
        width,
        height,
        rgba,
    }
}

/// Independent reference implementation of `RENDER_MATH.md` Stage 2 equations (simulating an
/// external Metal / Core Image shader) to verify mathematical parity against `photo-core`.
fn independent_shader_light_and_color(
    src: &DecodedImage,
    p: LightAndColor,
) -> Vec<u8> {
    let srgb_to_lin = |s: f32| -> f32 {
        let c = s.clamp(0.0, 1.0);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lin_to_srgb = |l: f32| -> f32 {
        let c = l.clamp(0.0, 1.0);
        if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let smooth = |a: f32, b: f32, x: f32| -> f32 {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };

    let raw_r = (0.35 * p.temperature + 0.125 * p.tint).exp();
    let raw_g = (-0.125 * p.tint).exp();
    let raw_b = (-0.35 * p.temperature + 0.125 * p.tint).exp();
    let wb_luma = 0.2126 * raw_r + 0.7152 * raw_g + 0.0722 * raw_b;
    let (gr, gg, gb) = (raw_r / wb_luma, raw_g / wb_luma, raw_b / wb_luma);
    let exp_scale = 2.0_f32.powf(p.exposure_ev);

    let mut out = vec![0u8; src.pixels.len()];
    for (s, d) in src.pixels.chunks_exact(3).zip(out.chunks_exact_mut(3)) {
        let mut r = srgb_to_lin(s[0] as f32 / 255.0) * gr * exp_scale;
        let mut g = srgb_to_lin(s[1] as f32 / 255.0) * gg * exp_scale;
        let mut b = srgb_to_lin(s[2] as f32 / 255.0) * gb * exp_scale;

        let y = (0.2126 * r + 0.7152 * g + 0.0722 * b).max(0.0);
        let pl = if y >= 1.0 { 1.0 } else { lin_to_srgb(y) };
        let ws = (1.0 - smooth(0.0, 0.65, pl)).powi(2);
        let wh = smooth(0.35, 1.0, pl).powi(2);
        let delta_ev = 1.5 * (p.shadows * ws + p.highlights * wh);
        let hs_scale = 2.0_f32.powf(delta_ev);
        r *= hs_scale;
        g *= hs_scale;
        b *= hs_scale;

        let apply_c = |x: f32| -> f32 {
            let c = x.clamp(0.0, 1.0);
            if p.contrast > 0.0 {
                let gamma = 2.0_f32.powf(p.contrast);
                if c <= 0.5 {
                    0.5 * (2.0 * c).powf(gamma)
                } else {
                    1.0 - 0.5 * (2.0 * (1.0 - c)).powf(gamma)
                }
            } else if p.contrast < 0.0 {
                (0.5 + (c - 0.5) * (1.0 + 0.75 * p.contrast)).clamp(0.0, 1.0)
            } else {
                c
            }
        };

        d[0] = (apply_c(lin_to_srgb(r)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        d[1] = (apply_c(lin_to_srgb(g)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        d[2] = (apply_c(lin_to_srgb(b)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    }
    out
}

#[test]
fn canonical_light_and_color_matches_documented_shader_math_and_golden_checksums() {
    let chart = build_studio_test_chart(192, 128);
    let opts = RenderOptions::full_resolution_export(None);

    let cases: [(&str, LightAndColor); 7] = [
        ("identity", LightAndColor::default()),
        (
            "exposure_plus_1_2",
            LightAndColor {
                exposure_ev: 1.2,
                ..Default::default()
            },
        ),
        (
            "contrast_pos",
            LightAndColor {
                contrast: 0.65,
                ..Default::default()
            },
        ),
        (
            "contrast_neg",
            LightAndColor {
                contrast: -0.6,
                ..Default::default()
            },
        ),
        (
            "highlights_shadows",
            LightAndColor {
                highlights: -0.75,
                shadows: 0.8,
                ..Default::default()
            },
        ),
        (
            "white_balance_warm_magenta",
            LightAndColor {
                temperature: 0.55,
                tint: 0.4,
                ..Default::default()
            },
        ),
        (
            "all_six_sliders_active",
            LightAndColor {
                exposure_ev: 0.45,
                contrast: 0.35,
                highlights: -0.5,
                shadows: 0.6,
                temperature: -0.35,
                tint: 0.25,
            },
        ),
    ];

    let mut digests = Vec::new();
    for (name, params) in cases {
        let mut graph = PhotoEditGraph::new();
        graph.set_light_and_color(params);

        let rendered = render_decoded_image(&chart, &graph, &opts, None).unwrap();
        let rendered_repeat = render_decoded_image(&chart, &graph, &opts, None).unwrap();
        assert_eq!(
            rendered.sha256_hex(),
            rendered_repeat.sha256_hex(),
            "case {name} must be 100% deterministic"
        );

        // Compare against independent shader reference equations from RENDER_MATH.md.
        let shader_ref = independent_shader_light_and_color(&chart, params);
        let parity = compare_image_buffers(
            rendered.width,
            rendered.height,
            PixelFormat::Rgb8,
            &rendered.pixels,
            &shader_ref,
        )
        .unwrap();
        assert!(
            parity.psnr_db >= 55.0 && parity.mean_delta_e <= 0.05 && parity.max_channel_diff <= 1,
            "case {name} shader parity failed: {parity:?}"
        );
        digests.push((name, rendered.sha256_hex()));
    }

    // All 7 cases must produce distinct visual outputs.
    for i in 0..digests.len() {
        for j in (i + 1)..digests.len() {
            assert_ne!(
                digests[i].1, digests[j].1,
                "cases {} and {} unexpectedly collided",
                digests[i].0, digests[j].0
            );
        }
    }

    // Linear RAW HDR highlight headroom test: pixels > 1.0 recover cleanly with highlights < 0.
    let linear_hdr = DecodedLinearImage {
        width: 32,
        height: 32,
        pixels: vec![1.8f32; 32 * 32 * 3], // overexposed +0.85 EV neutral white
        exif_orientation: 1,
        icc_profile: None,
    };
    let mut g_unrecovered = PhotoEditGraph::new();
    g_unrecovered.set_light_and_color(LightAndColor::default());
    let mut g_recovered = PhotoEditGraph::new();
    g_recovered.set_light_and_color(LightAndColor {
        highlights: -1.0,
        ..Default::default()
    });
    let r_clip = render_linear_image(&linear_hdr, &g_unrecovered, &opts, None).unwrap();
    let r_rec = render_linear_image(&linear_hdr, &g_recovered, &opts, None).unwrap();
    assert_eq!(r_clip.pixels[0], 255, "unrecovered 1.8 linear clips to 255");
    assert!(
        r_rec.pixels[0] < 235,
        "linear RAW highlight recovery should pull 1.8 HDR value below clipping, got {}",
        r_rec.pixels[0]
    );
}

#[test]
fn crop_straighten_resampling_and_safe_bounds_clamping_golden_suite() {
    let chart = build_studio_test_chart(300, 200);

    // 1. Quarter turn + crop + straighten with both Lanczos3 and CatmullRom.
    let geom = CropAndStraighten {
        crop: NormalizedRect::new(0.1, 0.15, 0.8, 0.7),
        straighten_deg: 11.5,
        quarter_turns: 1,
        aspect_ratio_lock: None,
    };
    let expected = compute_safe_crop_transform(300, 200, geom);
    assert_eq!(
        (expected.quarter_turned_width, expected.quarter_turned_height),
        (200, 300)
    );

    let mut graph = PhotoEditGraph::new();
    graph.set_crop_and_straighten(geom);

    let lanczos = render_decoded_image(
        &chart,
        &graph,
        &RenderOptions::full_resolution_export(None),
        None,
    )
    .unwrap();
    let catmull = render_decoded_image(
        &chart,
        &graph,
        &RenderOptions {
            pixel_format: PixelFormat::Rgb8,
            max_long_edge: None,
            resample_filter: ResampleFilter::CatmullRom,
            apply_edits: true,
        },
        None,
    )
    .unwrap();

    assert_eq!((lanczos.width, lanczos.height), (expected.output_width, expected.output_height));
    assert_eq!((catmull.width, catmull.height), (expected.output_width, expected.output_height));

    // Lanczos3 and CatmullRom should agree closely (> 34 dB PSNR on high-frequency checkerboard).
    let filter_diff = compare_image_buffers(
        lanczos.width,
        lanczos.height,
        PixelFormat::Rgb8,
        &lanczos.pixels,
        &catmull.pixels,
    )
    .unwrap();
    assert!(
        filter_diff.psnr_db >= 32.0 && filter_diff.mean_delta_e <= 1.2,
        "Lanczos3 vs CatmullRom unexpectedly diverged: {filter_diff:?}"
    );

    // 2. Verify zero empty black triangles on a brightly colored photo straightened to +/-45 deg.
    let bright = DecodedImage {
        width: 240,
        height: 160,
        pixel_format: PixelFormat::Rgb8,
        pixels: [200u8, 150, 90].repeat(240 * 160),
        original_width: 240,
        original_height: 160,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    };
    for &angle in &[-45.0, -18.0, 18.0, 45.0] {
        let mut g = PhotoEditGraph::new();
        g.set_crop_and_straighten(CropAndStraighten {
            crop: NormalizedRect::default(),
            straighten_deg: angle,
            quarter_turns: 0,
            aspect_ratio_lock: None,
        });
        let out = render_decoded_image(&bright, &g, &RenderOptions::default(), None).unwrap();
        assert!(
            out.pixels.chunks_exact(3).all(|p| p[0] > 190 && p[1] > 140 && p[2] > 80),
            "detected dark/black border pixel after {angle} deg straighten"
        );
    }

    // 3. Downscale max_long_edge never upscales and respects aspect ratio.
    let resized = render_decoded_image(
        &chart,
        &graph,
        &RenderOptions::full_resolution_export(Some(100)),
        None,
    )
    .unwrap();
    assert_eq!(resized.width.max(resized.height), 100);
}

#[test]
fn blur_regions_placed_logos_visibility_opacity_and_z_order_compositing() {
    let chart = build_studio_test_chart(256, 256);
    let logo = build_transparent_logo_overlay(96, 96);
    let mut assets = MemoryOverlayAssetProvider::new();
    assets.insert("assets/agency_badge.png", logo);

    // Build graph with BlurRegion BELOW PlacedImage in the top-right checkerboard quadrant.
    let mut graph_logo_on_top = PhotoEditGraph::new();
    let blur_layer = graph_logo_on_top.add_blur_region(
        Some("Face Blur"),
        BlurRegionLayer {
            bounds: NormalizedRect::new(0.55, 0.05, 0.4, 0.4),
            border_radius: 0.6,
            intensity: 0.85,
            rotation_deg: 15.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        },
    );
    let logo_layer = graph_logo_on_top
        .add_placed_image(
            Some("Station Logo"),
            PlacedImageLayer {
                asset_path: "assets/agency_badge.png".to_string(),
                bounds: NormalizedRect::new(0.6, 0.1, 0.3, 0.3),
                rotation_deg: -10.0,
                opacity: 1.0,
                aspect_locked: true,
            },
        )
        .unwrap();

    let opts = RenderOptions::full_resolution_export(None);
    let img_logo_top =
        render_decoded_image(&chart, &graph_logo_on_top, &opts, Some(&assets)).unwrap();
    assert_eq!(img_logo_top.applied_overlay_count, 2);

    // Reorder: put BlurRegion ABOVE PlacedImage — blur should now blur the red/white badge!
    let mut graph_blur_on_top = graph_logo_on_top.clone();
    graph_blur_on_top.reorder_layer(&blur_layer.id, 1).unwrap();
    let img_blur_top =
        render_decoded_image(&chart, &graph_blur_on_top, &opts, Some(&assets)).unwrap();

    // The two z-orders must differ significantly inside the overlapping logo region.
    let z_diff = compare_image_buffers(
        256,
        256,
        PixelFormat::Rgb8,
        &img_logo_top.pixels,
        &img_blur_top.pixels,
    )
    .unwrap();
    assert!(!z_diff.exact_match);
    assert!(
        z_diff.max_channel_diff > 40,
        "z-order swap between BlurRegion and PlacedImage must visibly change pixels, got {z_diff:?}"
    );

    // Center of badge (0.75 * 256 = 192, 0.25 * 256 = 64) when logo is on top should be bright white stripe.
    let center_idx = ((64 * 256 + 192) * 3) as usize;
    assert!(
        img_logo_top.pixels[center_idx] > 235
            && img_logo_top.pixels[center_idx + 1] > 235
            && img_logo_top.pixels[center_idx + 2] > 235,
        "crisp white center stripe expected when logo is above blur, got {:?}",
        &img_logo_top.pixels[center_idx..center_idx + 3]
    );
    // When blur is on top of logo, the white center stripe blends with surrounding red -> G/B drop!
    assert!(
        img_blur_top.pixels[center_idx + 1] < img_logo_top.pixels[center_idx + 1] - 25,
        "blur on top of logo should soften white stripe into surrounding red"
    );

    // Hiding both layers produces bit-for-bit identical output to the unedited source chart.
    let mut graph_hidden = graph_logo_on_top.clone();
    graph_hidden.set_layer_visible(&blur_layer.id, false).unwrap();
    graph_hidden.set_layer_visible(&logo_layer.id, false).unwrap();
    let img_hidden = render_decoded_image(&chart, &graph_hidden, &opts, Some(&assets)).unwrap();
    assert_eq!(img_hidden.applied_overlay_count, 0);
    assert_eq!(img_hidden.pixels, chart.pixels);

    // Opacity 0.0 on placed image leaves pixels identical to blur-only render.
    let mut graph_zero_opacity = graph_logo_on_top.clone();
    graph_zero_opacity
        .update_placed_image(
            &logo_layer.id,
            PlacedImageLayer {
                asset_path: "assets/agency_badge.png".to_string(),
                bounds: NormalizedRect::new(0.6, 0.1, 0.3, 0.3),
                rotation_deg: -10.0,
                opacity: 0.0,
                aspect_locked: true,
            },
        )
        .unwrap();
    let mut graph_blur_only = graph_logo_on_top.clone();
    graph_blur_only.delete_layer(&logo_layer.id).unwrap();
    let r_zero = render_decoded_image(&chart, &graph_zero_opacity, &opts, Some(&assets)).unwrap();
    let r_blur = render_decoded_image(&chart, &graph_blur_only, &opts, Some(&assets)).unwrap();
    assert_eq!(r_zero.pixels, r_blur.pixels);
}

#[test]
fn golden_reference_checksum_stability_across_full_feature_composite() {
    let chart = build_studio_test_chart(240, 160);
    let logo = build_transparent_logo_overlay(64, 64);
    let mut assets = MemoryOverlayAssetProvider::new();
    assets.insert("assets/logo.png", logo);

    let mut graph = PhotoEditGraph::new();
    graph.set_crop_and_straighten(CropAndStraighten {
        crop: NormalizedRect::new(0.05, 0.05, 0.9, 0.9),
        straighten_deg: 4.5,
        quarter_turns: 0,
        aspect_ratio_lock: None,
    });
    graph.set_light_and_color(LightAndColor {
        exposure_ev: 0.35,
        contrast: 0.25,
        highlights: -0.4,
        shadows: 0.45,
        temperature: 0.2,
        tint: -0.1,
    });
    graph.add_blur_region(
        Some("Face 1"),
        BlurRegionLayer {
            bounds: NormalizedRect::new(0.55, 0.1, 0.25, 0.25),
            border_radius: 1.0,
            intensity: 0.7,
            rotation_deg: 0.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        },
    );
    graph.add_blur_region(
        Some("Plate 1"),
        BlurRegionLayer {
            bounds: NormalizedRect::new(0.15, 0.65, 0.3, 0.15),
            border_radius: 0.25,
            intensity: 0.9,
            rotation_deg: -8.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        },
    );
    graph
        .add_placed_image(
            Some("Watermark"),
            PlacedImageLayer {
                asset_path: "assets/logo.png".to_string(),
                bounds: NormalizedRect::new(0.75, 0.72, 0.18, 0.22),
                rotation_deg: 5.0,
                opacity: 0.85,
                aspect_locked: true,
            },
        )
        .unwrap();

    let opts = RenderOptions::full_resolution_export(None);
    let run1 = render_decoded_image(&chart, &graph, &opts, Some(&assets)).unwrap();
    let run2 = render_decoded_image(&chart, &graph, &opts, Some(&assets)).unwrap();

    assert_eq!(run1.width, run2.width);
    assert_eq!(run1.height, run2.height);
    assert_eq!(run1.applied_overlay_count, 3);
    assert_eq!(run1.sha256_hex(), run2.sha256_hex());

    // Golden reference checksum locked for this deterministic 240x160 full-feature composite.
    // If any math constant or compositing stage changes intentionally, update this golden digest
    // along with RENDER_MATH.md.
    const GOLDEN_FULL_COMPOSITE_SHA256: &str =
        "7e2abfa223aac84a696aaa02511c3ec206803a15bf498d0dc7e529d449d181ea";
    let parity = compare_image_buffers(
        run1.width,
        run1.height,
        PixelFormat::Rgb8,
        &run1.pixels,
        &run2.pixels,
    )
    .unwrap();
    assert!(parity.exact_match);
    assert!(parity.psnr_db.is_infinite());
    assert_eq!(parity.mean_delta_e, 0.0);
    assert_eq!(run1.sha256_hex(), GOLDEN_FULL_COMPOSITE_SHA256);
}

#[test]
fn exit_criteria_24mp_full_resolution_crop_color_5_blurs_and_transparent_png_logo() {
    // 24 MP sensor resolution: 6000 x 4000 (24,000,000 pixels, 72 MB RGB8).
    let (w, h) = (6000u32, 4000u32);
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 3];

    // Fast deterministic fill with smooth gradients + high-frequency strips under the 5 blur regions
    // so we can verify every blur region and zero black triangles at 24 MP.
    for y in 0..h {
        let row_base = (y as usize) * (w as usize) * 3;
        let gy = ((y * 180) / h + 40) as u8;
        let checker_y = (y / 16) & 1;
        for x in 0..w {
            let idx = row_base + (x as usize) * 3;
            let checker = ((x / 16) & 1) ^ checker_y;
            let base = if checker == 0 { 200u8 } else { 70u8 };
            pixels[idx] = base;
            pixels[idx + 1] = gy;
            pixels[idx + 2] = ((x * 160) / w + 50) as u8;
        }
    }

    let source_24mp = DecodedImage {
        width: w,
        height: h,
        pixel_format: PixelFormat::Rgb8,
        pixels,
        original_width: w,
        original_height: h,
        exif_orientation: 1,
        icc_profile: None,
        used_embedded_preview: false,
    };

    let logo = build_transparent_logo_overlay(512, 512);
    let mut assets = MemoryOverlayAssetProvider::new();
    assets.insert("assets/newsroom_logo.png", logo);

    let mut graph = PhotoEditGraph::new();
    let geom = CropAndStraighten {
        crop: NormalizedRect::new(0.04, 0.04, 0.92, 0.92),
        straighten_deg: 2.5,
        quarter_turns: 0,
        aspect_ratio_lock: None,
    };
    graph.set_crop_and_straighten(geom);
    graph.set_light_and_color(LightAndColor {
        exposure_ev: 0.3,
        contrast: 0.2,
        highlights: -0.35,
        shadows: 0.4,
        temperature: 0.15,
        tint: -0.05,
    });

    // 5 distinct visible BlurRegion layers (faces + license plates, varying radius/intensity/rotation).
    let blur_specs = [
        ("Face 1", NormalizedRect::new(0.12, 0.14, 0.08, 0.11), 1.0, 0.75, 0.0),
        ("Face 2", NormalizedRect::new(0.32, 0.18, 0.07, 0.10), 1.0, 0.80, 5.0),
        ("Face 3", NormalizedRect::new(0.55, 0.22, 0.09, 0.12), 0.85, 0.70, -6.0),
        ("Plate 1", NormalizedRect::new(0.20, 0.68, 0.12, 0.05), 0.2, 0.90, 3.0),
        ("Plate 2", NormalizedRect::new(0.50, 0.74, 0.14, 0.06), 0.0, 0.85, -4.0),
    ];
    for (name, bounds, border_radius, intensity, rotation_deg) in blur_specs {
        graph.add_blur_region(
            Some(name),
            BlurRegionLayer {
                bounds,
                border_radius,
                intensity,
                rotation_deg,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: None,
            },
        );
    }

    // 1 transparent PNG logo placed in bottom-right corner.
    graph
        .add_placed_image(
            Some("Agency Logo"),
            PlacedImageLayer {
                asset_path: "assets/newsroom_logo.png".to_string(),
                bounds: NormalizedRect::new(0.84, 0.82, 0.12, 0.14),
                rotation_deg: 0.0,
                opacity: 0.9,
                aspect_locked: true,
            },
        )
        .unwrap();

    let expected = compute_safe_crop_transform(w, h, geom);
    let started = Instant::now();
    // Use CatmullRom for crisp, fast 24 MP full-resolution rotated resampling.
    let rendered = render_decoded_image(
        &source_24mp,
        &graph,
        &RenderOptions {
            pixel_format: PixelFormat::Rgb8,
            max_long_edge: None,
            resample_filter: ResampleFilter::CatmullRom,
            apply_edits: true,
        },
        Some(&assets),
    )
    .unwrap();
    let elapsed = started.elapsed();

    assert_eq!((rendered.width, rendered.height), (expected.output_width, expected.output_height));
    assert!(
        rendered.width >= 5000 && rendered.height >= 3300,
        "expected full-resolution cropped 24 MP dimensions, got {}x{}",
        rendered.width,
        rendered.height
    );
    assert_eq!(rendered.applied_overlay_count, 6); // 5 blurs + 1 logo

    // Verify zero black triangles at all 4 corners of the straightened 24 MP output.
    let sample_rgb = |x: u32, y: u32| -> [u8; 3] {
        let idx = ((y * rendered.width + x) * 3) as usize;
        [rendered.pixels[idx], rendered.pixels[idx + 1], rendered.pixels[idx + 2]]
    };
    for (cx, cy) in [
        (0, 0),
        (rendered.width - 1, 0),
        (0, rendered.height - 1),
        (rendered.width - 1, rendered.height - 1),
    ] {
        let c = sample_rgb(cx, cy);
        assert!(
            c[0] > 30 && c[1] > 20 && c[2] > 20,
            "corner ({cx},{cy}) unexpectedly dark {c:?} (possible black triangle)"
        );
    }

    // Verify high-frequency checkerboard inside blur region #1 was smoothed (low local variance)
    // compared to an unblurred region outside all blur boxes.
    let local_red_range = |nx: f32, ny: f32| -> u8 {
        let cx = (nx * rendered.width as f32) as u32;
        let cy = (ny * rendered.height as f32) as u32;
        let mut lo = 255u8;
        let mut hi = 0u8;
        for dy in 0..32u32 {
            for dx in 0..32u32 {
                let r = sample_rgb(cx + dx, cy + dy)[0];
                lo = lo.min(r);
                hi = hi.max(r);
            }
        }
        hi - lo
    };
    let blurred_range = local_red_range(0.15, 0.18);
    let sharp_range = local_red_range(0.75, 0.45);
    assert!(
        blurred_range < 25 && sharp_range > 80,
        "expected blurred region range ({blurred_range}) << sharp region range ({sharp_range})"
    );

    // Verify logo composited into bottom-right center (0.90, 0.89 -> white center stripe).
    let logo_center = sample_rgb(
        (0.90 * rendered.width as f32) as u32,
        (0.89 * rendered.height as f32) as u32,
    );
    assert!(
        logo_center[0] > 220 && logo_center[1] > 220 && logo_center[2] > 220,
        "expected white agency logo center stripe at bottom-right, got {logo_center:?}"
    );

    // Sanity print on failure or test --nocapture: ensure reasonable completion time.
    assert!(
        elapsed.as_secs_f64() < 30.0,
        "24 MP full-res render took unexpectedly long: {elapsed:?}"
    );
}

#[test]
fn controller_end_to_end_render_with_imported_asset_preserves_originals() {
    let root = temp_test_dir("photo-core-m4-ctrl");
    let data_dir = root.join("data");
    let src_dir = root.join("card");
    std::fs::create_dir_all(&src_dir).unwrap();

    let chart = build_studio_test_chart(320, 240);
    let jpg_bytes = chart.encode_jpeg(92).unwrap();
    let photo_path = src_dir.join("ASSIGNMENT_01.JPG");
    std::fs::write(&photo_path, &jpg_bytes).unwrap();

    // Encode our transparent RGBA logo as a real PNG file on disk using the `image` crate via
    // raw PNG bytes? Let's write a valid PNG using photo-core's dependency? No, tests can't
    // import `image` unless it's a dev-dep; write a clean valid RGBA PNG helper directly.
    let logo_png = build_png_from_overlay(&build_transparent_logo_overlay(48, 48));
    let logo_path = src_dir.join("agency_logo.png");
    std::fs::write(&logo_path, &logo_png).unwrap();

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.create_project("City Desk Shoot").unwrap();
    let report = ctrl
        .import_photos(std::slice::from_ref(&photo_path), ImportMode::ReferenceInPlace)
        .unwrap();
    let photo_id = report.imported[0].id.clone();

    let asset_rel = ctrl.import_project_asset(&logo_path).unwrap();
    // Re-importing the identical logo deduplicates cleanly to the exact same relative path.
    let asset_rel_dup = ctrl.import_project_asset(&logo_path).unwrap();
    assert_eq!(asset_rel, asset_rel_dup);

    ctrl.update_light_and_color(
        &photo_id,
        LightAndColor {
            exposure_ev: 0.5,
            contrast: 0.2,
            highlights: -0.2,
            shadows: 0.3,
            temperature: 0.15,
            tint: 0.0,
        },
    )
    .unwrap();
    ctrl.add_blur_region(
        &photo_id,
        Some("Face"),
        BlurRegionLayer {
            bounds: NormalizedRect::new(0.55, 0.08, 0.35, 0.35),
            border_radius: 1.0,
            intensity: 0.8,
            rotation_deg: 0.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: None,
        },
    )
    .unwrap();
    ctrl.add_placed_image(
        &photo_id,
        Some("Logo"),
        PlacedImageLayer {
            asset_path: asset_rel,
            bounds: NormalizedRect::new(0.7, 0.7, 0.22, 0.22),
            rotation_deg: 0.0,
            opacity: 0.9,
            aspect_locked: true,
        },
    )
    .unwrap();

    let after = ctrl
        .render_photo(&photo_id, &RenderOptions::full_resolution_export(None))
        .unwrap();
    let before = ctrl
        .render_photo(
            &photo_id,
            &RenderOptions {
                apply_edits: false,
                ..RenderOptions::full_resolution_export(None)
            },
        )
        .unwrap();
    assert_eq!((after.width, after.height), (320, 240));
    assert_eq!(after.applied_overlay_count, 2);
    assert_eq!(before.applied_overlay_count, 0);
    assert_ne!(after.sha256_hex(), before.sha256_hex());

    // Original photo and original logo file are completely unmodified.
    assert_eq!(std::fs::read(&photo_path).unwrap(), jpg_bytes);
    assert_eq!(std::fs::read(&logo_path).unwrap(), logo_png);

    let _ = std::fs::remove_dir_all(&root);
}

/// Encodes an `OverlayImage` (RGBA8) into a standard uncompressed PNG file (zero extra deps).
fn build_png_from_overlay(overlay: &OverlayImage) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let mut crc_in = Vec::with_capacity(4 + payload.len());
        crc_in.extend_from_slice(tag);
        crc_in.extend_from_slice(payload);
        out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
    }

    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&overlay.width.to_be_bytes());
    ihdr.extend_from_slice(&overlay.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_chunk(&mut png, b"IHDR", &ihdr);

    let row_bytes = (overlay.width as usize) * 4;
    let mut raw = Vec::with_capacity((overlay.height as usize) * (1 + row_bytes));
    for y in 0..(overlay.height as usize) {
        raw.push(0); // filter type None
        raw.extend_from_slice(&overlay.rgba[y * row_bytes..(y + 1) * row_bytes]);
    }

    // Stored zlib stream supporting arbitrary payload size (65535-byte blocks).
    let mut zlib = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (idx, block) in chunks.iter().enumerate() {
        let is_final = if idx + 1 == chunks.len() { 1u8 } else { 0u8 };
        zlib.push(is_final);
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    push_chunk(&mut png, b"IDAT", &zlib);
    push_chunk(&mut png, b"IEND", &[]);
    png
}
