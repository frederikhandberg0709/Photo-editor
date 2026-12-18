//! Atomic portable project package writer (`.photoproject` directory and `.photoproject.zip`).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::CoreError;
use crate::model::{LayerKind, ProjectManifest};
use crate::package::safety::{
    is_descendant_path, sanitize_bundle_filename, strip_hash_prefix, validate_bundle_project_id,
};
use crate::package::{
    PackageExportInputs, PackageExportOptions, PackageExportReport, PackageFileIntegrity,
    PackageFormat, PortableProjectManifest, SourceStagingMode, PACKAGE_FORMAT_VERSION,
    PACKAGE_MANIFEST_FILE,
};
use crate::render::FileOverlayAssetProvider;
use crate::store::atomic_write_json;
use crate::{core_version, PROJECT_SCHEMA_VERSION};

const STREAM_BUF_SIZE: usize = 64 * 1024;
const ZIP64_THRESHOLD_BYTES: u64 = 0xFFFF_FFFF;

struct PlannedFile {
    disk_path: PathBuf,
    relative_path: String,
    sha256: String,
    size_bytes: u64,
}

/// Removes a temporary file or directory on drop unless explicitly disarmed.
pub(crate) struct TempPathGuard {
    path: PathBuf,
    is_dir: bool,
    active: bool,
}

impl TempPathGuard {
    pub fn file(path: PathBuf) -> Self {
        Self {
            path,
            is_dir: false,
            active: true,
        }
    }

    pub fn dir(path: PathBuf) -> Self {
        Self {
            path,
            is_dir: true,
            active: true,
        }
    }

