use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::{
    AspectRatioLock, BlurRegionLayer, CropAndStraighten, Layer, LayerKind, LightAndColor,
    NormalizedRect, PhotoAdjustments, PlacedImageLayer,
};
use crate::PROJECT_SCHEMA_VERSION;

/// Reserved layer ID for the unique bottom `SourcePhoto` layer in every photo's stack.
pub const SOURCE_LAYER_ID: &str = "source";

/// Default display name for the bottom `SourcePhoto` layer.
pub const SOURCE_LAYER_NAME: &str = "Source Photo";

/// Default maximum number of undo entries kept per photo in session memory.
pub const DEFAULT_MAX_UNDO_ENTRIES: usize = 200;

/// Valid parameter bounds for non-destructive edits.
pub const EXPOSURE_EV_MIN: f32 = -5.0;
pub const EXPOSURE_EV_MAX: f32 = 5.0;
pub const CONTRAST_MIN: f32 = -1.0;
pub const CONTRAST_MAX: f32 = 1.0;
pub const HIGHLIGHTS_MIN: f32 = -1.0;
pub const HIGHLIGHTS_MAX: f32 = 1.0;
pub const SHADOWS_MIN: f32 = -1.0;
pub const SHADOWS_MAX: f32 = 1.0;
pub const TEMPERATURE_MIN: f32 = -1.0;
pub const TEMPERATURE_MAX: f32 = 1.0;
pub const TINT_MIN: f32 = -1.0;
pub const TINT_MAX: f32 = 1.0;
pub const STRAIGHTEN_DEG_MIN: f32 = -45.0;
pub const STRAIGHTEN_DEG_MAX: f32 = 45.0;
pub const MIN_CROP_SIZE: f32 = 0.01;
pub const MIN_OVERLAY_SIZE: f32 = 0.005;
pub const BORDER_RADIUS_MIN: f32 = 0.0;
pub const BORDER_RADIUS_MAX: f32 = 1.0;
pub const BLUR_INTENSITY_MIN: f32 = 0.0;
pub const BLUR_INTENSITY_MAX: f32 = 1.0;
pub const OPACITY_MIN: f32 = 0.0;
pub const OPACITY_MAX: f32 = 1.0;
pub const ROTATION_DEG_MIN: f32 = -180.0;
pub const ROTATION_DEG_MAX: f32 = 180.0;
pub const CUSTOM_ASPECT_MIN: f32 = 0.01;
pub const CUSTOM_ASPECT_MAX: f32 = 100.0;

fn default_schema_version() -> u32 {
    PROJECT_SCHEMA_VERSION
}

/// Fixed anchor point or edge preserved during interactive resize operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ResizeAnchor {
    #[default]
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Top,
    Bottom,
    Left,
    Right,
}

/// Complete non-destructive edit graph (general layer stack) for a single photo.
///
/// Invariants:
/// - `schema_version` is explicit and validated (`1..=PROJECT_SCHEMA_VERSION`).
/// - `layers[0]` is always the unique `LayerKind::SourcePhoto` layer (`id == SOURCE_LAYER_ID`, `visible == true`).
/// - `layers[1..]` are ordered bottom-to-top overlay layers (`BlurRegion` or `PlacedImage`).
/// - Every numeric field is finite and clamped within its valid range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoEditGraph {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub layers: Vec<Layer>,
}

impl Default for PhotoEditGraph {
    fn default() -> Self {
        Self {
            schema_version: PROJECT_SCHEMA_VERSION,
            layers: vec![default_source_layer(PhotoAdjustments::default())],
        }
    }
}

/// Instant read-only Before/After view comparing unedited source state to the current layer stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeforeAfterSnapshot {
    pub photo_id: String,
    pub before: PhotoEditGraph,
    pub after: PhotoEditGraph,
    pub has_edits: bool,
}

/// Summary of a photo's undo/redo history state for UI toolbars and menu items.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HistoryState {
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_count: u32,
    pub redo_count: u32,
    pub next_undo_label: Option<String>,
    pub next_redo_label: Option<String>,
    pub has_active_gesture: bool,
}

/// Payload accepted by `update_gesture` during an active interactive edit gesture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GestureUpdate {
    LightAndColor(LightAndColor),
    CropAndStraighten(CropAndStraighten),
    SourceAdjustments(PhotoAdjustments),
    BlurRegion {
        layer_id: String,
        blur: BlurRegionLayer,
    },
    PlacedImage {
        layer_id: String,
        placed: PlacedImageLayer,
    },
    MoveLayer {
        layer_id: String,
        delta_x: f32,
        delta_y: f32,
    },
    ResizeLayer {
        layer_id: String,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchor,
    },
}

// -----------------------------------------------------------------------------
// Numeric clamping & sanitization
// -----------------------------------------------------------------------------

pub(crate) fn clamp_finite(value: f32, min: f32, max: f32, default: f32) -> f32 {
    let clamped = if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    };
    if clamped == 0.0 {
        0.0
    } else {
        clamped
    }
}

/// Wraps any finite angle into `[-180.0, 180.0]`, replacing non-finite values with `0.0`.
pub fn normalize_rotation_deg(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    let wrapped = if (ROTATION_DEG_MIN..=ROTATION_DEG_MAX).contains(&deg) {
        deg
    } else {
        let r = (deg + 180.0).rem_euclid(360.0) - 180.0;
        if r == -180.0 && deg > 0.0 {
            180.0
        } else {
            r
        }
    };
    if wrapped == 0.0 {
        0.0
    } else {
        wrapped
    }
}

/// Clamps a `NormalizedRect` to lie strictly within `[0.0, 1.0]` with at least `min_size` extent.
pub fn sanitize_normalized_rect(rect: NormalizedRect, min_size: f32) -> NormalizedRect {
    let min_s = min_size.clamp(0.001, 1.0);
    let width = clamp_finite(rect.width, min_s, 1.0, 1.0);
    let height = clamp_finite(rect.height, min_s, 1.0, 1.0);
    let max_x = (1.0 - width).max(0.0);
    let max_y = (1.0 - height).max(0.0);
    let x = clamp_finite(rect.x, 0.0, max_x, 0.0);
    let y = clamp_finite(rect.y, 0.0, max_y, 0.0);
    NormalizedRect {
        x,
        y,
        width,
        height,
    }
}

impl NormalizedRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_center_size(cx: f32, cy: f32, width: f32, height: f32) -> Self {
        Self {
            x: cx - width * 0.5,
            y: cy - height * 0.5,
            width,
            height,
        }
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn clamped_crop(self) -> Self {
        sanitize_normalized_rect(self, MIN_CROP_SIZE)
    }

