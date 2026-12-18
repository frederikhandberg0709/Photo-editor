//! Newsroom JPEG export: authoritative render → resize → JPEG encode → EXIF/XMP/IPTC/ICC
//! embedding → atomic, collision-safe write. See `crates/photo-core/EXPORT_METADATA.md`.

pub mod engine;
pub mod exif;
pub mod iptc;
pub mod jpeg;
pub mod xmp;

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, ImageEncoder, Rgb};
use serde::{Deserialize, Serialize};

use crate::controller::render_source_photo_file_cancellable;
use crate::decoder::PixelFormat;
use crate::edit::PhotoEditGraph;
use crate::error::CoreError;
use crate::metadata::{read_capture_exif_from_file, CaptureExif};
use crate::model::{ExportCollisionPolicy, ExportPreset, IptcMetadata, PhotoFormat};
use crate::render::{RenderOptions, RenderedImage};

pub use engine::{
    ExportEngine, ExportEvent, ExportEventKind, ExportItemResult, ExportItemStatus,
    ExportJobSummary,
};
pub use jpeg::{read_jpeg_metadata, EmbeddedJpegMetadata, JpegSegment};

/// File extension of exported JPEGs.
pub const EXPORT_FILE_EXTENSION: &str = "jpg";
/// Suffix of in-progress temporary files (always removed on failure or cancellation).
pub const EXPORT_PARTIAL_SUFFIX: &str = ".partial";
const MAX_UNIQUE_NAME_ATTEMPTS: u32 = 10_000;

/// Everything needed to export one catalog photo without touching `AppController`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportSource {
    pub photo_id: String,
    /// Original file name (the exported name is `<stem>.jpg`).
    pub file_name: String,
    pub source_path: PathBuf,
    pub format: PhotoFormat,
    pub edit_graph: PhotoEditGraph,
    pub project_dir: Option<PathBuf>,
    pub metadata: IptcMetadata,
}

/// Destination and behaviour shared by every photo in an export.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportSettings {
    pub preset: ExportPreset,
    pub destination_dir: PathBuf,
    pub collision_policy: ExportCollisionPolicy,
    /// Files that are never replaced, even with [`ExportCollisionPolicy::Overwrite`]
    /// (the controller passes every catalog source photo).
    pub protected_paths: Vec<PathBuf>,
    /// Photos exported concurrently in a batch (`0` = automatic, `min(2, cores)`).
    pub max_parallel: u32,
}

/// A successfully written export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedFile {
    pub photo_id: String,
    pub output_path: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    /// `true` when the preferred name was taken and a `-N` suffix was used.
    pub renamed_for_collision: bool,
    /// `true` when an existing file was atomically replaced (`Overwrite`).
    pub replaced_existing: bool,
}

/// Result of exporting one photo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportOutcome {
    Written(ExportedFile),
    /// [`ExportCollisionPolicy::Skip`] found an existing file at `existing_path`.
    Skipped {
        existing_path: String,
    },
}

/// A fully encoded export (JPEG bytes with metadata embedded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedExport {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The `Software` / `xmp:CreatorTool` string written into exports.
pub fn export_software_name() -> String {
    format!("Photo Editor (photo-core {})", crate::core_version())
}

/// Exported file stem derived from the source file name (path separators, control characters
/// and leading dots are neutralized). Falls back to `photo_id` when nothing usable remains.
pub fn export_file_stem(file_name: &str, photo_id: &str) -> String {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let cleaned: String = stem
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim().to_string();
    if cleaned.is_empty() {
        let fallback: String = photo_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        if fallback.is_empty() {
            "photo".to_string()
        } else {
            fallback
        }
    } else {
        // Keep names comfortably under common 255-byte file name limits.
        let mut out = String::new();
        for c in cleaned.chars() {
            if out.len() + c.len_utf8() > 180 {
                break;
            }
            out.push(c);
        }
        out
    }
}