    pub fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if self.is_dir {
            let _ = std::fs::remove_dir_all(&self.path);
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn check_cancelled(cancel: Option<&Arc<AtomicBool>>) -> Result<(), CoreError> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// Packages `inputs` into a self-contained `.photoproject` directory or `.photoproject.zip` archive.
///
/// Runs completely outside any controller locks and never modifies any original source photo or
/// overlay asset.
pub fn write_project_package(
    inputs: &PackageExportInputs,
    destination: &Path,
    options: &PackageExportOptions,
) -> Result<PackageExportReport, CoreError> {
    write_project_package_cancellable(inputs, destination, options, None)
}

/// Cancellable variant of [`write_project_package`]. On cancellation, all `.partial` staging
/// artifacts are removed automatically before returning [`CoreError::Cancelled`].
pub fn write_project_package_cancellable(
    inputs: &PackageExportInputs,
    destination: &Path,
    options: &PackageExportOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<PackageExportReport, CoreError> {
    check_cancelled(cancel)?;
    if destination.as_os_str().is_empty() {
        return Err(CoreError::InvalidArgument(
            "package destination path cannot be empty".to_string(),
        ));
    }
    validate_bundle_project_id(&inputs.manifest.id)?;

    if let Some(ref project_dir) = inputs.project_dir {
        if is_descendant_path(destination, project_dir) {
            return Err(CoreError::InvalidArgument(format!(
                "package destination '{}' cannot be inside the project directory '{}'",
                destination.display(),
                project_dir.display()
            )));
        }
    }

    let dest_exists = std::fs::symlink_metadata(destination).is_ok();
    if dest_exists && !options.overwrite_existing {
        return Err(CoreError::InvalidArgument(format!(
            "package destination already exists: {}",
            destination.display()
        )));
    }

    let parent = destination.parent().ok_or_else(|| {
        CoreError::InvalidArgument(format!(
            "invalid package destination path: {}",
            destination.display()
        ))
    })?;
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)?;
    }

    let mut portable_project: ProjectManifest = inputs.manifest.clone();
    portable_project.schema_version = PROJECT_SCHEMA_VERSION;
    portable_project.export_preset_overrides = inputs.export_preset_overrides.clone();

    let mut planned_sources: Vec<PlannedFile> = Vec::with_capacity(portable_project.photos.len());
    let mut source_integrity: Vec<PackageFileIntegrity> =
        Vec::with_capacity(portable_project.photos.len());
    let mut used_source_paths: HashSet<String> = HashSet::new();
    let mut missing_source_photo_ids: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for photo in &mut portable_project.photos {
        let original_path = PathBuf::from(&photo.source_path);
        let safe_id = sanitize_bundle_filename(&photo.id, "photo");
        let safe_name = sanitize_bundle_filename(&photo.file_name, "photo");
        let mut bundle_rel = format!("sources/{safe_id}_{safe_name}");
        let mut suffix = 2u32;
        while !used_source_paths.insert(bundle_rel.clone()) {
            bundle_rel = format!("sources/{safe_id}_{suffix}_{safe_name}");
            suffix += 1;
        }

        if !original_path.is_file() {
            if !options.allow_missing_sources {
                return Err(CoreError::IntegrityError(format!(
                    "missing source photo '{}' ({}) at {}",
                    photo.file_name,
                    photo.id,
                    original_path.display()
                )));
            }
            photo.source_path = bundle_rel;
            photo.is_managed_copy = false;
            photo.is_missing = true;
            missing_source_photo_ids.push(photo.id.clone());
            warnings.push(format!(
                "omitted missing source photo '{}' ({})",
                photo.file_name, photo.id
            ));
            continue;
        }

        let (actual_sha256, actual_size) = hash_file_streaming(&original_path)?;
        if !photo.content_hash.is_empty()
            && photo.content_hash.to_ascii_lowercase() != actual_sha256
        {
            if options.strict_source_integrity {
                return Err(CoreError::IntegrityError(format!(
                    "source photo '{}' ({}) changed on disk: expected SHA-256 {}, found {}",
                    photo.file_name, photo.id, photo.content_hash, actual_sha256
                )));
            }
            warnings.push(format!(
                "source photo '{}' ({}) hash updated from {} to {}",
                photo.file_name, photo.id, photo.content_hash, actual_sha256
            ));
        }
        photo.content_hash = actual_sha256.clone();
        photo.file_size_bytes = actual_size;

        photo.source_path = bundle_rel.clone();
        photo.is_managed_copy = true;
        photo.is_missing = false;

        source_integrity.push(PackageFileIntegrity {
            relative_path: bundle_rel.clone(),
            sha256: actual_sha256.clone(),
            size_bytes: actual_size,
        });
        planned_sources.push(PlannedFile {
            disk_path: original_path,
            relative_path: bundle_rel,
            sha256: actual_sha256,
            size_bytes: actual_size,
        });
    }

    // Collect and deduplicate placed-image overlay assets by full SHA-256 content hash.
    // Iterate in catalog photo order and prefer already-managed `assets/...` paths when choosing
    // the canonical filename for a content hash so asset paths remain stable across re-exports.
    let asset_provider = FileOverlayAssetProvider::new(inputs.project_dir.clone());
    let mut planned_assets: Vec<PlannedFile> = Vec::new();
    let mut asset_integrity: Vec<PackageFileIntegrity> = Vec::new();
    let mut asset_rel_by_hash: HashMap<String, String> = HashMap::new();
    let mut used_asset_paths: HashSet<String> = HashSet::new();
    let mut deduplicated_asset_references: u32 = 0;

    let photo_order: Vec<String> = portable_project
        .photos
        .iter()
        .map(|p| p.id.clone())
        .collect();

    // First pass: register every unique asset hash, visiting managed `assets/...` paths before
    // external paths so managed names always win deterministically.
    let mut asset_refs: Vec<(String, usize, String, bool)> = Vec::new();
    for photo_id in &photo_order {
        if let Some(graph) = portable_project.photo_edits.get(photo_id) {
            for (layer_idx, layer) in graph.layers.iter().enumerate() {
                if let LayerKind::PlacedImage(ref placed) = layer.kind {
                    let is_managed = placed.asset_path.starts_with("assets/");
                    asset_refs.push((
                        photo_id.clone(),
                        layer_idx,
                        placed.asset_path.clone(),
                        is_managed,
                    ));
                }
            }
        }
    }

    // Sort managed references first while preserving catalog/layer order within each group.
    asset_refs.sort_by_key(|(_, _, _, is_managed)| !*is_managed);

    let mut rewritten_paths: HashMap<(String, usize), String> =
        HashMap::with_capacity(asset_refs.len());

    for (photo_id, layer_idx, orig_asset_path, _) in asset_refs {
        let resolved = asset_provider.resolve_path(&orig_asset_path)?;
        if !resolved.is_file() {
            return Err(CoreError::IntegrityError(format!(
                "missing overlay asset '{}' referenced by photo '{}' at {}",
                orig_asset_path,
                photo_id,
                resolved.display()
            )));
        }

        let (asset_sha256, asset_size) = hash_file_streaming(&resolved)?;
        if let Some(existing_rel) = asset_rel_by_hash.get(&asset_sha256) {
            rewritten_paths.insert((photo_id, layer_idx), existing_rel.clone());
            deduplicated_asset_references += 1;
            continue;
        }

        let orig_name = resolved
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("overlay.png");
        let stripped = strip_hash_prefix(orig_name);
        let safe_name = sanitize_bundle_filename(stripped, "overlay.png");
        let prefix16 = &asset_sha256[..16];
        let mut bundle_rel = format!("assets/{prefix16}_{safe_name}");
        if !used_asset_paths.insert(bundle_rel.clone()) {
            bundle_rel = format!("assets/{asset_sha256}_{safe_name}");
            used_asset_paths.insert(bundle_rel.clone());
        }

        rewritten_paths.insert((photo_id, layer_idx), bundle_rel.clone());
        asset_rel_by_hash.insert(asset_sha256.clone(), bundle_rel.clone());
        asset_integrity.push(PackageFileIntegrity {
            relative_path: bundle_rel.clone(),
            sha256: asset_sha256.clone(),
            size_bytes: asset_size,
        });
        planned_assets.push(PlannedFile {
            disk_path: resolved,
            relative_path: bundle_rel,
            sha256: asset_sha256,
            size_bytes: asset_size,
        });
    }

    // Apply rewritten canonical asset paths back onto the portable edit graphs.
    for ((photo_id, layer_idx), new_path) in rewritten_paths {
        if let Some(graph) = portable_project.photo_edits.get_mut(&photo_id) {
            if let Some(layer) = graph.layers.get_mut(layer_idx) {
                if let LayerKind::PlacedImage(ref mut placed) = layer.kind {
                    placed.asset_path = new_path;
                }
            }
        }
    }

    let exported_unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let bundle_manifest = PortableProjectManifest {
        schema_version: PROJECT_SCHEMA_VERSION,
        package_format_version: PACKAGE_FORMAT_VERSION,
        created_by_core_version: core_version().to_string(),
        exported_unix_secs,
        project: portable_project,
        export_preset_overrides: inputs.export_preset_overrides.clone(),
        source_files: source_integrity,
        asset_files: asset_integrity,
    };

    let total_bytes = match options.format {
        PackageFormat::Directory => write_directory_package(
            destination,
            &bundle_manifest,
            &planned_sources,
            &planned_assets,
            options,
            cancel,
        )?,
        PackageFormat::ZipArchive => write_zip_package(
            destination,
            &bundle_manifest,
            &planned_sources,
            &planned_assets,
            options,
            cancel,
        )?,
    };

    Ok(PackageExportReport {
        package_path: destination.to_path_buf(),
        format: options.format,
        project_id: bundle_manifest.project.id,
        project_name: bundle_manifest.project.name,
        photo_count: bundle_manifest.project.photos.len() as u32,
        bundled_source_count: planned_sources.len() as u32,
        bundled_asset_count: planned_assets.len() as u32,
        deduplicated_asset_references,
        export_preset_override_count: bundle_manifest.export_preset_overrides.len() as u32,
        total_bytes,
        missing_source_photo_ids,
        warnings,
    })
}

fn write_directory_package(
    destination: &Path,
    manifest: &PortableProjectManifest,
    sources: &[PlannedFile],
    assets: &[PlannedFile],
    options: &PackageExportOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<u64, CoreError> {
    check_cancelled(cancel)?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dest_name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project.photoproject");
    let staging_path = parent.join(format!(".{dest_name}.{}.partial", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging_path)?;
    let mut guard = TempPathGuard::dir(staging_path.clone());

    let mut total_bytes: u64 = 0;

    if !sources.is_empty() {
        std::fs::create_dir_all(staging_path.join("sources"))?;
    }
    if !assets.is_empty() {
        std::fs::create_dir_all(staging_path.join("assets"))?;
    }

    for src in sources {
        check_cancelled(cancel)?;
        let dst = staging_path.join(&src.relative_path);
        match options.staging_mode {
            SourceStagingMode::HardlinkOrCopy => {
                if std::fs::hard_link(&src.disk_path, &dst).is_err() {
                    copy_file_verified(&src.disk_path, &dst, &src.sha256, src.size_bytes, cancel)?;
                }
            }
            SourceStagingMode::Copy => {
                copy_file_verified(&src.disk_path, &dst, &src.sha256, src.size_bytes, cancel)?;
            }
        }
        total_bytes = total_bytes.saturating_add(src.size_bytes);
    }

    for asset in assets {
        check_cancelled(cancel)?;
        let dst = staging_path.join(&asset.relative_path);
        copy_file_verified(
            &asset.disk_path,
            &dst,
            &asset.sha256,
            asset.size_bytes,
            cancel,
        )?;
        total_bytes = total_bytes.saturating_add(asset.size_bytes);
    }

    check_cancelled(cancel)?;
    let manifest_path = staging_path.join(PACKAGE_MANIFEST_FILE);
    atomic_write_json(&manifest_path, manifest)?;
    total_bytes = total_bytes.saturating_add(std::fs::metadata(&manifest_path)?.len());

    check_cancelled(cancel)?;
    publish_staged_path(&staging_path, destination, options.overwrite_existing)?;
    guard.disarm();
    Ok(total_bytes)
}

fn write_zip_package(
    destination: &Path,
    manifest: &PortableProjectManifest,
    sources: &[PlannedFile],
    assets: &[PlannedFile],
    options: &PackageExportOptions,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<u64, CoreError> {
    check_cancelled(cancel)?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dest_name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project.photoproject.zip");
    let staging_path = parent.join(format!(".{dest_name}.{}.partial", uuid::Uuid::new_v4()));
    let mut guard = TempPathGuard::file(staging_path.clone());

    let file = File::create(&staging_path)?;
    let mut zip = ZipWriter::new(file);

    let manifest_bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|err| CoreError::Serialization(format!("failed to serialize bundle manifest: {err}")))?;
    let manifest_opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644)
        .large_file(manifest_bytes.len() as u64 >= ZIP64_THRESHOLD_BYTES);
    zip.start_file(PACKAGE_MANIFEST_FILE, manifest_opts)
        .map_err(map_zip_err)?;
    zip.write_all(&manifest_bytes)?;

    let media_method = if options.compress_media {
        CompressionMethod::Deflated
    } else {
        CompressionMethod::Stored
    };

    for entry in sources.iter().chain(assets.iter()) {
        check_cancelled(cancel)?;
        let entry_opts = SimpleFileOptions::default()
            .compression_method(media_method)
            .unix_permissions(0o644)
            .large_file(entry.size_bytes >= ZIP64_THRESHOLD_BYTES);
        zip.start_file(&entry.relative_path, entry_opts)
            .map_err(map_zip_err)?;
        stream_file_into_writer_verified(
            &entry.disk_path,
            &mut zip,
            &entry.sha256,
            entry.size_bytes,
            cancel,
        )?;
    }

    check_cancelled(cancel)?;
    let finished_file = zip.finish().map_err(map_zip_err)?;
    finished_file.sync_all()?;
    drop(finished_file);

    let archive_bytes = std::fs::metadata(&staging_path)?.len();
    publish_staged_path(&staging_path, destination, options.overwrite_existing)?;
    guard.disarm();
    Ok(archive_bytes)
}

/// Atomically publishes a staged file or directory to `destination`, safely swapping out any
/// existing file/directory when `overwrite` is enabled (rolling back on rename failure).
pub(crate) fn publish_staged_path(
    staged: &Path,
    destination: &Path,
    overwrite: bool,
) -> Result<(), CoreError> {
    let existing_meta = std::fs::symlink_metadata(destination).ok();
    if existing_meta.is_none() {
        std::fs::rename(staged, destination)?;
        return Ok(());
    }
    if !overwrite {
        return Err(CoreError::InvalidArgument(format!(
            "destination already exists: {}",
            destination.display()
        )));
    }

    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dest_name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("package");
    let backup = parent.join(format!(".{dest_name}.{}.backup", uuid::Uuid::new_v4()));

    std::fs::rename(destination, &backup)?;
    if let Err(err) = std::fs::rename(staged, destination) {
        let _ = std::fs::rename(&backup, destination);
        return Err(CoreError::from(err));
    }

    if existing_meta.is_some_and(|m| m.is_dir()) {
        let _ = std::fs::remove_dir_all(&backup);
    } else {
        let _ = std::fs::remove_file(&backup);
    }
    Ok(())
}

pub(crate) fn hash_file_streaming(path: &Path) -> Result<(String, u64), CoreError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((hex_lower(&hasher.finalize()), total))
}

fn copy_file_verified(
    src: &Path,
    dst: &Path,
    expected_sha256: &str,
    expected_size: u64,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), CoreError> {
    let mut out = File::create(dst)?;
    stream_file_into_writer_verified(src, &mut out, expected_sha256, expected_size, cancel)?;
    out.sync_all()?;
    Ok(())
}

fn stream_file_into_writer_verified<W: Write>(
    src: &Path,
    writer: &mut W,
    expected_sha256: &str,
    expected_size: u64,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), CoreError> {
    let mut input = File::open(src)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut total: u64 = 0;
    loop {
        check_cancelled(cancel)?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
        total = total.saturating_add(n as u64);
    }
    let actual_sha256 = hex_lower(&hasher.finalize());
    if total != expected_size || actual_sha256 != expected_sha256 {
        return Err(CoreError::IntegrityError(format!(
            "file '{}' changed while packaging (expected {} bytes / {}, got {} bytes / {})",
            src.display(),
            expected_size,
            expected_sha256,
            total,
            actual_sha256
        )));
    }
    Ok(())
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn map_zip_err(err: zip::result::ZipError) -> CoreError {
    match err {
        zip::result::ZipError::Io(io_err) => CoreError::from(io_err),
        other => CoreError::InvalidPackage(format!("ZIP archive error: {other}")),
    }
}