    pub fn clamped_overlay(self) -> Self {
        sanitize_normalized_rect(self, MIN_OVERLAY_SIZE)
    }

    /// The same region after the image it is normalized against turns 90° clockwise
    /// (`(u, v) → (1 - v, u)`) or counter-clockwise (`(u, v) → (v, 1 - u)`).
    pub fn rotated_quarter_turn(self, clockwise: bool) -> Self {
        if clockwise {
            Self {
                x: 1.0 - (self.y + self.height),
                y: self.x,
                width: self.height,
                height: self.width,
            }
        } else {
            Self {
                x: self.y,
                y: 1.0 - (self.x + self.width),
                width: self.height,
                height: self.width,
            }
        }
    }
}

impl AspectRatioLock {
    pub fn sanitized(self) -> Self {
        match self {
            Self::Custom { width, height } => Self::Custom {
                width: clamp_finite(width, CUSTOM_ASPECT_MIN, CUSTOM_ASPECT_MAX, 1.0),
                height: clamp_finite(height, CUSTOM_ASPECT_MIN, CUSTOM_ASPECT_MAX, 1.0),
            },
            other => other,
        }
    }

    /// The lock with width and height swapped (portrait ↔ landscape). `Original` and `Square`
    /// are their own transpose; `Original` always follows the oriented photo.
    pub fn transposed(self) -> Self {
        match self.sanitized() {
            Self::Original => Self::Original,
            Self::Square => Self::Square,
            Self::Ratio3x2 => Self::Custom {
                width: 2.0,
                height: 3.0,
            },
            Self::Ratio4x3 => Self::Custom {
                width: 3.0,
                height: 4.0,
            },
            Self::Ratio16x9 => Self::Ratio9x16,
            Self::Ratio9x16 => Self::Ratio16x9,
            Self::Ratio4x5 => Self::Custom {
                width: 5.0,
                height: 4.0,
            },
            Self::Custom { width, height } => match (width, height) {
                (w, h) if w == 2.0 && h == 3.0 => Self::Ratio3x2,
                (w, h) if w == 3.0 && h == 4.0 => Self::Ratio4x3,
                (w, h) if w == 5.0 && h == 4.0 => Self::Ratio4x5,
                (w, h) => Self::Custom {
                    width: h,
                    height: w,
                },
            },
        }
    }

    /// Returns the target visual width/height ratio in pixel space given the oriented source aspect.
    pub fn pixel_ratio(self, oriented_source_aspect: f32) -> f32 {
        let src = if oriented_source_aspect.is_finite() && oriented_source_aspect > 0.0 {
            oriented_source_aspect
        } else {
            1.0
        };
        match self.sanitized() {
            Self::Original => src,
            Self::Square => 1.0,
            Self::Ratio3x2 => 3.0 / 2.0,
            Self::Ratio4x3 => 4.0 / 3.0,
            Self::Ratio16x9 => 16.0 / 9.0,
            Self::Ratio4x5 => 4.0 / 5.0,
            Self::Ratio9x16 => 9.0 / 16.0,
            Self::Custom { width, height } => width / height,
        }
    }

    /// Returns the target `crop.width / crop.height` ratio in normalized `[0, 1]` coordinates.
    pub fn normalized_ratio(self, oriented_source_aspect: f32) -> f32 {
        let src = if oriented_source_aspect.is_finite() && oriented_source_aspect > 0.0 {
            oriented_source_aspect
        } else {
            1.0
        };
        self.pixel_ratio(src) / src
    }
}

impl CropAndStraighten {
    pub fn sanitized(self) -> Self {
        Self {
            crop: self.crop.clamped_crop(),
            straighten_deg: clamp_finite(
                self.straighten_deg,
                STRAIGHTEN_DEG_MIN,
                STRAIGHTEN_DEG_MAX,
                0.0,
            ),
            quarter_turns: self.quarter_turns % 4,
            aspect_ratio_lock: self.aspect_ratio_lock.map(AspectRatioLock::sanitized),
        }
    }

    /// Fits `self.crop` centered within its current bounding area to satisfy `aspect_ratio_lock`,
    /// given the photo's oriented pixel dimensions (`photo_width`, `photo_height`).
    pub fn fit_crop_to_aspect_lock(mut self, photo_width: u32, photo_height: u32) -> Self {
        self = self.sanitized();
        let Some(lock) = self.aspect_ratio_lock else {
            return self;
        };

        let oriented_aspect = oriented_photo_aspect(photo_width, photo_height, self.quarter_turns);
        let norm_ratio = lock.normalized_ratio(oriented_aspect);
        if !norm_ratio.is_finite() || norm_ratio <= 0.0 {
            return self;
        }

        let (cx, cy) = self.crop.center();
        // Fit largest rectangle of `norm_ratio` inside current crop bounds.
        let (mut new_w, mut new_h) = if self.crop.width / self.crop.height > norm_ratio {
            let h = self.crop.height;
            (h * norm_ratio, h)
        } else {
            let w = self.crop.width;
            (w, w / norm_ratio)
        };

        // Ensure minimum crop size while preserving aspect ratio where possible.
        if new_w < MIN_CROP_SIZE {
            new_w = MIN_CROP_SIZE;
            new_h = (new_w / norm_ratio).clamp(MIN_CROP_SIZE, 1.0);
        }
        if new_h < MIN_CROP_SIZE {
            new_h = MIN_CROP_SIZE;
            new_w = (new_h * norm_ratio).clamp(MIN_CROP_SIZE, 1.0);
        }

        // Scale down proportionally if either axis exceeds 1.0.
        if new_w > 1.0 {
            let s = 1.0 / new_w;
            new_w *= s;
            new_h *= s;
        }
        if new_h > 1.0 {
            let s = 1.0 / new_h;
            new_w *= s;
            new_h *= s;
        }

        self.crop = NormalizedRect::from_center_size(cx, cy, new_w, new_h).clamped_crop();
        self
    }
}

pub(crate) fn oriented_photo_aspect(photo_width: u32, photo_height: u32, quarter_turns: u8) -> f32 {
    if photo_width == 0 || photo_height == 0 {
        return 1.0;
    }
    let (w, h) = if quarter_turns % 2 == 1 {
        (photo_height as f32, photo_width as f32)
    } else {
        (photo_width as f32, photo_height as f32)
    };
    w / h
}

