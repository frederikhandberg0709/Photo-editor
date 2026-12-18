use std::io::Cursor;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageBuffer, Rgb, Rgba};
use rawler::decoders::RawDecodeParams;
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::rawsource::RawSource;
use serde::{Deserialize, Serialize};
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{JpegDecoder, JpegScale};

use crate::error::CoreError;
use crate::metadata::{
    classify_photo_format, extract_icc_profile_from_bytes, find_embedded_jpegs_in_raw,
    read_exif_orientation_from_bytes,
};
use crate::model::PhotoFormat;

/// Output pixel layout for 8-bit decoded image buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PixelFormat {
    /// Tightly packed 24-bit RGB (`width * height * 3` bytes).
    #[default]
    Rgb8,
    /// Tightly packed 32-bit RGBA (`width * height * 4` bytes, opaque alpha = `255`).
    Rgba8,
}

impl PixelFormat {
    #[inline]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }
}

/// Strategy controlling quality vs. speed during image decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DecodeMode {
    /// Optimized for rapid Review culling and grid thumbnails.
    ///
    /// - For RAW files: prefers embedded preview/full JPEG streams when available, falling back
    ///   to full linear demosaicing only if no embedded preview exists.
    /// - For JPEG files: may use reduced-IDCT scaling when `max_long_edge` allows.
    #[default]
    FastPreview,
    /// Authoritative high-quality decode for Edit and Export.
    ///
    /// - For RAW files: runs full linear RAW demosaicing, white balance, and color calibration.
    /// - For JPEG files: decodes full resolution before optional high-quality resampling.
    FullQuality,
}

/// Parameters controlling how an image file or buffer is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DecodeOptions {
    pub mode: DecodeMode,
    pub pixel_format: PixelFormat,
    /// Optional maximum long edge in pixels. Never upscales smaller images.
    pub max_long_edge: Option<u32>,
    /// When `true` (default), applies EXIF orientation normalization (`1..=8`) so pixels are
    /// always upright.
    pub apply_exif_orientation: bool,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            mode: DecodeMode::FullQuality,
            pixel_format: PixelFormat::Rgb8,
            max_long_edge: None,
            apply_exif_orientation: true,
        }
    }
}

impl DecodeOptions {
    pub const fn thumbnail(max_long_edge: u32) -> Self {
        Self {
            mode: DecodeMode::FastPreview,
            pixel_format: PixelFormat::Rgba8,
            max_long_edge: Some(max_long_edge),
            apply_exif_orientation: true,
        }
    }

    pub const fn proxy(max_long_edge: u32) -> Self {
        Self {
            mode: DecodeMode::FullQuality,
            pixel_format: PixelFormat::Rgba8,
            max_long_edge: Some(max_long_edge),
            apply_exif_orientation: true,
        }
    }

    pub const fn full_quality(pixel_format: PixelFormat) -> Self {
        Self {
            mode: DecodeMode::FullQuality,
            pixel_format,
            max_long_edge: None,
            apply_exif_orientation: true,
        }
    }
}

/// Decoded, oriented 8-bit RGB or RGBA pixel buffer along with source metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub pixels: Vec<u8>,
    /// Oriented full-resolution width of the source photo (before any `max_long_edge` resize).
    pub original_width: u32,
    /// Oriented full-resolution height of the source photo (before any `max_long_edge` resize).
    pub original_height: u32,
    /// Source EXIF orientation tag (`1..=8`) observed prior to normalization.
    pub exif_orientation: u8,
    /// Extracted raw ICC color profile bytes, if embedded in the source image.
    pub icc_profile: Option<Vec<u8>>,
    /// `true` when a RAW photo was satisfied using its embedded preview JPEG instead of demosaic.
    pub used_embedded_preview: bool,
}

impl DecodedImage {
    /// Total pixel buffer size in bytes.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Approximate heap memory footprint used by cache accounting.
    #[inline]
    pub fn memory_bytes(&self) -> usize {
        self.pixels.len() + self.icc_profile.as_ref().map_or(0, Vec::len)
    }

    /// Converts this decoded buffer to the requested `PixelFormat` (cloning if unchanged).
    pub fn to_pixel_format(&self, target: PixelFormat) -> Self {
        if self.pixel_format == target {
            return self.clone();
        }
        let pixels = convert_pixel_format(&self.pixels, self.pixel_format, target);
        Self {
            width: self.width,
            height: self.height,
            pixel_format: target,
            pixels,
            original_width: self.original_width,
            original_height: self.original_height,
            exif_orientation: self.exif_orientation,
            icc_profile: self.icc_profile.clone(),
            used_embedded_preview: self.used_embedded_preview,
        }
    }

    /// Resizes down so `max(width, height) <= max_long_edge` while preserving aspect ratio.
    /// Never upscales images that already fit within `max_long_edge`.
    pub fn resize_to_long_edge(&self, max_long_edge: u32, high_quality: bool) -> Self {
        let Some((target_w, target_h)) =
            fit_long_edge(self.width, self.height, max_long_edge)
        else {
            return self.clone();
        };
        let filter = if high_quality {
            FilterType::CatmullRom
        } else {
            FilterType::Triangle
        };
        let pixels = resize_pixels(
            &self.pixels,
            self.width,
            self.height,
            self.pixel_format,
            target_w,
            target_h,
            filter,
        );
        Self {
            width: target_w,
            height: target_h,
            pixel_format: self.pixel_format,
            pixels,
            original_width: self.original_width,
            original_height: self.original_height,
            exif_orientation: self.exif_orientation,
            icc_profile: self.icc_profile.clone(),
            used_embedded_preview: self.used_embedded_preview,
        }
    }

    /// Encodes the oriented image as an 8-bit RGB JPEG (used for disk cache persistence).
    pub fn encode_jpeg(&self, quality: u8) -> Result<Vec<u8>, CoreError> {
        let q = quality.clamp(1, 100);
        let mut out = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut out, q);
        match self.pixel_format {
            PixelFormat::Rgb8 => {
                encoder
                    .encode(
                        &self.pixels,
                        self.width,
                        self.height,
                        image::ExtendedColorType::Rgb8,
                    )
                    .map_err(|err| CoreError::Decode(format!("JPEG encode failed: {err}")))?;
            }
            PixelFormat::Rgba8 => {
                let rgb = convert_pixel_format(&self.pixels, PixelFormat::Rgba8, PixelFormat::Rgb8);
                encoder
                    .encode(&rgb, self.width, self.height, image::ExtendedColorType::Rgb8)
                    .map_err(|err| CoreError::Decode(format!("JPEG encode failed: {err}")))?;
            }
        }
        Ok(out)
    }
}