fn check_cancelled(cancel: Option<&Arc<AtomicBool>>) -> Result<(), CoreError> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// Renders `source` for `preset`: authoritative edits, downscale to the preset long edge (never
/// upscaling unless `allow_upscale`), 8-bit RGB.
pub fn render_for_export(
    source: &ExportSource,
    preset: &ExportPreset,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<RenderedImage, CoreError> {
    let max = (preset.max_long_edge_px > 0).then_some(preset.max_long_edge_px);
    let options = RenderOptions::full_resolution_export(max);
    let mut rendered = render_source_photo_file_cancellable(
        &source.source_path,
        source.format,
        &source.edit_graph,
        source.project_dir.clone(),
        &options,
        cancel,
    )?;
    check_cancelled(cancel)?;
    if let (true, Some(target)) = (preset.allow_upscale, max) {
        let long = rendered.width.max(rendered.height);
        if long > 0 && long < target {
            rendered = upscale_to_long_edge(rendered, target)?;
        }
    }
    Ok(rendered)
}

fn upscale_to_long_edge(img: RenderedImage, target: u32) -> Result<RenderedImage, CoreError> {
    let scale = target as f64 / img.width.max(img.height) as f64;
    let w = ((img.width as f64 * scale).round() as u32).max(1);
    let h = ((img.height as f64 * scale).round() as u32).max(1);
    let rgb = to_rgb8(&img);
    let buf = ImageBuffer::<Rgb<u8>, _>::from_raw(img.width, img.height, rgb)
        .ok_or_else(|| CoreError::InvalidArgument("rendered buffer size mismatch".to_string()))?;
    let resized = image::imageops::resize(&buf, w, h, image::imageops::FilterType::Lanczos3);
    Ok(RenderedImage {
        width: w,
        height: h,
        pixel_format: PixelFormat::Rgb8,
        pixels: resized.into_raw(),
        icc_profile: img.icc_profile,
        applied_overlay_count: img.applied_overlay_count,
    })
}

fn to_rgb8(img: &RenderedImage) -> Vec<u8> {
    match img.pixel_format {
        PixelFormat::Rgb8 => img.pixels.clone(),
        PixelFormat::Rgba8 => img
            .pixels
            .chunks_exact(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
    }
}

/// Encodes `rendered` at `quality` and embeds EXIF (Orientation = 1), XMP, IPTC IIM and ICC.
pub fn encode_export_jpeg(
    rendered: &RenderedImage,
    preset: &ExportPreset,
    metadata: &IptcMetadata,
    capture: Option<&CaptureExif>,
) -> Result<EncodedExport, CoreError> {
    let mut base = Vec::with_capacity(rendered.pixels.len() / 6);
    let encoder = JpegEncoder::new_with_quality(&mut base, preset.jpeg_quality.clamp(1, 100));
    let encode_result = match rendered.pixel_format {
        PixelFormat::Rgb8 => encoder.write_image(
            &rendered.pixels,
            rendered.width,
            rendered.height,
            image::ExtendedColorType::Rgb8,
        ),
        PixelFormat::Rgba8 => encoder.write_image(
            &to_rgb8(rendered),
            rendered.width,
            rendered.height,
            image::ExtendedColorType::Rgb8,
        ),
    };
    encode_result.map_err(|err| CoreError::Decode(format!("JPEG encode failed: {err}")))?;

    let software = export_software_name();
    let mut segments = Vec::new();
    if preset.preserve_camera_exif {
        let empty = CaptureExif::default();
        segments.push(JpegSegment::new(
            0xE1,
            exif::build_exif_app1_payload(
                capture.unwrap_or(&empty),
                rendered.width,
                rendered.height,
                &software,
            ),
        ));
    }
    let metadata = metadata.clone().normalized()?;
    if preset.embed_iptc && !metadata.is_empty() {
        let date_source = capture.and_then(|c| {
            c.date_time_original
                .as_deref()
                .or(c.date_time_digitized.as_deref())
                .map(|dt| (dt, c.offset_time_original.as_deref()))
        });
        let xmp_date = date_source.and_then(|(dt, off)| xmp::xmp_date_from_exif(dt, off));
        let iim_date = date_source.and_then(|(dt, off)| iptc::iim_date_from_exif(dt, off));
        let packet = xmp::build_xmp_packet(&metadata, xmp_date.as_deref(), &software)?;
        let mut xmp_payload = xmp::XMP_APP1_HEADER.to_vec();
        xmp_payload.extend_from_slice(packet.as_bytes());
        segments.push(JpegSegment::new(0xE1, xmp_payload));
        let iim = iptc::encode_iim(&metadata, iim_date.as_ref())?;
        segments.push(JpegSegment::new(0xED, iptc::build_app13_payload(&iim)));
    }
    if let Some(icc) = rendered.icc_profile.as_deref() {
        segments.extend(jpeg::icc_profile_segments(icc));
    }
    // Keep APPn order conventional: APP1 (EXIF, XMP), APP2 (ICC), APP13 (IPTC).
    segments.sort_by_key(|s| s.marker);

    Ok(EncodedExport {
        jpeg: jpeg::splice_metadata_segments(&base, &segments)?,
        width: rendered.width,
        height: rendered.height,
    })
}

/// Renders and encodes `source` in memory (no file I/O besides reading the source).
pub fn build_export_jpeg(
    source: &ExportSource,
    preset: &ExportPreset,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<EncodedExport, CoreError> {
    let preset = preset.clone().validated()?;
    check_cancelled(cancel)?;
    let capture = if preset.preserve_camera_exif || preset.embed_iptc {
        read_capture_exif_from_file(&source.source_path).ok()
    } else {
        None
    };
    let rendered = render_for_export(source, &preset, cancel)?;
    check_cancelled(cancel)?;
    encode_export_jpeg(&rendered, &preset, &source.metadata, capture.as_ref())
}

/// Set of files that must never be replaced, compared by file identity so differing path
/// spellings (symlinks, `..`, case-insensitive volumes) cannot bypass it.
#[derive(Debug, Default, Clone)]
pub struct ProtectedPaths {
    identities: HashSet<FileIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum FileIdentity {
    #[cfg(unix)]
    Inode(u64, u64),
    #[cfg_attr(unix, allow(dead_code))]
    Path(PathBuf),
}

fn file_identity(path: &Path) -> Option<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path)
            .ok()
            .map(|m| FileIdentity::Inode(m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        std::fs::canonicalize(path)
            .ok()
            .map(|p| FileIdentity::Path(PathBuf::from(p.to_string_lossy().to_lowercase())))
    }
}

impl ProtectedPaths {
    pub fn new(paths: &[PathBuf]) -> Self {
        Self {
            identities: paths.iter().filter_map(|p| file_identity(p)).collect(),
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        !self.identities.is_empty()
            && file_identity(path).is_some_and(|id| self.identities.contains(&id))
    }
}

/// Removes the temporary file on drop unless the write was committed.
struct PartialFileGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for PartialFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn candidate_name(stem: &str, n: u32) -> String {
    if n <= 1 {
        format!("{stem}.{EXPORT_FILE_EXTENSION}")
    } else {
        format!("{stem}-{n}.{EXPORT_FILE_EXTENSION}")
    }
}

/// Publishes `tmp` at `target` only if `target` does not exist yet (no clobbering).
fn publish_no_clobber(tmp: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(tmp, target) {
        Ok(()) => {
            let _ = std::fs::remove_file(tmp);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(err),
        Err(_) => {
            // Filesystems without hard links (FAT/exFAT, some file providers): best effort.
            if std::fs::symlink_metadata(target).is_ok() {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
            std::fs::rename(tmp, target)
        }
    }
}

/// Outcome of [`write_export_atomically`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtomicWriteOutcome {
    Written {
        path: PathBuf,
        renamed_for_collision: bool,
        replaced_existing: bool,
    },
    Skipped {
        existing_path: PathBuf,
    },
}

/// Writes `bytes` into `dir` as `<stem>.jpg` via a hidden `.partial` temp file + `fsync` +
/// atomic publish, honoring `policy`. The temp file is removed on any error or cancellation.
pub fn write_export_atomically(
    dir: &Path,
    stem: &str,
    bytes: &[u8],
    policy: ExportCollisionPolicy,
    protected: &ProtectedPaths,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<AtomicWriteOutcome, CoreError> {
    std::fs::create_dir_all(dir)?;
    let preferred = dir.join(candidate_name(stem, 1));
    if policy == ExportCollisionPolicy::Skip && std::fs::symlink_metadata(&preferred).is_ok() {
        return Ok(AtomicWriteOutcome::Skipped {
            existing_path: preferred,
        });
    }

    let tmp_path = dir.join(format!(
        ".{stem}.{}{EXPORT_PARTIAL_SUFFIX}",
        uuid::Uuid::new_v4().simple()
    ));
    let mut guard = PartialFileGuard {
        path: tmp_path.clone(),
        armed: true,
    };
    {
        let mut file: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        check_cancelled(cancel)?;
        file.sync_all()?;
    }
    check_cancelled(cancel)?;

    let mut start_n = 1;
    match policy {
        ExportCollisionPolicy::Overwrite if !protected.contains(&preferred) => {
            let existed = std::fs::symlink_metadata(&preferred).is_ok();
            std::fs::rename(&tmp_path, &preferred)?;
            guard.armed = false;
            return Ok(AtomicWriteOutcome::Written {
                path: preferred,
                renamed_for_collision: false,
                replaced_existing: existed,
            });
        }
        // A protected source photo occupies the preferred name: fall through to uniquify.
        ExportCollisionPolicy::Overwrite => start_n = 2,
        ExportCollisionPolicy::Skip => {
            return match publish_no_clobber(&tmp_path, &preferred) {
                Ok(()) => {
                    guard.armed = false;
                    Ok(AtomicWriteOutcome::Written {
                        path: preferred,
                        renamed_for_collision: false,
                        replaced_existing: false,
                    })
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    Ok(AtomicWriteOutcome::Skipped {
                        existing_path: preferred,
                    })
                }
                Err(err) => Err(err.into()),
            };
        }
        ExportCollisionPolicy::Uniquify => {}
    }

    for n in start_n..=MAX_UNIQUE_NAME_ATTEMPTS {
        let candidate = dir.join(candidate_name(stem, n));
        match publish_no_clobber(&tmp_path, &candidate) {
            Ok(()) => {
                guard.armed = false;
                return Ok(AtomicWriteOutcome::Written {
                    path: candidate,
                    renamed_for_collision: n > 1,
                    replaced_existing: false,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Err(CoreError::InvalidArgument(format!(
        "could not find a free file name for '{stem}' in {}",
        dir.display()
    )))
}

/// Exports one photo to `settings.destination_dir` (render, encode, embed metadata, atomic write).
pub fn export_photo_jpeg(
    source: &ExportSource,
    settings: &ExportSettings,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ExportOutcome, CoreError> {
    let protected = ProtectedPaths::new(&settings.protected_paths);
    export_photo_with_protected(source, settings, &protected, cancel)
}

pub(crate) fn export_photo_with_protected(
    source: &ExportSource,
    settings: &ExportSettings,
    protected: &ProtectedPaths,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ExportOutcome, CoreError> {
    check_cancelled(cancel)?;
    let stem = export_file_stem(&source.file_name, &source.photo_id);
    // Skip early (before the expensive render) when the destination already exists.
    if settings.collision_policy == ExportCollisionPolicy::Skip {
        let preferred = settings.destination_dir.join(candidate_name(&stem, 1));
        if std::fs::symlink_metadata(&preferred).is_ok() {
            return Ok(ExportOutcome::Skipped {
                existing_path: preferred.to_string_lossy().into_owned(),
            });
        }
    }
    if !source.source_path.is_file() {
        return Err(CoreError::NotFound(format!(
            "source photo is missing: {}",
            source.source_path.display()
        )));
    }

    let encoded = build_export_jpeg(source, &settings.preset, cancel)?;
    let outcome = write_export_atomically(
        &settings.destination_dir,
        &stem,
        &encoded.jpeg,
        settings.collision_policy,
        protected,
        cancel,
    )?;
    Ok(match outcome {
        AtomicWriteOutcome::Written {
            path,
            renamed_for_collision,
            replaced_existing,
        } => ExportOutcome::Written(ExportedFile {
            photo_id: source.photo_id.clone(),
            file_name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            output_path: path.to_string_lossy().into_owned(),
            width: encoded.width,
            height: encoded.height,
            byte_len: encoded.jpeg.len() as u64,
            renamed_for_collision,
            replaced_existing,
        }),
        AtomicWriteOutcome::Skipped { existing_path } => ExportOutcome::Skipped {
            existing_path: existing_path.to_string_lossy().into_owned(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn stems_are_sanitized() {
        assert_eq!(export_file_stem("IMG_0001.CR3", "p"), "IMG_0001");
        assert_eq!(export_file_stem("../../etc/passwd", "p"), "passwd");
        assert_eq!(export_file_stem("a:b*c?.jpg", "p"), "a_b_c_");
        assert_eq!(export_file_stem(".hidden.jpg", "p"), "hidden");
        assert_eq!(export_file_stem("...", "abc-123"), "abc-123");
        assert_eq!(export_file_stem("Ærø Ø.jpeg", "p"), "Ærø Ø");
    }

    #[test]
    fn collision_policies_never_clobber_unexpectedly() {
        let dir = temp_dir("photo-export-atomic");
        let none = ProtectedPaths::default();
        let w =
            |policy| write_export_atomically(&dir, "shot", b"new", policy, &none, None).unwrap();

        assert!(matches!(
            w(ExportCollisionPolicy::Uniquify),
            AtomicWriteOutcome::Written {
                renamed_for_collision: false,
                ..
            }
        ));
        assert!(matches!(
            w(ExportCollisionPolicy::Uniquify),
            AtomicWriteOutcome::Written {
                renamed_for_collision: true,
                ..
            }
        ));
        assert!(matches!(
            w(ExportCollisionPolicy::Skip),
            AtomicWriteOutcome::Skipped { .. }
        ));
        assert!(matches!(
            w(ExportCollisionPolicy::Overwrite),
            AtomicWriteOutcome::Written {
                replaced_existing: true,
                ..
            }
        ));
        assert_eq!(entries(&dir), vec!["shot-2.jpg", "shot.jpg"]);

        // A protected original is never overwritten, even with `Overwrite`.
        std::fs::write(dir.join("orig.jpg"), b"ORIGINAL").unwrap();
        let protected = ProtectedPaths::new(&[dir.join(".").join("orig.jpg")]);
        let out = write_export_atomically(
            &dir,
            "orig",
            b"x",
            ExportCollisionPolicy::Overwrite,
            &protected,
            None,
        )
        .unwrap();
        assert_eq!(
            out,
            AtomicWriteOutcome::Written {
                path: dir.join("orig-2.jpg"),
                renamed_for_collision: true,
                replaced_existing: false
            }
        );
        assert_eq!(std::fs::read(dir.join("orig.jpg")).unwrap(), b"ORIGINAL");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancellation_removes_partial_file() {
        let dir = temp_dir("photo-export-cancel");
        let cancel = Arc::new(AtomicBool::new(true));
        let err = write_export_atomically(
            &dir,
            "shot",
            &vec![1u8; 1 << 20],
            ExportCollisionPolicy::Uniquify,
            &ProtectedPaths::default(),
            Some(&cancel),
        )
        .unwrap_err();
        assert!(matches!(err, CoreError::Cancelled));
        assert!(
            entries(&dir).is_empty(),
            "no partial or final file may remain"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