impl LightAndColor {
    pub fn sanitized(self) -> Self {
        Self {
            exposure_ev: clamp_finite(self.exposure_ev, EXPOSURE_EV_MIN, EXPOSURE_EV_MAX, 0.0),
            contrast: clamp_finite(self.contrast, CONTRAST_MIN, CONTRAST_MAX, 0.0),
            highlights: clamp_finite(self.highlights, HIGHLIGHTS_MIN, HIGHLIGHTS_MAX, 0.0),
            shadows: clamp_finite(self.shadows, SHADOWS_MIN, SHADOWS_MAX, 0.0),
            temperature: clamp_finite(self.temperature, TEMPERATURE_MIN, TEMPERATURE_MAX, 0.0),
            tint: clamp_finite(self.tint, TINT_MIN, TINT_MAX, 0.0),
        }
    }
}

impl PhotoAdjustments {
    pub fn sanitized(self) -> Self {
        Self {
            geometry: self.geometry.sanitized(),
            light_and_color: self.light_and_color.sanitized(),
        }
    }
}

impl BlurRegionLayer {
    pub fn sanitized(self) -> Self {
        Self {
            bounds: self.bounds.clamped_overlay(),
            border_radius: clamp_finite(
                self.border_radius,
                BORDER_RADIUS_MIN,
                BORDER_RADIUS_MAX,
                0.0,
            ),
            intensity: clamp_finite(
                self.intensity,
                BLUR_INTENSITY_MIN,
                BLUR_INTENSITY_MAX,
                0.75,
            ),
            rotation_deg: normalize_rotation_deg(self.rotation_deg),
            shape: match self.shape {
                crate::BlurShape::Brush { mut points, diameter } => {
                    for p in &mut points {
                        p.x = clamp_finite(p.x, 0.0, 1.0, 0.5);
                        p.y = clamp_finite(p.y, 0.0, 1.0, 0.5);
                    }
                    crate::BlurShape::Brush {
                        points,
                        diameter: clamp_finite(diameter, 0.0001, 1.0, 0.1),
                    }
                }
                shape => shape,
            },
            pixelated: self.pixelated,
            source_detection_id: self
                .source_detection_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        }
    }
}

impl PlacedImageLayer {
    pub fn sanitized(self) -> Self {
        Self {
            asset_path: self.asset_path.trim().to_string(),
            bounds: self.bounds.clamped_overlay(),
            rotation_deg: normalize_rotation_deg(self.rotation_deg),
            opacity: clamp_finite(self.opacity, OPACITY_MIN, OPACITY_MAX, 1.0),
            aspect_locked: self.aspect_locked,
        }
    }
}

/// Moves a normalized rect by `(delta_x, delta_y)` while preserving its size and staying within `[0, 1]`.
pub fn move_rect(
    rect: NormalizedRect,
    delta_x: f32,
    delta_y: f32,
    min_size: f32,
) -> NormalizedRect {
    let base = sanitize_normalized_rect(rect, min_size);
    let dx = if delta_x.is_finite() { delta_x } else { 0.0 };
    let dy = if delta_y.is_finite() { delta_y } else { 0.0 };
    let max_x = (1.0 - base.width).max(0.0);
    let max_y = (1.0 - base.height).max(0.0);
    NormalizedRect {
        x: clamp_finite(base.x + dx, 0.0, max_x, base.x),
        y: clamp_finite(base.y + dy, 0.0, max_y, base.y),
        width: base.width,
        height: base.height,
    }
}

/// Resizes a normalized rect anchored at `anchor`, optionally preserving a fixed `aspect_ratio`
/// (`width / height` in normalized coordinates) even when clamping against `[0.0, 1.0]` boundaries.
pub fn resize_rect(
    old: NormalizedRect,
    target_width: f32,
    target_height: f32,
    anchor: ResizeAnchor,
    locked_norm_ratio: Option<f32>,
    min_size: f32,
) -> NormalizedRect {
    let min_s = min_size.clamp(0.001, 1.0);
    let old = sanitize_normalized_rect(old, min_s);
    let (cx, cy) = old.center();
    let right = old.x + old.width;
    let bottom = old.y + old.height;

    let (max_w, max_h) = match anchor {
        ResizeAnchor::Center => (1.0f32, 1.0f32),
        ResizeAnchor::TopLeft => ((1.0 - old.x).max(min_s), (1.0 - old.y).max(min_s)),
        ResizeAnchor::TopRight => (right.max(min_s), (1.0 - old.y).max(min_s)),
        ResizeAnchor::BottomLeft => ((1.0 - old.x).max(min_s), bottom.max(min_s)),
        ResizeAnchor::BottomRight => (right.max(min_s), bottom.max(min_s)),
        ResizeAnchor::Left => ((1.0 - old.x).max(min_s), 1.0),
        ResizeAnchor::Right => (right.max(min_s), 1.0),
        ResizeAnchor::Top => (1.0, (1.0 - old.y).max(min_s)),
        ResizeAnchor::Bottom => (1.0, bottom.max(min_s)),
    };

    let req_w = if target_width.is_finite() && target_width > 0.0 {
        target_width
    } else {
        old.width
    };
    let req_h = if target_height.is_finite() && target_height > 0.0 {
        target_height
    } else {
        old.height
    };

    let (new_w, new_h) = if let Some(ratio) = locked_norm_ratio.filter(|r| r.is_finite() && *r > 0.0)
    {
        let cap_w = max_w.min(max_h * ratio);
        let cap_h = cap_w / ratio;

        if cap_w < min_s || cap_h < min_s {
            // Available space is too tight for both axes to meet min_s at this ratio;
            // fall back safely inside [min_s, max].
            (req_w.clamp(min_s, max_w), req_h.clamp(min_s, max_h))
        } else {
            let min_w = if ratio >= 1.0 {
                (min_s * ratio).min(cap_w)
            } else {
                min_s.min(cap_w)
            };

            let width_driven = match anchor {
                ResizeAnchor::Left | ResizeAnchor::Right => true,
                ResizeAnchor::Top | ResizeAnchor::Bottom => false,
                _ => {
                    let dw = (req_w - old.width).abs() / old.width.max(1e-6);
                    let dh = (req_h - old.height).abs() / old.height.max(1e-6);
                    dw >= dh
                }
            };

            let desired_w = if width_driven { req_w } else { req_h * ratio };
            let w = desired_w.clamp(min_w, cap_w);
            let h = (w / ratio).clamp(min_s, max_h);
            (w, h)
        }
    } else {
        (req_w.clamp(min_s, max_w), req_h.clamp(min_s, max_h))
    };

    let (x, y) = match anchor {
        ResizeAnchor::Center => (
            (cx - new_w * 0.5).clamp(0.0, (1.0 - new_w).max(0.0)),
            (cy - new_h * 0.5).clamp(0.0, (1.0 - new_h).max(0.0)),
        ),
        ResizeAnchor::TopLeft => (old.x, old.y),
        ResizeAnchor::TopRight => (right - new_w, old.y),
        ResizeAnchor::BottomLeft => (old.x, bottom - new_h),
        ResizeAnchor::BottomRight => (right - new_w, bottom - new_h),
        ResizeAnchor::Left => (
            old.x,
            (cy - new_h * 0.5).clamp(0.0, (1.0 - new_h).max(0.0)),
        ),
        ResizeAnchor::Right => (
            right - new_w,
            (cy - new_h * 0.5).clamp(0.0, (1.0 - new_h).max(0.0)),
        ),
        ResizeAnchor::Top => (
            (cx - new_w * 0.5).clamp(0.0, (1.0 - new_w).max(0.0)),
            old.y,
        ),
        ResizeAnchor::Bottom => (
            (cx - new_w * 0.5).clamp(0.0, (1.0 - new_w).max(0.0)),
            bottom - new_h,
        ),
    };

    sanitize_normalized_rect(
        NormalizedRect {
            x,
            y,
            width: new_w,
            height: new_h,
        },
        min_s,
    )
}