/// Oriented linear floating-point RGB buffer (`f32`, 3 channels per pixel) produced by full
/// RAW demosaicing before sRGB gamma encoding.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedLinearImage {
    pub width: u32,
    pub height: u32,
    /// Interleaved linear RGB values (`width * height * 3` floats, nominal `0.0..=1.0`).
    pub pixels: Vec<f32>,
    pub exif_orientation: u8,
    pub icc_profile: Option<Vec<u8>>,
}

/// Platform-agnostic image decoder abstraction for JPEG and Camera RAW files.
pub trait ImageDecoder: Send + Sync {
    /// Decodes a photo file from disk using `options`.
    fn decode_file(&self, path: &Path, options: &DecodeOptions) -> Result<DecodedImage, CoreError> {
        self.decode_file_cancellable(path, options, None)
    }

    /// Decodes a photo file from disk with optional cooperative cancellation.
    fn decode_file_cancellable(
        &self,
        path: &Path,
        options: &DecodeOptions,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<DecodedImage, CoreError>;

    /// Decodes an in-memory photo buffer using `options`.
    fn decode_bytes(
        &self,
        bytes: &[u8],
        format_hint: Option<PhotoFormat>,
        options: &DecodeOptions,
    ) -> Result<DecodedImage, CoreError> {
        self.decode_bytes_cancellable(bytes, format_hint, options, None)
    }

    /// Decodes an in-memory photo buffer with optional cooperative cancellation.
    fn decode_bytes_cancellable(
        &self,
        bytes: &[u8],
        format_hint: Option<PhotoFormat>,
        options: &DecodeOptions,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<DecodedImage, CoreError>;

    /// Decodes a camera RAW file into an oriented linear floating-point RGB buffer (no sRGB gamma).
    fn decode_linear_raw_file(&self, path: &Path) -> Result<DecodedLinearImage, CoreError>;

    /// Decodes an in-memory camera RAW buffer into an oriented linear floating-point RGB buffer.
    fn decode_linear_raw_bytes(&self, bytes: &[u8]) -> Result<DecodedLinearImage, CoreError>;
}

/// Default pure-Rust decoder combining `zune-jpeg` (SIMD JPEG) and `rawler` (Camera RAW).
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultImageDecoder;

impl DefaultImageDecoder {
    pub const fn new() -> Self {
        Self
    }
}

impl ImageDecoder for DefaultImageDecoder {
    fn decode_file_cancellable(
        &self,
        path: &Path,
        options: &DecodeOptions,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<DecodedImage, CoreError> {
        check_cancelled(cancel)?;
        if !path.is_file() {
            return Err(CoreError::MissingSourceFile {
                path: path.display().to_string(),
            });
        }

        let format_hint = classify_photo_format(path);
        match format_hint {
            Some(PhotoFormat::Raw) => {
                let raw_source = open_raw_source(path)?;
                decode_raw_source(&raw_source, options, cancel)
            }
            Some(PhotoFormat::Jpeg) => {
                let bytes = std::fs::read(path)?;
                decode_jpeg_bytes(&bytes, options, cancel)
            }
            None => {
                let bytes = std::fs::read(path)?;
                self.decode_bytes_cancellable(&bytes, None, options, cancel)
            }
        }
    }

    fn decode_bytes_cancellable(
        &self,
        bytes: &[u8],
        format_hint: Option<PhotoFormat>,
        options: &DecodeOptions,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<DecodedImage, CoreError> {
        check_cancelled(cancel)?;
        if bytes.is_empty() {
            return Err(CoreError::Decode("image data is empty".to_string()));
        }

        let detected = format_hint.or_else(|| sniff_photo_format(bytes));
        match detected {
            Some(PhotoFormat::Jpeg) => decode_jpeg_bytes(bytes, options, cancel),
            Some(PhotoFormat::Raw) => {
                let raw_source = RawSource::new_from_slice(bytes);
                decode_raw_source(&raw_source, options, cancel)
            }
            None => decode_generic_raster_bytes(bytes, options, cancel),
        }
    }

    fn decode_linear_raw_file(&self, path: &Path) -> Result<DecodedLinearImage, CoreError> {
        if !path.is_file() {
            return Err(CoreError::MissingSourceFile {
                path: path.display().to_string(),
            });
        }
        let raw_source = open_raw_source(path)?;
        decode_linear_raw_source(&raw_source)
    }

    fn decode_linear_raw_bytes(&self, bytes: &[u8]) -> Result<DecodedLinearImage, CoreError> {
        if bytes.is_empty() {
            return Err(CoreError::Decode("RAW image data is empty".to_string()));
        }
        let raw_source = RawSource::new_from_slice(bytes);
        decode_linear_raw_source(&raw_source)
    }
}

#[inline]
fn check_cancelled(cancel: Option<&Arc<AtomicBool>>) -> Result<(), CoreError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(CoreError::Cancelled);
    }
    Ok(())
}

/// Sniffs whether raw bytes start with JPEG or a known camera RAW container signature.
pub fn sniff_photo_format(bytes: &[u8]) -> Option<PhotoFormat> {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return Some(PhotoFormat::Jpeg);
    }
    if bytes.len() >= 16 && &bytes[..16] == b"FUJIFILMCCD-RAW " {
        return Some(PhotoFormat::Raw);
    }
    // Canon CR3 (ISO BMFF `ftypcrx `)
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && &bytes[8..12] == b"crx " {
        return Some(PhotoFormat::Raw);
    }
    // TIFF-based RAWs (DNG, CR2, NEF, ARW, ORF, RW2, PEF, SRW)
    if bytes.len() >= 4 {
        let le = bytes[0] == b'I'
            && bytes[1] == b'I'
            && matches!((bytes[2], bytes[3]), (42, 0) | (0x52, 0x4F) | (0x55, 0x00));
        let be = bytes[0] == b'M' && bytes[1] == b'M' && bytes[2] == 0 && bytes[3] == 42;
        if le || be {
            return Some(PhotoFormat::Raw);
        }
    }
    None
}

fn open_raw_source(path: &Path) -> Result<RawSource, CoreError> {
    match RawSource::new(path) {
        Ok(source) => Ok(source),
        Err(_) => {
            // Fallback to reading into memory (handles 0-byte files or external/FUSE/iOS
            // security-scoped volumes where mmap/madvise may fail).
            let bytes = std::fs::read(path)?;
            if bytes.is_empty() {
                return Err(CoreError::Decode(format!(
                    "RAW file is empty: {}",
                    path.display()
                )));
            }
            Ok(RawSource::new_from_shared_vec(Arc::new(bytes)).with_path(path))
        }
    }
}

// -----------------------------------------------------------------------------
// JPEG Decoding (zune-jpeg + EXIF orientation + ICC extraction)
// -----------------------------------------------------------------------------

fn decode_jpeg_bytes(
    bytes: &[u8],
    options: &DecodeOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<DecodedImage, CoreError> {
    check_cancelled(cancel)?;
    if bytes.len() < 2 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(CoreError::Decode(
            "invalid JPEG: missing SOI marker".to_string(),
        ));
    }

    let orientation = read_exif_orientation_from_bytes(bytes, PhotoFormat::Jpeg);
    let out_colorspace = match options.pixel_format {
        PixelFormat::Rgb8 => ColorSpace::RGB,
        PixelFormat::Rgba8 => ColorSpace::RGBA,
    };

    // First decode headers to read coded dimensions, input colorspace, and ICC profile.
    const MAX_JPEG_EDGE: usize = 24_576;
    const MAX_JPEG_PIXELS: u64 = 150_000_000;
    let header_opts = DecoderOptions::default()
        .set_max_width(MAX_JPEG_EDGE)
        .set_max_height(MAX_JPEG_EDGE)
        .jpeg_set_out_colorspace(out_colorspace);
    let (coded_w, coded_h, input_cs, header_icc) =
        panic::catch_unwind(AssertUnwindSafe(|| -> Result<_, CoreError> {
            let mut header_decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), header_opts);
            attach_zune_cancel(&mut header_decoder, cancel);
            header_decoder.decode_headers().map_err(map_zune_error)?;

            let info = header_decoder.info().ok_or_else(|| {
                CoreError::Decode("JPEG header decoded without dimensions".to_string())
            })?;
            let coded_w = info.width as u32;
            let coded_h = info.height as u32;
            if coded_w == 0 || coded_h == 0 {
                return Err(CoreError::Decode("JPEG has zero dimensions".to_string()));
            }
            if (coded_w as u64).saturating_mul(coded_h as u64) > MAX_JPEG_PIXELS {
                return Err(CoreError::Decode(format!(
                    "JPEG dimensions {coded_w}x{coded_h} exceed maximum supported pixel limit"
                )));
            }
            let input_cs = header_decoder.input_colorspace();
            let icc = header_decoder.icc_profile().filter(|p| !p.is_empty());
            Ok((coded_w, coded_h, input_cs, icc))
        }))
        .map_err(|_| CoreError::Decode("JPEG decoder encountered malformed header".to_string()))??;

    let icc_profile = header_icc.or_else(|| extract_icc_profile_from_bytes(bytes));

    let (original_width, original_height) =
        oriented_dimensions(coded_w, coded_h, orientation, options.apply_exif_orientation);

    // Choose optional reduced-IDCT scale in FastPreview mode when downscaling significantly.
    let chosen_scale = if options.mode == DecodeMode::FastPreview {
        options
            .max_long_edge
            .and_then(|edge| choose_jpeg_idct_scale(coded_w.max(coded_h), edge))
    } else {
        None
    };

    let (decoded_w, decoded_h, decoded_pixels) =
        decode_jpeg_with_scale(bytes, out_colorspace, input_cs, chosen_scale, cancel).or_else(
            |err| {
                // If reduced-IDCT fails on an exotic JPEG, transparently retry at 1:1 scale.
                if chosen_scale.is_some() && !matches!(err, CoreError::Cancelled) {
                    decode_jpeg_with_scale(bytes, out_colorspace, input_cs, None, cancel)
                } else {
                    Err(err)
                }
            },
        )?;

    check_cancelled(cancel)?;

    let bpp = options.pixel_format.bytes_per_pixel();
    let expected_len = (decoded_w as usize)
        .checked_mul(decoded_h as usize)
        .and_then(|px| px.checked_mul(bpp))
        .ok_or_else(|| CoreError::Decode("decoded JPEG buffer size overflow".to_string()))?;
    if decoded_pixels.len() != expected_len {
        return Err(CoreError::Decode(format!(
            "decoded JPEG byte length mismatch: expected {expected_len}, got {}",
            decoded_pixels.len()
        )));
    }

    let (oriented_w, oriented_h, oriented_pixels) = if options.apply_exif_orientation {
        orient_buffer(&decoded_pixels, decoded_w, decoded_h, bpp, orientation)
    } else {
        (decoded_w, decoded_h, decoded_pixels)
    };

    check_cancelled(cancel)?;

    let (final_w, final_h, final_pixels) = match options.max_long_edge {
        Some(max_edge) => match fit_long_edge(oriented_w, oriented_h, max_edge) {
            Some((tw, th)) => {
                let filter = match options.mode {
                    DecodeMode::FastPreview => FilterType::Triangle,
                    DecodeMode::FullQuality => FilterType::CatmullRom,
                };
                let resized = resize_pixels(
                    &oriented_pixels,
                    oriented_w,
                    oriented_h,
                    options.pixel_format,
                    tw,
                    th,
                    filter,
                );
                (tw, th, resized)
            }
            None => (oriented_w, oriented_h, oriented_pixels),
        },
        None => (oriented_w, oriented_h, oriented_pixels),
    };

    Ok(DecodedImage {
        width: final_w,
        height: final_h,
        pixel_format: options.pixel_format,
        pixels: final_pixels,
        original_width,
        original_height,
        exif_orientation: orientation,
        icc_profile,
        used_embedded_preview: false,
    })
}

fn decode_jpeg_with_scale(
    bytes: &[u8],
    out_colorspace: ColorSpace,
    input_cs: Option<ColorSpace>,
    scale: Option<JpegScale>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(u32, u32, Vec<u8>), CoreError> {
    let is_cmyk = matches!(input_cs, Some(ColorSpace::CMYK | ColorSpace::YCCK));
    let request_cs = if is_cmyk {
        ColorSpace::CMYK
    } else {
        out_colorspace
    };

    let mut dec_opts = DecoderOptions::default()
        .set_max_width(24_576)
        .set_max_height(24_576)
        .jpeg_set_out_colorspace(request_cs);
    if let Some(s) = scale {
        dec_opts = dec_opts.jpeg_set_scale(s);
    }

    let (out_w, out_h, raw_pixels) =
        panic::catch_unwind(AssertUnwindSafe(|| -> Result<_, CoreError> {
            let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), dec_opts);
            attach_zune_cancel(&mut decoder, cancel);
            decoder.decode_headers().map_err(map_zune_error)?;

            let (out_w, out_h) = decoder
                .output_dimensions()
                .or_else(|| decoder.info().map(|i| (i.width as usize, i.height as usize)))
                .ok_or_else(|| {
                    CoreError::Decode("unable to determine JPEG output dimensions".to_string())
                })?;

            let raw_pixels = decoder.decode().map_err(map_zune_error)?;
            Ok((out_w, out_h, raw_pixels))
        }))
        .map_err(|_| CoreError::Decode("JPEG decoder encountered malformed data".to_string()))??;

    let pixels = if is_cmyk {
        cmyk_to_rgb_or_rgba(&raw_pixels, out_colorspace == ColorSpace::RGBA)
    } else {
        raw_pixels
    };

    Ok((out_w as u32, out_h as u32, pixels))
}