pub(crate) fn validate_asset_path(asset_path: &str) -> Result<String, CoreError> {
    let trimmed = asset_path.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidArgument(
            "placed image asset_path must not be empty".to_string(),
        ));
    }
    if trimmed.contains('\0')
        || trimmed.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err(CoreError::InvalidArgument(format!(
            "invalid placed image asset_path: {trimmed}"
        )));
    }
    Ok(trimmed.to_string())
}

fn default_source_layer(adjustments: PhotoAdjustments) -> Layer {
    Layer {
        id: SOURCE_LAYER_ID.to_string(),
        name: SOURCE_LAYER_NAME.to_string(),
        visible: true,
        kind: LayerKind::SourcePhoto(adjustments.sanitized()),
    }
}

// -----------------------------------------------------------------------------
// PhotoEditGraph operations & serialization
// -----------------------------------------------------------------------------

impl PhotoEditGraph {
    /// Creates a default unedited edit graph containing only the base `SourcePhoto` layer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Serializes this edit graph to pretty JSON with explicit `schema_version`.
    pub fn to_json(&self) -> Result<String, CoreError> {
        serde_json::to_string_pretty(self)
            .map_err(|err| CoreError::Serialization(format!("failed to serialize edit graph: {err}")))
    }

    /// Deserializes an edit graph from JSON, validating `schema_version` and clamping all bounds.
    pub fn from_json(raw: &str) -> Result<Self, CoreError> {
        let parsed: Self = serde_json::from_str(raw)
            .map_err(|err| CoreError::Serialization(format!("invalid edit graph JSON: {err}")))?;
        parsed.validate_and_sanitize()
    }

    /// Validates `schema_version` and returns a sanitized graph enforcing all invariants and bounds.
    pub fn validate_and_sanitize(self) -> Result<Self, CoreError> {
        if self.schema_version == 0 || self.schema_version > PROJECT_SCHEMA_VERSION {
            return Err(CoreError::UnsupportedSchemaVersion {
                found: self.schema_version,
                supported: PROJECT_SCHEMA_VERSION,
            });
        }
        Ok(self.sanitized())
    }

    /// Enforces all structural invariants and clamps every numeric parameter into valid bounds.
    pub fn sanitized(self) -> Self {
        let mut source_adjustments = PhotoAdjustments::default();
        let mut found_source = false;
        let mut overlays: Vec<Layer> = Vec::with_capacity(self.layers.len());
        let mut seen_ids = std::collections::HashSet::new();
        seen_ids.insert(SOURCE_LAYER_ID.to_string());

        for mut layer in self.layers {
            match layer.kind {
                LayerKind::SourcePhoto(adj) => {
                    if !found_source {
                        source_adjustments = adj.sanitized();
                        found_source = true;
                    }
                }
                LayerKind::BlurRegion(blur) => {
                    let id = unique_layer_id(layer.id, &mut seen_ids);
                    let name = if layer.name.trim().is_empty() {
                        format!("Blur {}", overlays.len() + 1)
                    } else {
                        layer.name.trim().to_string()
                    };
                    layer.id = id;
                    layer.name = name;
                    layer.kind = LayerKind::BlurRegion(blur.sanitized());
                    overlays.push(layer);
                }
                LayerKind::PlacedImage(placed) => {
                    let id = unique_layer_id(layer.id, &mut seen_ids);
                    let name = if layer.name.trim().is_empty() {
                        format!("Image {}", overlays.len() + 1)
                    } else {
                        layer.name.trim().to_string()
                    };
                    layer.id = id;
                    layer.name = name;
                    layer.kind = LayerKind::PlacedImage(placed.sanitized());
                    overlays.push(layer);
                }
            }
        }

        let mut layers = Vec::with_capacity(1 + overlays.len());
        layers.push(default_source_layer(source_adjustments));
        layers.extend(overlays);

        Self {
            schema_version: PROJECT_SCHEMA_VERSION,
            layers,
        }
    }

    /// Returns the base `SourcePhoto` layer adjustments.
    pub fn source_adjustments(&self) -> PhotoAdjustments {
        match self.layers.first() {
            Some(Layer {
                kind: LayerKind::SourcePhoto(adj),
                ..
            }) => *adj,
            _ => PhotoAdjustments::default(),
        }
    }

    /// Returns a slice of overlay layers ordered bottom-to-top (excluding the base `SourcePhoto`).
    pub fn overlay_layers(&self) -> &[Layer] {
        if self.layers.len() > 1 {
            &self.layers[1..]
        } else {
            &[]
        }
    }