fn attach_zune_cancel<T: zune_jpeg::zune_core::bytestream::ZByteReaderTrait>(
    decoder: &mut JpegDecoder<T>,
    cancel: Option<&Arc<AtomicBool>>,
) {
    if let Some(flag) = cancel {
        let cloned = Arc::clone(flag);
        decoder.set_cancel(move || cloned.load(Ordering::Relaxed));
    }
}

fn map_zune_error(err: zune_jpeg::errors::DecodeErrors) -> CoreError {
    if matches!(err, zune_jpeg::errors::DecodeErrors::Cancelled) {
        CoreError::Cancelled
    } else {
        CoreError::Decode(format!("JPEG decode failed: {err}"))
    }
}

fn choose_jpeg_idct_scale(source_long_edge: u32, target_long_edge: u32) -> Option<JpegScale> {
    if target_long_edge == 0 || source_long_edge < target_long_edge.saturating_mul(2) {
        return None;
    }
    // Select the smallest n/8 ratio such that scaled_long_edge >= target_long_edge (with a tiny
    // margin so the subsequent Triangle downsample stays crisp).
    let candidates: [(u32, JpegScale); 4] = [
        (1, JpegScale::Eighth),
        (2, JpegScale::Quarter),
        (4, JpegScale::Half),
        (6, JpegScale::ThreeQuarters),
    ];
    for (num, scale) in candidates {
        let scaled = (source_long_edge as u64 * num as u64) / 8;
        if scaled >= target_long_edge as u64 {
            return Some(scale);
        }
    }
    None
}

fn cmyk_to_rgb_or_rgba(cmyk: &[u8], rgba: bool) -> Vec<u8> {
    let px_count = cmyk.len() / 4;
    let bpp = if rgba { 4 } else { 3 };
    let mut out = Vec::with_capacity(px_count * bpp);
    for chunk in cmyk.chunks_exact(4) {
        let c = chunk[0] as u32;
        let m = chunk[1] as u32;
        let y = chunk[2] as u32;
        let k = chunk[3] as u32;
        let r = ((c * k) / 255) as u8;
        let g = ((m * k) / 255) as u8;
        let b = ((y * k) / 255) as u8;
        out.push(r);
        out.push(g);
        out.push(b);
        if rgba {
            out.push(255);
        }
    }
    out
}

// -----------------------------------------------------------------------------
// Camera RAW Decoding (rawler + embedded preview fast path + linear demosaic)
// -----------------------------------------------------------------------------