    /// Looks up any layer by its ID (including the bottom `SourcePhoto` layer).
    pub fn layer(&self, layer_id: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == layer_id)
    }

    /// Returns `true` if the photo has no overlay layers and default source adjustments.
    pub fn is_unedited(&self) -> bool {
        self.layers.len() == 1
            && self.source_adjustments().sanitized() == PhotoAdjustments::default()
    }

    pub fn set_source_adjustments(&mut self, adjustments: PhotoAdjustments) {
        self.ensure_source_layer();
        self.layers[0].kind = LayerKind::SourcePhoto(adjustments.sanitized());
    }

    pub fn set_light_and_color(&mut self, light_and_color: LightAndColor) {
        let mut adj = self.source_adjustments();
        adj.light_and_color = light_and_color.sanitized();
        self.set_source_adjustments(adj);
    }

    pub fn set_crop_and_straighten(&mut self, geometry: CropAndStraighten) {
        let mut adj = self.source_adjustments();
        adj.geometry = geometry.sanitized();
        self.set_source_adjustments(adj);
    }

    /// Rotates the source photo by one 90° step. The crop rectangle and any fixed aspect ratio
    /// lock turn with the image, so the same region stays framed (a landscape 3:2 crop becomes a
    /// portrait 2:3 crop of the same pixels). The straighten angle is kept: rotations commute.
    pub fn rotate_quarter_turn(&mut self, clockwise: bool) {
        let mut adj = self.source_adjustments();
        let geometry = adj.geometry.sanitized();
        adj.geometry = CropAndStraighten {
            crop: geometry.crop.rotated_quarter_turn(clockwise).clamped_crop(),
            straighten_deg: geometry.straighten_deg,
            quarter_turns: if clockwise {
                (geometry.quarter_turns + 1) % 4
            } else {
                (geometry.quarter_turns + 3) % 4
            },
            aspect_ratio_lock: geometry.aspect_ratio_lock.map(AspectRatioLock::transposed),
        };
        self.set_source_adjustments(adj);
    }

    pub fn set_crop_aspect_ratio_lock(
        &mut self,
        lock: Option<AspectRatioLock>,
        photo_width: u32,
        photo_height: u32,
    ) {
        let mut adj = self.source_adjustments();
        adj.geometry.aspect_ratio_lock = lock.map(AspectRatioLock::sanitized);
        if adj.geometry.aspect_ratio_lock.is_some() {
            adj.geometry = adj
                .geometry
                .fit_crop_to_aspect_lock(photo_width, photo_height);
        }
        self.set_source_adjustments(adj);
    }

    pub fn resize_crop(
        &mut self,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchor,
        photo_width: u32,
        photo_height: u32,
    ) {
        let mut adj = self.source_adjustments();
        let locked_ratio = adj.geometry.aspect_ratio_lock.map(|lock| {
            let oriented_aspect =
                oriented_photo_aspect(photo_width, photo_height, adj.geometry.quarter_turns);
            lock.normalized_ratio(oriented_aspect)
        });
        adj.geometry.crop = resize_rect(
            adj.geometry.crop,
            target_width,
            target_height,
            anchor,
            locked_ratio,
            MIN_CROP_SIZE,
        );
        self.set_source_adjustments(adj);
    }

    /// Appends a new `BlurRegion` overlay layer on top of the stack.
    pub fn add_blur_region(
        &mut self,
        name: Option<&str>,
        blur: BlurRegionLayer,
    ) -> Layer {
        self.ensure_source_layer();
        let resolved_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                let count = self
                    .overlay_layers()
                    .iter()
                    .filter(|l| matches!(l.kind, LayerKind::BlurRegion(_)))
                    .count();
                format!("Blur {}", count + 1)
            });

        let layer = Layer {
            id: uuid::Uuid::new_v4().to_string(),
            name: resolved_name,
            visible: true,
            kind: LayerKind::BlurRegion(blur.sanitized()),
        };
        self.layers.push(layer.clone());
        layer
    }

    /// Appends a new `PlacedImage` overlay layer on top of the stack.
    pub fn add_placed_image(
        &mut self,
        name: Option<&str>,
        mut placed: PlacedImageLayer,
    ) -> Result<Layer, CoreError> {
        self.ensure_source_layer();
        placed.asset_path = validate_asset_path(&placed.asset_path)?;
        let placed = placed.sanitized();

        let resolved_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                std::path::Path::new(&placed.asset_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        let count = self
                            .overlay_layers()
                            .iter()
                            .filter(|l| matches!(l.kind, LayerKind::PlacedImage(_)))
                            .count();
                        format!("Image {}", count + 1)
                    })
            });

        let layer = Layer {
            id: uuid::Uuid::new_v4().to_string(),
            name: resolved_name,
            visible: true,
            kind: LayerKind::PlacedImage(placed),
        };
        self.layers.push(layer.clone());
        Ok(layer)
    }

    /// Updates an existing `BlurRegion` layer's geometry and blur parameters.
    pub fn update_blur_region(
        &mut self,
        layer_id: &str,
        blur: BlurRegionLayer,
    ) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        match &mut self.layers[idx].kind {
            LayerKind::BlurRegion(slot) => {
                *slot = blur.sanitized();
                Ok(self.layers[idx].clone())
            }
            _ => Err(CoreError::InvalidArgument(format!(
                "layer '{layer_id}' is not a blur region layer"
            ))),
        }
    }

    /// Updates an existing `PlacedImage` layer's geometry, asset, rotation, opacity, or aspect lock.
    ///
    /// When `aspect_locked` was already `true` and remains `true` while `bounds` size changes,
    /// the layer's previous normalized aspect ratio is preserved automatically. Bounds that
    /// already carry that ratio (e.g. a frontend's anchored handle drag) are taken as given, so
    /// re-fitting never shifts a layer that is being resized near the photo's edge.
    pub fn update_placed_image(
        &mut self,
        layer_id: &str,
        mut placed: PlacedImageLayer,
    ) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        placed.asset_path = validate_asset_path(&placed.asset_path)?;
        let mut next = placed.sanitized();

        match &mut self.layers[idx].kind {
            LayerKind::PlacedImage(old) => {
                if old.aspect_locked && next.aspect_locked {
                    let width_changed = (next.bounds.width - old.bounds.width).abs() > 1e-6;
                    let height_changed = (next.bounds.height - old.bounds.height).abs() > 1e-6;
                    let ratio = old.bounds.width / old.bounds.height.max(MIN_OVERLAY_SIZE);
                    let next_ratio = next.bounds.width / next.bounds.height.max(MIN_OVERLAY_SIZE);
                    let keeps_ratio = (next_ratio - ratio).abs() <= 1e-4 * ratio.max(1.0);
                    if (width_changed || height_changed) && !keeps_ratio {
                        let moved = (next.bounds.x - old.bounds.x).abs() > 1e-6
                            || (next.bounds.y - old.bounds.y).abs() > 1e-6;
                        // Preserve target position's center if moved, otherwise keep old center.
                        let base = if moved {
                            NormalizedRect {
                                x: next.bounds.x,
                                y: next.bounds.y,
                                width: old.bounds.width,
                                height: old.bounds.height,
                            }
                            .clamped_overlay()
                        } else {
                            old.bounds
                        };
                        let anchor = if moved {
                            ResizeAnchor::TopLeft
                        } else {
                            ResizeAnchor::Center
                        };
                        next.bounds = resize_rect(
                            base,
                            next.bounds.width,
                            next.bounds.height,
                            anchor,
                            Some(ratio),
                            MIN_OVERLAY_SIZE,
                        );
                    }
                }
                *old = next;
                Ok(self.layers[idx].clone())
            }
            _ => Err(CoreError::InvalidArgument(format!(
                "layer '{layer_id}' is not a placed image layer"
            ))),
        }
    }

    /// Moves an overlay layer (`BlurRegion` or `PlacedImage`) by `(delta_x, delta_y)`.
    pub fn move_overlay_layer(
        &mut self,
        layer_id: &str,
        delta_x: f32,
        delta_y: f32,
    ) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        match &mut self.layers[idx].kind {
            LayerKind::BlurRegion(blur) => {
                blur.bounds = move_rect(blur.bounds, delta_x, delta_y, MIN_OVERLAY_SIZE);
            }
            LayerKind::PlacedImage(placed) => {
                placed.bounds = move_rect(placed.bounds, delta_x, delta_y, MIN_OVERLAY_SIZE);
            }
            LayerKind::SourcePhoto(_) => {
                return Err(CoreError::InvalidArgument(
                    "cannot move the base source photo layer".to_string(),
                ));
            }
        }
        Ok(self.layers[idx].clone())
    }

    /// Resizes an overlay layer anchored at `anchor`, preserving aspect ratio when
    /// `PlacedImage.aspect_locked` is `true`.
    pub fn resize_overlay_layer(
        &mut self,
        layer_id: &str,
        target_width: f32,
        target_height: f32,
        anchor: ResizeAnchor,
    ) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        match &mut self.layers[idx].kind {
            LayerKind::BlurRegion(blur) => {
                blur.bounds = resize_rect(
                    blur.bounds,
                    target_width,
                    target_height,
                    anchor,
                    None,
                    MIN_OVERLAY_SIZE,
                );
            }
            LayerKind::PlacedImage(placed) => {
                let locked_ratio = if placed.aspect_locked {
                    Some(placed.bounds.width / placed.bounds.height.max(MIN_OVERLAY_SIZE))
                } else {
                    None
                };
                placed.bounds = resize_rect(
                    placed.bounds,
                    target_width,
                    target_height,
                    anchor,
                    locked_ratio,
                    MIN_OVERLAY_SIZE,
                );
            }
            LayerKind::SourcePhoto(_) => {
                return Err(CoreError::InvalidArgument(
                    "cannot resize the base source photo layer directly; use crop".to_string(),
                ));
            }
        }
        Ok(self.layers[idx].clone())
    }

    /// Renames an overlay layer.
    pub fn rename_layer(&mut self, layer_id: &str, new_name: &str) -> Result<Layer, CoreError> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "layer name must not be empty".to_string(),
            ));
        }
        let idx = self.find_overlay_index(layer_id)?;
        self.layers[idx].name = trimmed.to_string();
        Ok(self.layers[idx].clone())
    }

    /// Explicitly sets an overlay layer's visibility.
    pub fn set_layer_visible(&mut self, layer_id: &str, visible: bool) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        self.layers[idx].visible = visible;
        Ok(self.layers[idx].clone())
    }

    /// Toggles an overlay layer's visibility.
    pub fn toggle_layer_visibility(&mut self, layer_id: &str) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        self.layers[idx].visible = !self.layers[idx].visible;
        Ok(self.layers[idx].clone())
    }

    /// Moves an overlay layer to `to_overlay_index` (`0` = lowest overlay directly above source photo,
    /// `overlay_count - 1` = topmost overlay).
    pub fn reorder_layer(
        &mut self,
        layer_id: &str,
        to_overlay_index: usize,
    ) -> Result<(), CoreError> {
        let from_stack_idx = self.find_overlay_index(layer_id)?;
        let overlay_count = self.layers.len().saturating_sub(1);
        if to_overlay_index >= overlay_count {
            return Err(CoreError::InvalidArgument(format!(
                "overlay index {to_overlay_index} out of bounds for {overlay_count} overlay layers"
            )));
        }
        let to_stack_idx = to_overlay_index + 1;
        if from_stack_idx == to_stack_idx {
            return Ok(());
        }
        let layer = self.layers.remove(from_stack_idx);
        self.layers.insert(to_stack_idx, layer);
        Ok(())
    }

    /// Duplicates an overlay layer immediately above the original layer with a fresh ID.
    pub fn duplicate_layer(&mut self, layer_id: &str) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        let mut copy = self.layers[idx].clone();
        copy.id = uuid::Uuid::new_v4().to_string();
        copy.name = format!("{} Copy", copy.name);
        if let LayerKind::BlurRegion(ref mut blur) = copy.kind {
            // Detached copy should not collide with the original AI detection link.
            blur.source_detection_id = None;
        }
        self.layers.insert(idx + 1, copy.clone());
        Ok(copy)
    }

    /// Deletes an overlay layer from the stack.
    pub fn delete_layer(&mut self, layer_id: &str) -> Result<Layer, CoreError> {
        let idx = self.find_overlay_index(layer_id)?;
        Ok(self.layers.remove(idx))
    }

    fn ensure_source_layer(&mut self) {
        if !matches!(
            self.layers.first(),
            Some(Layer {
                kind: LayerKind::SourcePhoto(_),
                ..
            })
        ) {
            self.layers
                .insert(0, default_source_layer(PhotoAdjustments::default()));
        }
    }

    fn find_overlay_index(&self, layer_id: &str) -> Result<usize, CoreError> {
        let Some(idx) = self.layers.iter().position(|l| l.id == layer_id) else {
            return Err(CoreError::NotFound(format!("layer not found: {layer_id}")));
        };
        if matches!(self.layers[idx].kind, LayerKind::SourcePhoto(_)) {
            return Err(CoreError::InvalidArgument(
                "operation is only permitted on overlay layers, not the base source photo layer"
                    .to_string(),
            ));
        }
        Ok(idx)
    }
}

fn unique_layer_id(raw_id: String, seen: &mut std::collections::HashSet<String>) -> String {
    let trimmed = raw_id.trim();
    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
        return trimmed.to_string();
    }
    loop {
        let candidate = uuid::Uuid::new_v4().to_string();
        if seen.insert(candidate.clone()) {
            return candidate;
        }
    }
}

// -----------------------------------------------------------------------------
// Per-photo transactional Undo/Redo & Gesture Coalescing
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct UndoEntry {
    label: String,
    before: PhotoEditGraph,
    after: PhotoEditGraph,
}

#[derive(Debug, Clone)]
struct ActiveGesture {
    id: String,
    label: String,
    initial_state: PhotoEditGraph,
}

/// Per-photo transactional undo/redo history with interactive gesture coalescing.
#[derive(Debug, Clone)]
pub struct PhotoHistory {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    active_gesture: Option<ActiveGesture>,
    max_entries: usize,
}

impl Default for PhotoHistory {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_MAX_UNDO_ENTRIES)
    }
}

impl PhotoHistory {
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            active_gesture: None,
            max_entries: max_entries.max(1),
        }
    }

    pub fn has_active_gesture(&self) -> bool {
        self.active_gesture.is_some()
    }

    pub fn active_gesture_id(&self) -> Option<&str> {
        self.active_gesture.as_ref().map(|g| g.id.as_str())
    }

    pub fn state(&self) -> HistoryState {
        HistoryState {
            can_undo: !self.undo_stack.is_empty(),
            can_redo: !self.redo_stack.is_empty(),
            undo_count: self.undo_stack.len() as u32,
            redo_count: self.redo_stack.len() as u32,
            next_undo_label: self.undo_stack.last().map(|e| e.label.clone()),
            next_redo_label: self.redo_stack.last().map(|e| e.label.clone()),
            has_active_gesture: self.active_gesture.is_some(),
        }
    }

    /// Starts an interactive gesture capturing `initial_state` so subsequent updates coalesce
    /// into a single undo entry upon `commit_gesture`.
    pub fn begin_gesture(
        &mut self,
        label: impl Into<String>,
        initial_state: PhotoEditGraph,
    ) -> Result<String, CoreError> {
        if self.active_gesture.is_some() {
            return Err(CoreError::InvalidArgument(
                "a gesture is already active for this photo".to_string(),
            ));
        }
        let trimmed = label.into();
        let label = if trimmed.trim().is_empty() {
            "Edit".to_string()
        } else {
            trimmed.trim().to_string()
        };
        let id = uuid::Uuid::new_v4().to_string();
        self.active_gesture = Some(ActiveGesture {
            id: id.clone(),
            label,
            initial_state,
        });
        Ok(id)
    }

    /// Commits the active gesture against `final_state`.
    /// Returns `Ok(true)` if an undo entry was recorded (state changed), `Ok(false)` if no-op.
    pub fn commit_gesture(&mut self, final_state: PhotoEditGraph) -> Result<bool, CoreError> {
        let gesture = self.active_gesture.take().ok_or_else(|| {
            CoreError::InvalidArgument("no active gesture to commit for this photo".to_string())
        })?;
        if gesture.initial_state == final_state {
            return Ok(false);
        }
        self.push_entry(UndoEntry {
            label: gesture.label,
            before: gesture.initial_state,
            after: final_state,
        });
        Ok(true)
    }

    /// Cancels the active gesture and returns the `initial_state` to restore without touching history.
    pub fn cancel_gesture(&mut self) -> Result<PhotoEditGraph, CoreError> {
        let gesture = self.active_gesture.take().ok_or_else(|| {
            CoreError::InvalidArgument("no active gesture to cancel for this photo".to_string())
        })?;
        Ok(gesture.initial_state)
    }

    /// Records a standalone (non-gesture) edit transaction. No-op transitions are ignored.
    pub fn record_transaction(
        &mut self,
        label: impl Into<String>,
        before: PhotoEditGraph,
        after: PhotoEditGraph,
    ) -> bool {
        if before == after {
            return false;
        }
        let label = label.into();
        let label = if label.trim().is_empty() {
            "Edit".to_string()
        } else {
            label.trim().to_string()
        };
        self.push_entry(UndoEntry {
            label,
            before,
            after,
        });
        true
    }

    /// Pops the most recent undo entry, moves it to the redo stack, and returns the `before` graph.
    pub fn undo(&mut self) -> Option<PhotoEditGraph> {
        let entry = self.undo_stack.pop()?;
        let restored = entry.before.clone();
        self.redo_stack.push(entry);
        Some(restored)
    }

    /// Pops the most recent redo entry, moves it back to the undo stack, and returns the `after` graph.
    pub fn redo(&mut self) -> Option<PhotoEditGraph> {
        let entry = self.redo_stack.pop()?;
        let restored = entry.after.clone();
        self.undo_stack.push(entry);
        Some(restored)
    }

    fn push_entry(&mut self, entry: UndoEntry) {
        self.redo_stack.clear();
        self.undo_stack.push(entry);
        if self.undo_stack.len() > self.max_entries {
            let excess = self.undo_stack.len() - self.max_entries;
            self.undo_stack.drain(0..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_all_numeric_bounds_and_sanitizes_non_finite_values() {
        let light = LightAndColor {
            exposure_ev: 99.0,
            contrast: -5.0,
            highlights: f32::NAN,
            shadows: f32::INFINITY,
            temperature: f32::NEG_INFINITY,
            tint: 2.5,
        }
        .sanitized();
        assert_eq!(light.exposure_ev, EXPOSURE_EV_MAX);
        assert_eq!(light.contrast, CONTRAST_MIN);
        assert_eq!(light.highlights, 0.0);
        assert_eq!(light.shadows, 0.0);
        assert_eq!(light.temperature, 0.0);
        assert_eq!(light.tint, TINT_MAX);

        let geom = CropAndStraighten {
            crop: NormalizedRect {
                x: -0.5,
                y: 0.95,
                width: 2.0,
                height: 0.0001,
            },
            straighten_deg: -120.0,
            quarter_turns: 7,
            aspect_ratio_lock: Some(AspectRatioLock::Custom {
                width: -4.0,
                height: 500.0,
            }),
        }
        .sanitized();
        assert_eq!(geom.crop.x, 0.0);
        assert_eq!(geom.crop.width, 1.0);
        assert_eq!(geom.crop.height, MIN_CROP_SIZE);
        assert!((geom.crop.y - 0.95).abs() < 1e-6);
        assert_eq!(geom.straighten_deg, STRAIGHTEN_DEG_MIN);
        assert_eq!(geom.quarter_turns, 3);
        assert_eq!(
            geom.aspect_ratio_lock,
            Some(AspectRatioLock::Custom {
                width: CUSTOM_ASPECT_MIN,
                height: CUSTOM_ASPECT_MAX,
            })
        );

        let blur = BlurRegionLayer {
            bounds: NormalizedRect {
                x: 0.9,
                y: 0.9,
                width: 0.4,
                height: 0.3,
            },
            border_radius: 5.0,
            intensity: -0.5,
            rotation_deg: 270.0,
            shape: Default::default(),
            pixelated: false,
            source_detection_id: Some("  ".to_string()),
        }
        .sanitized();
        assert!((blur.bounds.x - 0.6).abs() < 1e-6);
        assert!((blur.bounds.y - 0.7).abs() < 1e-6);
        assert_eq!(blur.border_radius, 1.0);
        assert_eq!(blur.intensity, 0.0);
        assert_eq!(blur.rotation_deg, -90.0);
        assert_eq!(blur.source_detection_id, None);

        let placed = PlacedImageLayer {
            asset_path: "assets/logo.png".to_string(),
            bounds: NormalizedRect {
                x: f32::NAN,
                y: 0.2,
                width: 0.0,
                height: 0.5,
            },
            rotation_deg: -270.0,
            opacity: 1.5,
            aspect_locked: true,
        }
        .sanitized();
        assert_eq!(placed.bounds.x, 0.0);
        assert_eq!(placed.bounds.width, MIN_OVERLAY_SIZE);
        assert_eq!(placed.rotation_deg, 90.0);
        assert_eq!(placed.opacity, 1.0);
    }

    #[test]
    fn aspect_preserving_resize_handles_corners_edges_and_canvas_bounds() {
        // 2:1 aspect ratio rect anchored at TopLeft (0.4, 0.4), max space 0.6 x 0.6.
        let initial = NormalizedRect::new(0.4, 0.4, 0.2, 0.1);
        let ratio = initial.width / initial.height;

        // Grow width beyond available space -> clamps to width 0.6, height 0.3 (still 2:1).
        let r1 = resize_rect(initial, 0.8, 0.1, ResizeAnchor::TopLeft, Some(ratio), MIN_OVERLAY_SIZE);
        assert!((r1.x - 0.4).abs() < 1e-5);
        assert!((r1.y - 0.4).abs() < 1e-5);
        assert!((r1.width - 0.6).abs() < 1e-5);
        assert!((r1.height - 0.3).abs() < 1e-5);
        assert!(((r1.width / r1.height) - ratio).abs() < 1e-5);

        // Near bottom edge (y = 0.8, max_h = 0.2): height limits growth to 0.4 x 0.2 (still 2:1).
        let near_bottom = NormalizedRect::new(0.2, 0.8, 0.2, 0.1);
        let r2 = resize_rect(near_bottom, 0.7, 0.5, ResizeAnchor::TopLeft, Some(ratio), MIN_OVERLAY_SIZE);
        assert!((r2.width - 0.4).abs() < 1e-5);
        assert!((r2.height - 0.2).abs() < 1e-5);
        assert!(((r2.width / r2.height) - ratio).abs() < 1e-5);

        // Top edge anchor is height-driven.
        let r3 = resize_rect(initial, 0.9, 0.2, ResizeAnchor::Top, Some(ratio), MIN_OVERLAY_SIZE);
        assert!((r3.y - 0.4).abs() < 1e-5);
        assert!((r3.height - 0.2).abs() < 1e-5);
        assert!((r3.width - 0.4).abs() < 1e-5);
    }

    #[test]
    fn json_roundtrip_validates_schema_version_and_clamps_corrupt_bounds() {
        let mut graph = PhotoEditGraph::new();
        graph.set_light_and_color(LightAndColor {
            exposure_ev: 1.25,
            contrast: 0.3,
            highlights: -0.4,
            shadows: 0.5,
            temperature: 0.2,
            tint: -0.1,
        });
        graph.add_blur_region(
            Some("Face Blur"),
            BlurRegionLayer {
                bounds: NormalizedRect::new(0.2, 0.2, 0.15, 0.2),
                border_radius: 0.8,
                intensity: 0.9,
                rotation_deg: 15.0,
                shape: Default::default(),
                pixelated: false,
                source_detection_id: Some("det-1".to_string()),
            },
        );
        graph
            .add_placed_image(
                Some("Station Logo"),
                PlacedImageLayer {
                    asset_path: "assets/logo.png".to_string(),
                    bounds: NormalizedRect::new(0.75, 0.8, 0.2, 0.15),
                    rotation_deg: -5.0,
                    opacity: 0.85,
                    aspect_locked: true,
                },
            )
            .unwrap();

        let json = graph.to_json().unwrap();
        let restored = PhotoEditGraph::from_json(&json).unwrap();
        assert_eq!(restored, graph);
        assert_eq!(restored.schema_version, PROJECT_SCHEMA_VERSION);

        // Future schema version is rejected.
        let mut val: serde_json::Value = serde_json::from_str(&json).unwrap();
        val["schema_version"] = serde_json::json!(PROJECT_SCHEMA_VERSION + 1);
        let future_json = serde_json::to_string(&val).unwrap();
        assert!(matches!(
            PhotoEditGraph::from_json(&future_json),
            Err(CoreError::UnsupportedSchemaVersion { .. })
        ));
    }

    #[test]
    fn history_gesture_coalescing_and_undo_redo_branching() {
        let mut history = PhotoHistory::default();
        let s0 = PhotoEditGraph::new();
        let mut s1 = s0.clone();
        s1.set_light_and_color(LightAndColor {
            exposure_ev: 0.5,
            ..Default::default()
        });
        let mut s2 = s1.clone();
        s2.set_light_and_color(LightAndColor {
            exposure_ev: 1.5,
            ..Default::default()
        });

        // Coalesce multi-step slider drag into a single entry.
        history.begin_gesture("Exposure", s0.clone()).unwrap();
        assert!(history.has_active_gesture());
        assert!(history.commit_gesture(s2.clone()).unwrap());
        assert_eq!(history.state().undo_count, 1);
        assert_eq!(history.state().next_undo_label.as_deref(), Some("Exposure"));

        // Second standalone edit.
        let mut s3 = s2.clone();
        s3.set_light_and_color(LightAndColor {
            exposure_ev: 1.5,
            contrast: 0.4,
            ..Default::default()
        });
        assert!(history.record_transaction("Contrast", s2.clone(), s3.clone()));
        assert_eq!(history.state().undo_count, 2);

        // Undo back to s2, then branch with a new edit s4 -> redo stack clears.
        assert_eq!(history.undo(), Some(s2.clone()));
        assert!(history.state().can_redo);
        assert_eq!(history.state().redo_count, 1);

        let mut s4 = s2.clone();
        s4.set_light_and_color(LightAndColor {
            exposure_ev: 1.5,
            shadows: 0.6,
            ..Default::default()
        });
        assert!(history.record_transaction("Shadows", s2.clone(), s4.clone()));
        assert!(!history.state().can_redo);
        assert_eq!(history.state().redo_count, 0);
        assert_eq!(history.undo(), Some(s2));
        assert_eq!(history.redo(), Some(s4));
    }
}