fn decode_raw_source(
    raw_source: &RawSource,
    options: &DecodeOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<DecodedImage, CoreError> {
    check_cancelled(cancel)?;
    validate_tiff_ifd_acyclic(raw_source.buf())?;

    let container_orientation = read_exif_orientation_from_bytes(raw_source.buf(), PhotoFormat::Raw);
    let container_icc = extract_icc_profile_from_bytes(raw_source.buf());
    let is_raw_container = sniff_photo_format(raw_source.buf()) == Some(PhotoFormat::Raw);

    let decoder_result = catch_rawler_panic(is_raw_container, || rawler::get_decoder(raw_source));

    match decoder_result {
        Ok(decoder) => {
            let params = RawDecodeParams::default();
            let raw_meta =
                catch_rawler_panic(is_raw_container, || decoder.raw_metadata(raw_source, &params))
                    .ok();
            let meta_orientation = raw_meta
                .as_ref()
                .and_then(|m| m.exif.orientation)
                .map(|o| o as u8)
                .filter(|o| (1..=8).contains(o))
                .unwrap_or(container_orientation);

            if options.mode == DecodeMode::FastPreview {
                check_cancelled(cancel)?;
                if let Some(preview) = try_extract_rawler_preview(
                    decoder.as_ref(),
                    raw_source,
                    &params,
                    meta_orientation,
                    container_icc.clone(),
                    options,
                    cancel,
                )? {
                    return Ok(preview);
                }

                // Fallback scan for embedded JPEGs inside the RAW container before demosaicing.
                if let Some(preview) = try_extract_container_jpeg_preview(
                    raw_source.buf(),
                    meta_orientation,
                    container_icc.clone(),
                    options,
                    cancel,
                )? {
                    return Ok(preview);
                }
            }

            check_cancelled(cancel)?;
            develop_raw_to_8bit(
                decoder.as_ref(),
                raw_source,
                &params,
                meta_orientation,
                container_icc,
                options,
                cancel,
            )
        }
        Err(rawler_err) => {
            // If rawler doesn't recognize a brand-new or minimal camera RAW in FastPreview mode,
            // try extracting an embedded preview JPEG before failing.
            if options.mode == DecodeMode::FastPreview {
                if let Some(preview) = try_extract_container_jpeg_preview(
                    raw_source.buf(),
                    container_orientation,
                    container_icc,
                    options,
                    cancel,
                )? {
                    return Ok(preview);
                }
            }
            Err(rawler_err)
        }
    }
}

fn try_extract_rawler_preview(
    decoder: &dyn rawler::decoders::Decoder,
    raw_source: &RawSource,
    params: &RawDecodeParams,
    orientation: u8,
    container_icc: Option<Vec<u8>>,
    options: &DecodeOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<DecodedImage>, CoreError> {
    let want_small = options.max_long_edge.is_some_and(|edge| edge <= 512);
    let mut best: Option<DynamicImage> = None;

    // Order of attempts depends on target size: for thumbnails, prefer smaller preview/thumbnail
    // streams first to avoid decoding a 24 MP embedded full JPEG when a 1600px preview exists.
    let probe_order: [u8; 3] = if want_small {
        [1, 2, 0] // preview -> thumbnail -> full
    } else {
        [0, 1, 2] // full -> preview -> thumbnail
    };

    for step in probe_order {
        check_cancelled(cancel)?;
        let candidate = match step {
            0 => catch_rawler_panic(true, || decoder.full_image(raw_source, params))
                .ok()
                .flatten(),
            1 => catch_rawler_panic(true, || decoder.preview_image(raw_source, params))
                .ok()
                .flatten(),
            _ => catch_rawler_panic(true, || decoder.thumbnail_image(raw_source, params))
                .ok()
                .flatten(),
        };

        if let Some(img) = candidate {
            let long_edge = img.width().max(img.height());
            let meets_target = match options.max_long_edge {
                Some(edge) => long_edge >= edge,
                None => true,
            };
            if meets_target {
                best = Some(img);
                break;
            }
            let replace = match &best {
                None => true,
                Some(prev) => long_edge > prev.width().max(prev.height()),
            };
            if replace {
                best = Some(img);
            }
        }
    }

    let Some(preview_img) = best else {
        return Ok(None);
    };

    let decoded = dynamic_image_to_decoded(
        preview_img,
        orientation,
        container_icc,
        options,
        true,
        cancel,
    )?;
    Ok(Some(decoded))
}

fn try_extract_container_jpeg_preview(
    raw_bytes: &[u8],
    container_orientation: u8,
    container_icc: Option<Vec<u8>>,
    options: &DecodeOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<DecodedImage>, CoreError> {
    let embedded = find_embedded_jpegs_in_raw(raw_bytes);
    if embedded.is_empty() {
        return Ok(None);
    }

    // Pick the largest embedded JPEG stream (most reliable preview quality).
    let best_slice = embedded
        .into_iter()
        .max_by_key(|slice| slice.len())
        .unwrap();

    let mut sub_opts = *options;
    // Apply container orientation if the embedded JPEG itself lacks an EXIF orientation tag.
    let embedded_orient = read_exif_orientation_from_bytes(best_slice, PhotoFormat::Jpeg);
    sub_opts.apply_exif_orientation = false;

    let mut img = decode_jpeg_bytes(best_slice, &sub_opts, cancel)?;
    let effective_orient = if embedded_orient != 1 {
        embedded_orient
    } else {
        container_orientation
    };
    img.exif_orientation = effective_orient;

    if options.apply_exif_orientation && effective_orient != 1 {
        let bpp = img.pixel_format.bytes_per_pixel();
        let (ow, oh, opix) = orient_buffer(&img.pixels, img.width, img.height, bpp, effective_orient);
        img.width = ow;
        img.height = oh;
        img.pixels = opix;
        if matches!(effective_orient, 5..=8) {
            std::mem::swap(&mut img.original_width, &mut img.original_height);
        }
    }

    if img.icc_profile.is_none() {
        img.icc_profile = container_icc;
    }
    img.used_embedded_preview = true;
    Ok(Some(img))
}

fn develop_raw_to_8bit(
    decoder: &dyn rawler::decoders::Decoder,
    raw_source: &RawSource,
    params: &RawDecodeParams,
    fallback_orientation: u8,
    icc_profile: Option<Vec<u8>>,
    options: &DecodeOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<DecodedImage, CoreError> {
    let rawimage = catch_rawler_panic(true, || decoder.raw_image(raw_source, params, false))?;
    check_cancelled(cancel)?;

    let raw_orient = rawimage.orientation.to_u16() as u8;
    let orientation = if (1..=8).contains(&raw_orient) {
        raw_orient
    } else {
        fallback_orientation
    };

    let develop = RawDevelop::default();
    let intermediate = catch_rawler_panic(true, || develop.develop_intermediate(&rawimage))?;
    check_cancelled(cancel)?;

    let (coded_w, coded_h, pixels) = intermediate_to_8bit(&intermediate, options.pixel_format);
    let bpp = options.pixel_format.bytes_per_pixel();

    let (oriented_w, oriented_h, oriented_pixels) = if options.apply_exif_orientation {
        orient_buffer(&pixels, coded_w, coded_h, bpp, orientation)
    } else {
        (coded_w, coded_h, pixels)
    };

    let original_width = oriented_w;
    let original_height = oriented_h;

    let (final_w, final_h, final_pixels) = match options.max_long_edge {
        Some(max_edge) => match fit_long_edge(oriented_w, oriented_h, max_edge) {
            Some((tw, th)) => {
                let filter = match options.mode {
                    DecodeMode::FastPreview => FilterType::Triangle,
                    DecodeMode::FullQuality => FilterType::CatmullRom,
                };
                let resized = resize_pixels(
                    &oriented_pixels,
                    oriented_w,
                    oriented_h,
                    options.pixel_format,
                    tw,
                    th,
                    filter,
                );
                (tw, th, resized)
            }
            None => (oriented_w, oriented_h, oriented_pixels),
        },
        None => (oriented_w, oriented_h, oriented_pixels),
    };

    Ok(DecodedImage {
        width: final_w,
        height: final_h,
        pixel_format: options.pixel_format,
        pixels: final_pixels,
        original_width,
        original_height,
        exif_orientation: orientation,
        icc_profile,
        used_embedded_preview: false,
    })
}

fn decode_linear_raw_source(raw_source: &RawSource) -> Result<DecodedLinearImage, CoreError> {
    validate_tiff_ifd_acyclic(raw_source.buf())?;
    let container_orientation = read_exif_orientation_from_bytes(raw_source.buf(), PhotoFormat::Raw);
    let icc_profile = extract_icc_profile_from_bytes(raw_source.buf());
    let is_raw_container = sniff_photo_format(raw_source.buf()) == Some(PhotoFormat::Raw);

    let decoder = catch_rawler_panic(is_raw_container, || rawler::get_decoder(raw_source))?;
    let params = RawDecodeParams::default();
    let rawimage =
        catch_rawler_panic(is_raw_container, || decoder.raw_image(raw_source, &params, false))?;

    let raw_orient = rawimage.orientation.to_u16() as u8;
    let orientation = if (1..=8).contains(&raw_orient) {
        raw_orient
    } else {
        container_orientation
    };

    // Full linear development: omits ProcessingStep::SRgb so output remains scene-referred linear RGB.
    let linear_develop = RawDevelop::new_with(&[
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ]);
    let intermediate =
        catch_rawler_panic(is_raw_container, || linear_develop.develop_intermediate(&rawimage))?;

    let (coded_w, coded_h, linear_rgb) = intermediate_to_linear_rgb_f32(&intermediate);
    let (width, height, pixels) = orient_buffer(&linear_rgb, coded_w, coded_h, 3, orientation);

    Ok(DecodedLinearImage {
        width,
        height,
        pixels,
        exif_orientation: orientation,
        icc_profile,
    })
}

fn intermediate_to_8bit(intermediate: &Intermediate, format: PixelFormat) -> (u32, u32, Vec<u8>) {
    let dim = intermediate.dim();
    let w = dim.w as u32;
    let h = dim.h as u32;
    let px_count = dim.w * dim.h;
    let mut out = Vec::with_capacity(px_count * format.bytes_per_pixel());

    match intermediate {
        Intermediate::Monochrome(pix) => {
            for &v in &pix.data {
                let u = f32_to_u8(v);
                out.push(u);
                out.push(u);
                out.push(u);
                if format == PixelFormat::Rgba8 {
                    out.push(255);
                }
            }
        }
        Intermediate::ThreeColor(pix) => {
            for &[r, g, b] in &pix.data {
                out.push(f32_to_u8(r));
                out.push(f32_to_u8(g));
                out.push(f32_to_u8(b));
                if format == PixelFormat::Rgba8 {
                    out.push(255);
                }
            }
        }
        Intermediate::FourColor(pix) => {
            for &[r, g, b, _] in &pix.data {
                out.push(f32_to_u8(r));
                out.push(f32_to_u8(g));
                out.push(f32_to_u8(b));
                if format == PixelFormat::Rgba8 {
                    out.push(255);
                }
            }
        }
    }

    (w, h, out)
}

fn intermediate_to_linear_rgb_f32(intermediate: &Intermediate) -> (u32, u32, Vec<f32>) {
    let dim = intermediate.dim();
    let w = dim.w as u32;
    let h = dim.h as u32;
    let px_count = dim.w * dim.h;
    let mut out = Vec::with_capacity(px_count * 3);

    match intermediate {
        Intermediate::Monochrome(pix) => {
            for &v in &pix.data {
                let c = sanitize_linear(v);
                out.push(c);
                out.push(c);
                out.push(c);
            }
        }
        Intermediate::ThreeColor(pix) => {
            for &[r, g, b] in &pix.data {
                out.push(sanitize_linear(r));
                out.push(sanitize_linear(g));
                out.push(sanitize_linear(b));
            }
        }
        Intermediate::FourColor(pix) => {
            for &[r, g, b, _] in &pix.data {
                out.push(sanitize_linear(r));
                out.push(sanitize_linear(g));
                out.push(sanitize_linear(b));
            }
        }
    }

    (w, h, out)
}

#[inline]
fn f32_to_u8(v: f32) -> u8 {
    if !v.is_finite() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[inline]
fn sanitize_linear(v: f32) -> f32 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        0.0
    }
}

/// Pre-flight guard verifying that any TIFF/DNG/RAW container has an acyclic, bounded IFD graph
/// before handing it to `rawler` (whose TIFF IFD walker does not guard against cyclic `next_ifd`
/// or `SubIFDs` pointers).
fn validate_tiff_ifd_acyclic(bytes: &[u8]) -> Result<(), CoreError> {
    if bytes.len() < 8 {
        return Ok(());
    }
    let is_le = bytes[0] == b'I'
        && bytes[1] == b'I'
        && matches!((bytes[2], bytes[3]), (42, 0) | (0x52, 0x4F) | (0x55, 0x00));
    let is_be = bytes[0] == b'M' && bytes[1] == b'M' && bytes[2] == 0 && bytes[3] == 42;
    if !is_le && !is_be {
        return Ok(());
    }
    let read_u16 = |b: [u8; 2]| {
        if is_le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let read_u32 = |b: [u8; 4]| {
        if is_le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };

    const MAX_IFDS: usize = 256;
    let first_ifd = read_u32([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if first_ifd == 0 {
        return Ok(());
    }
    let mut visited = std::collections::HashSet::with_capacity(16);
    let mut stack = vec![first_ifd];
    while let Some(ifd_off) = stack.pop() {
        if ifd_off == 0 {
            continue;
        }
        if !visited.insert(ifd_off) {
            return Err(CoreError::Decode(
                "corrupt TIFF/RAW container: cyclic IFD pointer".to_string(),
            ));
        }
        if visited.len() > MAX_IFDS {
            return Err(CoreError::Decode(
                "corrupt TIFF/RAW container: excessive IFD chain length".to_string(),
            ));
        }
        let Some(entries_start) = ifd_off.checked_add(2) else {
            continue;
        };
        if entries_start > bytes.len() {
            continue;
        }
        let count = read_u16([bytes[ifd_off], bytes[ifd_off + 1]]) as usize;
        if count > 4096 {
            return Err(CoreError::Decode(
                "corrupt TIFF/RAW container: excessive IFD entry count".to_string(),
            ));
        }
        let Some(entries_end) = count.checked_mul(12).and_then(|n| entries_start.checked_add(n))
        else {
            continue;
        };
        if entries_end > bytes.len() {
            continue;
        }
        for chunk in bytes[entries_start..entries_end].chunks_exact(12) {
            let tag = read_u16([chunk[0], chunk[1]]);
            let field_type = read_u16([chunk[2], chunk[3]]);
            let val_count = read_u32([chunk[4], chunk[5], chunk[6], chunk[7]]) as usize;
            let val_bytes = [chunk[8], chunk[9], chunk[10], chunk[11]];
            if matches!(tag, 0x014A | 0x8769 | 0x8825 | 0xA005)
                && matches!(field_type, 4 | 13)
                && val_count > 0
            {
                if val_count == 1 {
                    let sub = read_u32(val_bytes) as usize;
                    if sub > 0 {
                        stack.push(sub);
                    }
                } else {
                    let list_off = read_u32(val_bytes) as usize;
                    let capped = val_count.min(64);
                    if let Some(end) = list_off.checked_add(capped * 4) {
                        if end <= bytes.len() {
                            for item in bytes[list_off..end].chunks_exact(4) {
                                let sub = read_u32([item[0], item[1], item[2], item[3]]) as usize;
                                if sub > 0 {
                                    stack.push(sub);
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(next_end) = entries_end.checked_add(4) {
            if next_end <= bytes.len() {
                let next_ifd = read_u32([
                    bytes[entries_end],
                    bytes[entries_end + 1],
                    bytes[entries_end + 2],
                    bytes[entries_end + 3],
                ]) as usize;
                if next_ifd > 0 {
                    stack.push(next_ifd);
                }
            }
        }
    }
    Ok(())
}

fn catch_rawler_panic<T>(
    is_raw_container: bool,
    f: impl FnOnce() -> rawler::Result<T>,
) -> Result<T, CoreError> {
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(rawler::RawlerError::Unsupported {
            what,
            model,
            make,
            mode,
        })) => {
            if is_raw_container || !make.is_empty() || !model.is_empty() {
                Err(CoreError::UnsupportedRaw(format!(
                    "{what} (make: '{make}', model: '{model}', mode: '{mode}')"
                )))
            } else {
                Err(CoreError::Decode(format!("RAW decode failed: {what}")))
            }
        }
        Ok(Err(err)) => Err(CoreError::Decode(format!("RAW decode failed: {err}"))),
        Err(_) => Err(CoreError::Decode(
            "RAW decoder encountered malformed input".to_string(),
        )),
    }
}

// -----------------------------------------------------------------------------
// Generic Raster Fallback (PNG/TIFF overlays & DynamicImage conversion)
// -----------------------------------------------------------------------------

fn decode_generic_raster_bytes(
    bytes: &[u8],
    options: &DecodeOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<DecodedImage, CoreError> {
    check_cancelled(cancel)?;
    validate_tiff_ifd_acyclic(bytes)?;
    let dyn_img = panic::catch_unwind(AssertUnwindSafe(|| -> Result<DynamicImage, CoreError> {
        let mut reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|err| CoreError::Decode(format!("unable to inspect image format: {err}")))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        reader
            .decode()
            .map_err(|err| CoreError::Decode(format!("image decode failed: {err}")))
    }))
    .map_err(|_| CoreError::Decode("image decoder encountered malformed data".to_string()))??;
    let icc_profile = extract_icc_profile_from_bytes(bytes);
    dynamic_image_to_decoded(dyn_img, 1, icc_profile, options, false, cancel)
}

fn dynamic_image_to_decoded(
    dyn_img: DynamicImage,
    orientation: u8,
    icc_profile: Option<Vec<u8>>,
    options: &DecodeOptions,
    used_embedded_preview: bool,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<DecodedImage, CoreError> {
    check_cancelled(cancel)?;
    let (coded_w, coded_h, pixels) = match options.pixel_format {
        PixelFormat::Rgb8 => {
            let rgb = dyn_img.to_rgb8();
            (rgb.width(), rgb.height(), rgb.into_raw())
        }
        PixelFormat::Rgba8 => {
            let rgba = dyn_img.to_rgba8();
            (rgba.width(), rgba.height(), rgba.into_raw())
        }
    };

    let bpp = options.pixel_format.bytes_per_pixel();
    let (oriented_w, oriented_h, oriented_pixels) = if options.apply_exif_orientation {
        orient_buffer(&pixels, coded_w, coded_h, bpp, orientation)
    } else {
        (coded_w, coded_h, pixels)
    };

    let original_width = oriented_w;
    let original_height = oriented_h;

    check_cancelled(cancel)?;

    let (final_w, final_h, final_pixels) = match options.max_long_edge {
        Some(max_edge) => match fit_long_edge(oriented_w, oriented_h, max_edge) {
            Some((tw, th)) => {
                let filter = match options.mode {
                    DecodeMode::FastPreview => FilterType::Triangle,
                    DecodeMode::FullQuality => FilterType::CatmullRom,
                };
                let resized = resize_pixels(
                    &oriented_pixels,
                    oriented_w,
                    oriented_h,
                    options.pixel_format,
                    tw,
                    th,
                    filter,
                );
                (tw, th, resized)
            }
            None => (oriented_w, oriented_h, oriented_pixels),
        },
        None => (oriented_w, oriented_h, oriented_pixels),
    };

    Ok(DecodedImage {
        width: final_w,
        height: final_h,
        pixel_format: options.pixel_format,
        pixels: final_pixels,
        original_width,
        original_height,
        exif_orientation: orientation,
        icc_profile,
        used_embedded_preview,
    })
}

// -----------------------------------------------------------------------------
// Orientation, Pixel Format Conversion & Resizing Utilities
// -----------------------------------------------------------------------------

#[inline]
pub fn oriented_dimensions(
    width: u32,
    height: u32,
    orientation: u8,
    apply_orientation: bool,
) -> (u32, u32) {
    if apply_orientation && matches!(orientation, 5..=8) {
        (height, width)
    } else {
        (width, height)
    }
}

/// Applies EXIF orientation transform (`1..=8`) to an interleaved pixel buffer.
pub fn orient_buffer<T: Copy>(
    src: &[T],
    width: u32,
    height: u32,
    channels: usize,
    orientation: u8,
) -> (u32, u32, Vec<T>) {
    let w = width as usize;
    let h = height as usize;
    let required = w.saturating_mul(h).saturating_mul(channels);
    if w == 0
        || h == 0
        || channels == 0
        || src.len() < required
        || orientation == 1
        || !(1..=8).contains(&orientation)
    {
        return (width, height, src.to_vec());
    }

    let (dst_w, dst_h) = if matches!(orientation, 5..=8) {
        (h, w)
    } else {
        (w, h)
    };

    let mut dst = vec![src[0]; dst_w * dst_h * channels];

    for y in 0..h {
        let src_row_base = y * w;
        for x in 0..w {
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),         // Flip horizontal
                3 => (w - 1 - x, h - 1 - y), // Rotate 180
                4 => (x, h - 1 - y),         // Flip vertical
                5 => (y, x),                 // Transpose
                6 => (h - 1 - y, x),         // Rotate 90 CW
                7 => (h - 1 - y, w - 1 - x), // Transverse
                8 => (y, w - 1 - x),         // Rotate 270 CW (90 CCW)
                _ => (x, y),
            };
            let src_idx = (src_row_base + x) * channels;
            let dst_idx = (dy * dst_w + dx) * channels;
            dst[dst_idx..dst_idx + channels].copy_from_slice(&src[src_idx..src_idx + channels]);
        }
    }

    (dst_w as u32, dst_h as u32, dst)
}

/// Computes resized `(width, height)` fitting within `max_long_edge`, preserving aspect ratio.
/// Returns `None` if `max_long_edge == 0` or the image already fits (never upscales).
pub fn fit_long_edge(width: u32, height: u32, max_long_edge: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || max_long_edge == 0 {
        return None;
    }
    let long_edge = width.max(height);
    if long_edge <= max_long_edge {
        return None;
    }
    let scale = max_long_edge as f64 / long_edge as f64;
    let new_w = ((width as f64 * scale).round() as u32).max(1);
    let new_h = ((height as f64 * scale).round() as u32).max(1);
    Some((new_w, new_h))
}

fn convert_pixel_format(src: &[u8], from: PixelFormat, to: PixelFormat) -> Vec<u8> {
    if from == to {
        return src.to_vec();
    }
    match (from, to) {
        (PixelFormat::Rgb8, PixelFormat::Rgba8) => {
            let px_count = src.len() / 3;
            let mut out = Vec::with_capacity(px_count * 4);
            for chunk in src.chunks_exact(3) {
                out.push(chunk[0]);
                out.push(chunk[1]);
                out.push(chunk[2]);
                out.push(255);
            }
            out
        }
        (PixelFormat::Rgba8, PixelFormat::Rgb8) => {
            let px_count = src.len() / 4;
            let mut out = Vec::with_capacity(px_count * 3);
            for chunk in src.chunks_exact(4) {
                out.push(chunk[0]);
                out.push(chunk[1]);
                out.push(chunk[2]);
            }
            out
        }
        _ => src.to_vec(),
    }
}

fn resize_pixels(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    format: PixelFormat,
    dst_w: u32,
    dst_h: u32,
    filter: FilterType,
) -> Vec<u8> {
    match format {
        PixelFormat::Rgb8 => {
            let img = ImageBuffer::<Rgb<u8>, _>::from_raw(src_w, src_h, src.to_vec())
                .expect("validated RGB8 dimensions");
            imageops::resize(&img, dst_w, dst_h, filter).into_raw()
        }
        PixelFormat::Rgba8 => {
            let img = ImageBuffer::<Rgba<u8>, _>::from_raw(src_w, src_h, src.to_vec())
                .expect("validated RGBA8 dimensions");
            imageops::resize(&img, dst_w, dst_h, filter).into_raw()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orient_buffer_handles_all_8_exif_orientations_accurately() {
        // 4x2 asymmetric RGB image with distinct colors in all 4 corners:
        // (0,0)=R, (3,0)=G, (0,1)=B, (3,1)=Y
        let w = 4u32;
        let h = 2u32;
        let mut canonical = vec![0u8; (w * h * 3) as usize];
        let set = |buf: &mut [u8], x: u32, y: u32, c: [u8; 3]| {
            let idx = ((y * w + x) * 3) as usize;
            buf[idx..idx + 3].copy_from_slice(&c);
        };
        set(&mut canonical, 0, 0, [255, 0, 0]);
        set(&mut canonical, 3, 0, [0, 255, 0]);
        set(&mut canonical, 0, 1, [0, 0, 255]);
        set(&mut canonical, 3, 1, [255, 255, 0]);

        // Inverse of each EXIF orientation `o` to construct the stored sensor-space image:
        // 1<->1, 2<->2, 3<->3, 4<->4, 5<->5, 6<->8, 7<->7, 8<->6
        let inverse = |o: u8| match o {
            6 => 8,
            8 => 6,
            other => other,
        };

        for orient in 1..=8u8 {
            let (sw, sh, stored) = orient_buffer(&canonical, w, h, 3, inverse(orient));
            let (ow, oh, restored) = orient_buffer(&stored, sw, sh, 3, orient);
            assert_eq!((ow, oh), (w, h), "orientation {orient} dimension mismatch");
            assert_eq!(restored, canonical, "orientation {orient} pixel mismatch");
        }
    }

    #[test]
    fn fit_long_edge_preserves_aspect_and_never_upscales() {
        assert_eq!(fit_long_edge(4000, 3000, 2048), Some((2048, 1536)));
        assert_eq!(fit_long_edge(3000, 4000, 320), Some((240, 320)));
        assert_eq!(fit_long_edge(320, 200, 320), None);
        assert_eq!(fit_long_edge(200, 100, 320), None);
    }
}
