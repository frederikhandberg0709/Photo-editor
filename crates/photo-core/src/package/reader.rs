//! Secure portable project package reader, inspector, and transactional importer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::edit::PhotoEditGraph;
use crate::error::CoreError;
use crate::model::{ExportPreset, LayerKind, ProjectManifest};
use crate::package::safety::{
    detect_package_format, ensure_not_symlink, ensure_zip_entry_not_symlink,
    is_benign_os_metadata_entry, validate_bundle_project_id, validate_bundle_relative_path,
    validate_raw_archive_entry_name, validate_sha256_hex,
};
use crate::package::writer::{hex_lower, publish_staged_path, TempPathGuard};
use crate::package::{
    PackageFileIntegrity, PackageFormat, PackageImportConflictPolicy, PackageImportOptions,
    PackageImportReport, PackageInspectionReport, PackageIntegrityIssue, PackageIntegrityPolicy,
    PackageIssueKind, PortableProjectManifest, PACKAGE_FORMAT_VERSION, PACKAGE_MANIFEST_FILE,
    PACKAGE_MAX_ENTRY_COUNT, PACKAGE_MAX_MANIFEST_BYTES,
};
use crate::store::{atomic_write_json, ProjectStore};
use crate::PROJECT_SCHEMA_VERSION;

const STREAM_BUF_SIZE: usize = 64 * 1024;

/// Unified read-only handle over either a `.photoproject` directory or a `.photoproject.zip` archive.
enum BundleContainer {
    Directory {
        root: PathBuf,
        files: HashSet<String>,
    },
    Zip {
        archive: ZipArchive<File>,
        /// Normalized relative path (`manifest.json`, `sources/<f>`, `assets/<f>`) -> zip index.
        entry_indices: HashMap<String, usize>,
    },
}

impl BundleContainer {
    fn open(path: &Path) -> Result<(Self, PackageFormat, u64), CoreError> {
        let format = detect_package_format(path)?;
        match format {
            PackageFormat::Directory => {
                let (files, total_bytes) = scan_directory_bundle(path)?;
                Ok((
                    Self::Directory {
                        root: path.to_path_buf(),
                        files,
                    },
                    format,
                    total_bytes,
                ))
            }
            PackageFormat::ZipArchive => {
                let total_bytes = std::fs::metadata(path)?.len();
                let (archive, entry_indices) = open_and_validate_zip_bundle(path)?;
                Ok((
                    Self::Zip {
                        archive,
                        entry_indices,
                    },
                    format,
                    total_bytes,
                ))
            }
        }
    }

    fn contains(&self, rel_path: &str) -> bool {
        match self {
            Self::Directory { files, .. } => files.contains(rel_path),
            Self::Zip { entry_indices, .. } => entry_indices.contains_key(rel_path),
        }
    }

    fn read_manifest_bytes(&mut self) -> Result<Vec<u8>, CoreError> {
        if !self.contains(PACKAGE_MANIFEST_FILE) {
            return Err(CoreError::InvalidPackage(format!(
                "project package is missing required '{PACKAGE_MANIFEST_FILE}'"
            )));
        }
        match self {
            Self::Directory { root, .. } => {
                let path = root.join(PACKAGE_MANIFEST_FILE);
                let meta = ensure_not_symlink(&path)?;
                if !meta.is_file() {
                    return Err(CoreError::InvalidPackage(
                        "manifest.json is not a regular file".to_string(),
                    ));
                }
                if meta.len() > PACKAGE_MAX_MANIFEST_BYTES {
                    return Err(CoreError::InvalidPackage(format!(
                        "manifest.json exceeds maximum size ({} bytes > {} bytes)",
                        meta.len(),
                        PACKAGE_MAX_MANIFEST_BYTES
                    )));
                }
                let file = File::open(&path)?;
                read_bounded_to_vec(file, PACKAGE_MAX_MANIFEST_BYTES, PACKAGE_MANIFEST_FILE)
            }
            Self::Zip {
                archive,
                entry_indices,
            } => {
                let &idx = entry_indices.get(PACKAGE_MANIFEST_FILE).ok_or_else(|| {
                    CoreError::InvalidPackage(format!(
                        "project package is missing required '{PACKAGE_MANIFEST_FILE}'"
                    ))
                })?;
                let entry = archive.by_index(idx).map_err(map_zip_err)?;
                ensure_zip_entry_not_symlink(&entry)?;
                read_bounded_to_vec(entry, PACKAGE_MAX_MANIFEST_BYTES, PACKAGE_MANIFEST_FILE)
            }
        }
    }

    /// Streams `rel_path` (checking it exists), computing its SHA-256 and exact byte length while
    /// optionally writing to `dest_file`. Reads at most `max_bytes + 1` bytes so a lying archive
    /// header cannot trigger a decompression bomb.
    fn verify_and_optionally_extract(
        &mut self,
        rel_path: &str,
        expected_size: u64,
        dest_path: Option<&Path>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Option<(String, u64, bool)>, CoreError> {
        check_cancelled(cancel)?;
        if !self.contains(rel_path) {
            return Ok(None);
        }
        let read_cap = expected_size.saturating_add(1);
        match self {
            Self::Directory { root, .. } => {
                let src_path = root.join(rel_path);
                let meta = ensure_not_symlink(&src_path)?;
                if !meta.is_file() {
                    return Err(CoreError::InvalidPackage(format!(
                        "bundle entry '{rel_path}' is not a regular file"
                    )));
                }
                let file = File::open(&src_path)?;
                let res = stream_hash_and_maybe_write(file, read_cap, dest_path, cancel)?;
                Ok(Some(res))
            }
            Self::Zip {
                archive,
                entry_indices,
            } => {
                let Some(&idx) = entry_indices.get(rel_path) else {
                    return Ok(None);
                };
                let entry = archive.by_index(idx).map_err(map_zip_err)?;
                ensure_zip_entry_not_symlink(&entry)?;
                let res = stream_hash_and_maybe_write(entry, read_cap, dest_path, cancel)?;
                Ok(Some(res))
            }
        }
    }
}

/// Inspects and SHA-256 verifies a `.photoproject` directory or `.photoproject.zip` archive
/// without writing anything to the workspace.
///
/// Security violations (path traversal, symlinks, malformed archives, unsupported schema versions)
/// always return `Err(...)`. Missing or corrupted source/asset files are reported gracefully in
/// [`PackageInspectionReport::issues`].
pub fn inspect_project_package(
    package_path: &Path,
) -> Result<PackageInspectionReport, CoreError> {
    let (mut container, format, total_bytes) = BundleContainer::open(package_path)?;
    let validated = read_and_validate_manifest(&mut container)?;
    let issues = verify_container_entries(&mut container, &validated, None, None)?;

    let select_count = validated
        .manifest
        .project
        .photos
        .iter()
        .filter(|p| p.is_flagged)
        .count() as u32;

    Ok(PackageInspectionReport {
        package_path: package_path.to_path_buf(),
        format,
        schema_version: validated.manifest.schema_version,
        package_format_version: validated.manifest.package_format_version,
        project_id: validated.manifest.project.id,
        project_name: validated.manifest.project.name,
        photo_count: validated.manifest.project.photos.len() as u32,
        select_count,
        open_tab_count: validated.manifest.project.open_tabs.len() as u32,
        asset_count: validated.manifest.asset_files.len() as u32,
        export_preset_override_count: validated.export_preset_overrides.len() as u32,
        total_bytes,
        is_valid: issues.is_empty(),
        issues,
    })
}

fn check_cancelled(cancel: Option<&Arc<AtomicBool>>) -> Result<(), CoreError> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// Verifies and transactionally imports a `.photoproject` directory or `.photoproject.zip` archive
/// into `store`.
///
/// Staging happens inside `<projects_dir>/.import-<uuid>.partial/` and is cleaned up automatically
/// on any error, guaranteeing that failed, corrupt, or malicious imports never pollute the workspace.
pub fn import_project_package_into_store(
    store: &ProjectStore,
    package_path: &Path,
    options: &PackageImportOptions,
    existing_project_ids: &HashSet<String>,
) -> Result<(ProjectManifest, PackageImportReport), CoreError> {
    import_project_package_into_store_cancellable(
        store,
        package_path,
        options,
        existing_project_ids,
        None,
    )
}

/// Cancellable variant of [`import_project_package_into_store`]. On cancellation, the `.partial`
/// staging directory is deleted automatically before returning [`CoreError::Cancelled`].
pub fn import_project_package_into_store_cancellable(
    store: &ProjectStore,
    package_path: &Path,
    options: &PackageImportOptions,
    existing_project_ids: &HashSet<String>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(ProjectManifest, PackageImportReport), CoreError> {
    check_cancelled(cancel)?;
    if store.data_dir().as_os_str().is_empty() {
        return Err(CoreError::InvalidArgument(
            "cannot import a project package into an in-memory workspace".to_string(),
        ));
    }

    let (mut container, _format, _total_bytes) = BundleContainer::open(package_path)?;
    let validated = read_and_validate_manifest(&mut container)?;

    let original_project_id = validated.manifest.project.id.clone();
    let already_exists = existing_project_ids.contains(&original_project_id)
        || store
            .manifest_path(&original_project_id)
            .map(|p| p.is_file())
            .unwrap_or(false);

    let (final_project_id, reassigned_project_id, overwrite_existing) = match (
        already_exists,
        options.conflict_policy,
    ) {
        (false, _) => (original_project_id.clone(), false, false),
        (true, PackageImportConflictPolicy::CreateCopy) => {
            (uuid::Uuid::new_v4().to_string(), true, false)
        }
        (true, PackageImportConflictPolicy::ReplaceExisting) => {
            (original_project_id.clone(), false, true)
        }
        (true, PackageImportConflictPolicy::FailIfExists) => {
            return Err(CoreError::InvalidArgument(format!(
                "project '{}' already exists in workspace",
                original_project_id
            )));
        }
    };

    let projects_dir = store.projects_dir();
    std::fs::create_dir_all(&projects_dir)?;
    let staging_dir = projects_dir.join(format!(".import-{}.partial", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging_dir)?;
    let mut guard = TempPathGuard::dir(staging_dir.clone());

    let issues = verify_container_entries(&mut container, &validated, Some(&staging_dir), cancel)?;
    check_cancelled(cancel)?;

    if !issues.is_empty() && options.integrity_policy == PackageIntegrityPolicy::Strict {
        let summary_lines: Vec<String> = issues
            .iter()
            .take(5)
            .map(|i| format!("{}: {}", i.relative_path, i.detail))
            .collect();
        let extra = if issues.len() > 5 {
            format!(" (+{} more)", issues.len() - 5)
        } else {
            String::new()
        };
        return Err(CoreError::IntegrityError(format!(
            "package integrity verification failed with {} issue(s): {}{}",
            issues.len(),
            summary_lines.join("; "),
            extra
        )));
    }

    // Track which source/asset relative paths failed verification so we never mark them valid.
    let bad_sources: HashSet<&str> = issues
        .iter()
        .filter(|i| {
            matches!(
                i.kind,
                PackageIssueKind::MissingSourceFile | PackageIssueKind::CorruptSourceFile
            )
        })
        .map(|i| i.relative_path.as_str())
        .collect();
    let bad_assets: HashSet<&str> = issues
        .iter()
        .filter(|i| {
            matches!(
                i.kind,
                PackageIssueKind::MissingAssetFile | PackageIssueKind::CorruptAssetFile
            )
        })
        .map(|i| i.relative_path.as_str())
        .collect();

    let canonical_projects_dir =
        std::fs::canonicalize(&projects_dir).unwrap_or_else(|_| projects_dir.clone());
    let final_project_dir = canonical_projects_dir.join(&final_project_id);

    let mut project = validated.manifest.project;
    project.schema_version = PROJECT_SCHEMA_VERSION;
    project.id = final_project_id.clone();
    project.export_preset_overrides = validated.export_preset_overrides.clone();

    let mut imported_photo_count: u32 = 0;
    let mut missing_photo_count: u32 = 0;

    for photo in &mut project.photos {
        let rel = photo.source_path.clone();
        let staged_file = staging_dir.join(&rel);
        let file_ok = !photo.is_missing && !bad_sources.contains(rel.as_str()) && staged_file.is_file();

        // Build final absolute path using native OS separators.
        let file_name = rel.strip_prefix("sources/").unwrap_or(&rel);
        let final_source_path = final_project_dir.join("sources").join(file_name);
        photo.source_path = final_source_path.to_string_lossy().into_owned();

        if file_ok {
            photo.is_missing = false;
            photo.is_managed_copy = true;
            imported_photo_count += 1;
        } else {
            photo.is_missing = true;
            photo.is_managed_copy = false;
            missing_photo_count += 1;
        }
    }

    // Reconcile edit graphs, tabs, cover photo, and last viewed photo cleanly.
    reconcile_imported_manifest(&mut project)?;

    let imported_asset_count = validated
        .asset_map
        .keys()
        .filter(|rel| !bad_assets.contains(rel.as_str()) && staging_dir.join(rel).is_file())
        .count() as u32;

    atomic_write_json(&staging_dir.join(PACKAGE_MANIFEST_FILE), &project)?;

    let dest_project_dir = store.project_dir(&final_project_id)?;
    publish_staged_path(&staging_dir, &dest_project_dir, overwrite_existing)?;
    guard.disarm();

    let report = PackageImportReport {
        project: project.summary(),
        original_project_id,
        reassigned_project_id,
        imported_photo_count,
        missing_photo_count,
        imported_asset_count,
        export_preset_override_count: project.export_preset_overrides.len() as u32,
        integrity_issues: issues,
    };

    Ok((project, report))
}

struct ValidatedBundleManifest {
    manifest: PortableProjectManifest,
    source_map: HashMap<String, PackageFileIntegrity>,
    asset_map: HashMap<String, PackageFileIntegrity>,
    export_preset_overrides: Vec<ExportPreset>,
}

fn read_and_validate_manifest(
    container: &mut BundleContainer,
) -> Result<ValidatedBundleManifest, CoreError> {
    let raw = container.read_manifest_bytes()?;
    let mut manifest: PortableProjectManifest = serde_json::from_slice(&raw).map_err(|err| {
        CoreError::InvalidPackage(format!("invalid bundle manifest.json: {err}"))
    })?;

    if manifest.schema_version == 0 || manifest.schema_version > PROJECT_SCHEMA_VERSION {
        return Err(CoreError::UnsupportedSchemaVersion {
            found: manifest.schema_version,
            supported: PROJECT_SCHEMA_VERSION,
        });
    }
    if manifest.project.schema_version == 0
        || manifest.project.schema_version > PROJECT_SCHEMA_VERSION
    {
        return Err(CoreError::UnsupportedSchemaVersion {
            found: manifest.project.schema_version,
            supported: PROJECT_SCHEMA_VERSION,
        });
    }
    if manifest.package_format_version == 0
        || manifest.package_format_version > PACKAGE_FORMAT_VERSION
    {
        return Err(CoreError::InvalidPackage(format!(
            "unsupported package format version {} (supported: 1..={PACKAGE_FORMAT_VERSION})",
            manifest.package_format_version
        )));
    }

    validate_bundle_project_id(&manifest.project.id)?;
    if manifest.project.name.trim().is_empty() {
        return Err(CoreError::InvalidPackage(
            "project name in bundle manifest cannot be empty".to_string(),
        ));
    }

    // Validate all integrity table entries (strictly under `sources/` and `assets/`).
    let mut source_map: HashMap<String, PackageFileIntegrity> =
        HashMap::with_capacity(manifest.source_files.len());
    for entry in &mut manifest.source_files {
        let rel = validate_bundle_relative_path(&entry.relative_path, "sources")?;
        let sha = validate_sha256_hex(&entry.sha256)?;
        entry.relative_path = rel.clone();
        entry.sha256 = sha;
        if source_map.insert(rel.clone(), entry.clone()).is_some() {
            return Err(CoreError::InvalidPackage(format!(
                "duplicate source_files entry in manifest: '{rel}'"
            )));
        }
    }

    let mut asset_map: HashMap<String, PackageFileIntegrity> =
        HashMap::with_capacity(manifest.asset_files.len());
    for entry in &mut manifest.asset_files {
        let rel = validate_bundle_relative_path(&entry.relative_path, "assets")?;
        let sha = validate_sha256_hex(&entry.sha256)?;
        entry.relative_path = rel.clone();
        entry.sha256 = sha;
        if asset_map.insert(rel.clone(), entry.clone()).is_some() {
            return Err(CoreError::InvalidPackage(format!(
                "duplicate asset_files entry in manifest: '{rel}'"
            )));
        }
    }

    // Validate every photo's source_path is a safe bundle-relative path under `sources/`.
    let mut seen_photo_ids: HashSet<String> = HashSet::with_capacity(manifest.project.photos.len());
    for photo in &mut manifest.project.photos {
        if photo.id.trim().is_empty() || !seen_photo_ids.insert(photo.id.clone()) {
            return Err(CoreError::InvalidPackage(format!(
                "invalid or duplicate photo id in bundle manifest: '{}'",
                photo.id
            )));
        }
        photo.source_path = validate_bundle_relative_path(&photo.source_path, "sources")?;
        if !photo.content_hash.is_empty() {
            photo.content_hash = validate_sha256_hex(&photo.content_hash)?;
        }
        photo.metadata = photo.metadata.clone().normalized()?;
    }

    // Validate every edit graph and ensure every PlacedImageLayer points safely under `assets/`.
    let mut validated_edits: BTreeMap<String, PhotoEditGraph> = BTreeMap::new();
    for (photo_id, raw_graph) in std::mem::take(&mut manifest.project.photo_edits) {
        let mut graph = raw_graph.validate_and_sanitize()?;
        for layer in &mut graph.layers {
            if let LayerKind::PlacedImage(ref mut placed) = layer.kind {
                placed.asset_path = validate_bundle_relative_path(&placed.asset_path, "assets")?;
            }
        }
        validated_edits.insert(photo_id, graph);
    }
    manifest.project.photo_edits = validated_edits;

    // Validate export preset overrides (merging top-level and project-level overrides cleanly).
    let mut seen_presets: HashSet<String> = HashSet::new();
    let mut export_preset_overrides: Vec<ExportPreset> = Vec::new();
    for preset in manifest
        .export_preset_overrides
        .iter()
        .chain(manifest.project.export_preset_overrides.iter())
    {
        let id = preset.id.trim().to_string();
        if id.is_empty() {
            return Err(CoreError::InvalidPackage(
                "export preset override in bundle manifest has an empty id".to_string(),
            ));
        }
        if !seen_presets.insert(id.clone()) {
            continue;
        }
        let mut copy = preset.clone();
        copy.id = id;
        export_preset_overrides.push(copy.validated()?);
    }

    Ok(ValidatedBundleManifest {
        manifest,
        source_map,
        asset_map,
        export_preset_overrides,
    })
}

fn verify_container_entries(
    container: &mut BundleContainer,
    validated: &ValidatedBundleManifest,
    extract_root: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<PackageIntegrityIssue>, CoreError> {
    let mut issues: Vec<PackageIntegrityIssue> = Vec::new();

    // Map bundle source relative path -> photo_id for rich issue reporting.
    let photo_by_rel: HashMap<&str, (&str, &str)> = validated
        .manifest
        .project
        .photos
        .iter()
        .map(|p| (p.source_path.as_str(), (p.id.as_str(), p.content_hash.as_str())))
        .collect();

    if let Some(root) = extract_root {
        if !validated.manifest.source_files.is_empty() {
            std::fs::create_dir_all(root.join("sources"))?;
        }
        if !validated.manifest.asset_files.is_empty() {
            std::fs::create_dir_all(root.join("assets"))?;
        }
    }

    // 1. Verify every declared source file entry.
    for entry in &validated.manifest.source_files {
        let photo_id = photo_by_rel
            .get(entry.relative_path.as_str())
            .map(|(pid, _)| (*pid).to_string());
        let expected_photo_hash = photo_by_rel
            .get(entry.relative_path.as_str())
            .map(|(_, h)| *h)
            .filter(|h| !h.is_empty());

        let dest_path = extract_root.map(|r| r.join(&entry.relative_path));
        match container.verify_and_optionally_extract(
            &entry.relative_path,
            entry.size_bytes,
            dest_path.as_deref(),
            cancel,
        )? {
            None => {
                issues.push(PackageIntegrityIssue {
                    kind: PackageIssueKind::MissingSourceFile,
                    relative_path: entry.relative_path.clone(),
                    photo_id,
                    expected_sha256: Some(entry.sha256.clone()),
                    actual_sha256: None,
                    detail: "declared source file is missing from package".to_string(),
                });
            }
            Some((actual_sha256, actual_size, exceeded_cap)) => {
                let hash_mismatch = actual_sha256 != entry.sha256
                    || expected_photo_hash.is_some_and(|ph| ph != actual_sha256);
                let size_mismatch = exceeded_cap || actual_size != entry.size_bytes;
                if hash_mismatch || size_mismatch {
                    if let Some(ref dst) = dest_path {
                        let _ = std::fs::remove_file(dst);
                    }
                    let detail = if exceeded_cap {
                        format!(
                            "source file exceeds declared size of {} bytes",
                            entry.size_bytes
                        )
                    } else if actual_size != entry.size_bytes {
                        format!(
                            "source file size mismatch: expected {} bytes, found {} bytes",
                            entry.size_bytes, actual_size
                        )
                    } else {
                        format!(
                            "source file SHA-256 mismatch: expected {}, found {}",
                            entry.sha256, actual_sha256
                        )
                    };
                    issues.push(PackageIntegrityIssue {
                        kind: PackageIssueKind::CorruptSourceFile,
                        relative_path: entry.relative_path.clone(),
                        photo_id,
                        expected_sha256: Some(entry.sha256.clone()),
                        actual_sha256: if exceeded_cap {
                            None
                        } else {
                            Some(actual_sha256)
                        },
                        detail,
                    });
                }
            }
        }
    }

    // 2. Check for any photo not marked missing whose source_path wasn't in source_files.
    for photo in &validated.manifest.project.photos {
        if !validated.source_map.contains_key(&photo.source_path) {
            issues.push(PackageIntegrityIssue {
                kind: PackageIssueKind::MissingSourceFile,
                relative_path: photo.source_path.clone(),
                photo_id: Some(photo.id.clone()),
                expected_sha256: if photo.content_hash.is_empty() {
                    None
                } else {
                    Some(photo.content_hash.clone())
                },
                actual_sha256: None,
                detail: if photo.is_missing {
                    "source photo was already missing when the package was exported".to_string()
                } else {
                    "photo references a source file absent from the package integrity manifest"
                        .to_string()
                },
            });
        }
    }

    // 3. Verify every declared overlay asset entry.
    for entry in &validated.manifest.asset_files {
        let dest_path = extract_root.map(|r| r.join(&entry.relative_path));
        match container.verify_and_optionally_extract(
            &entry.relative_path,
            entry.size_bytes,
            dest_path.as_deref(),
            cancel,
        )? {
            None => {
                issues.push(PackageIntegrityIssue {
                    kind: PackageIssueKind::MissingAssetFile,
                    relative_path: entry.relative_path.clone(),
                    photo_id: None,
                    expected_sha256: Some(entry.sha256.clone()),
                    actual_sha256: None,
                    detail: "declared overlay asset is missing from package".to_string(),
                });
            }
            Some((actual_sha256, actual_size, exceeded_cap)) => {
                if exceeded_cap || actual_size != entry.size_bytes || actual_sha256 != entry.sha256
                {
                    if let Some(ref dst) = dest_path {
                        let _ = std::fs::remove_file(dst);
                    }
                    let detail = if exceeded_cap {
                        format!(
                            "overlay asset exceeds declared size of {} bytes",
                            entry.size_bytes
                        )
                    } else if actual_size != entry.size_bytes {
                        format!(
                            "overlay asset size mismatch: expected {} bytes, found {} bytes",
                            entry.size_bytes, actual_size
                        )
                    } else {
                        format!(
                            "overlay asset SHA-256 mismatch: expected {}, found {}",
                            entry.sha256, actual_sha256
                        )
                    };
                    issues.push(PackageIntegrityIssue {
                        kind: PackageIssueKind::CorruptAssetFile,
                        relative_path: entry.relative_path.clone(),
                        photo_id: None,
                        expected_sha256: Some(entry.sha256.clone()),
                        actual_sha256: if exceeded_cap {
                            None
                        } else {
                            Some(actual_sha256)
                        },
                        detail,
                    });
                }
            }
        }
    }

    // 4. Verify every PlacedImageLayer asset reference is backed by a declared asset entry.
    let mut reported_missing_assets: HashSet<String> = HashSet::new();
    for (photo_id, graph) in &validated.manifest.project.photo_edits {
        for layer in &graph.layers {
            if let LayerKind::PlacedImage(ref placed) = layer.kind {
                if !validated.asset_map.contains_key(&placed.asset_path)
                    && reported_missing_assets.insert(placed.asset_path.clone())
                {
                    issues.push(PackageIntegrityIssue {
                        kind: PackageIssueKind::MissingAssetFile,
                        relative_path: placed.asset_path.clone(),
                        photo_id: Some(photo_id.clone()),
                        expected_sha256: None,
                        actual_sha256: None,
                        detail: "placed image layer references an overlay asset absent from the package"
                            .to_string(),
                    });
                }
            }
        }
    }

    Ok(issues)
}

fn scan_directory_bundle(root: &Path) -> Result<(HashSet<String>, u64), CoreError> {
    let root_meta = ensure_not_symlink(root)?;
    if !root_meta.is_dir() {
        return Err(CoreError::InvalidPackage(format!(
            "package root is not a directory: {}",
            root.display()
        )));
    }

    let mut files: HashSet<String> = HashSet::new();
    let mut total_bytes: u64 = 0;

    for dir_entry in std::fs::read_dir(root)? {
        let entry = dir_entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| CoreError::InvalidPackage("non-UTF-8 entry in package root".to_string()))?;
        let entry_path = entry.path();
        let meta = ensure_not_symlink(&entry_path)?;

        if is_benign_os_metadata_entry(&name) {
            continue;
        }

        if name == PACKAGE_MANIFEST_FILE {
            if !meta.is_file() {
                return Err(CoreError::InvalidPackage(
                    "manifest.json is not a regular file".to_string(),
                ));
            }
            files.insert(PACKAGE_MANIFEST_FILE.to_string());
            total_bytes = total_bytes.saturating_add(meta.len());
        } else if name == "sources" || name == "assets" {
            if !meta.is_dir() {
                return Err(CoreError::InvalidPackage(format!(
                    "bundle entry '{name}' must be a directory"
                )));
            }
            for child_res in std::fs::read_dir(&entry_path)? {
                let child = child_res?;
                let child_name = child.file_name().into_string().map_err(|_| {
                    CoreError::InvalidPackage(format!("non-UTF-8 filename in '{name}/'"))
                })?;
                let child_path = child.path();
                let child_meta = ensure_not_symlink(&child_path)?;
                if is_benign_os_metadata_entry(&child_name) {
                    continue;
                }
                if !child_meta.is_file() {
                    return Err(CoreError::InvalidPackage(format!(
                        "unexpected non-file entry '{name}/{child_name}' in package"
                    )));
                }
                let rel = format!("{name}/{child_name}");
                validate_bundle_relative_path(&rel, &name)?;
                files.insert(rel);
                total_bytes = total_bytes.saturating_add(child_meta.len());
            }
        } else {
            return Err(CoreError::InvalidPackage(format!(
                "unexpected entry '{name}' in project package root"
            )));
        }
    }

    Ok((files, total_bytes))
}

fn open_and_validate_zip_bundle(
    path: &Path,
) -> Result<(ZipArchive<File>, HashMap<String, usize>), CoreError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file).map_err(map_zip_err)?;

    if archive.len() > PACKAGE_MAX_ENTRY_COUNT {
        return Err(CoreError::InvalidPackage(format!(
            "archive contains too many entries ({} > {PACKAGE_MAX_ENTRY_COUNT})",
            archive.len()
        )));
    }

    // First pass: validate EVERY raw archive entry for path traversal & symlinks BEFORE stripping
    // any benign metadata or optional wrapper directory.
    let mut raw_entries: Vec<(usize, String, bool)> = Vec::with_capacity(archive.len());
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(map_zip_err)?;
        let raw_name = entry.name().to_string();
        validate_raw_archive_entry_name(&raw_name)?;
        ensure_zip_entry_not_symlink(&entry)?;
        let is_dir = entry.is_dir() || raw_name.ends_with('/');
        if !is_benign_os_metadata_entry(&raw_name) {
            raw_entries.push((idx, raw_name, is_dir));
        }
    }

    // Detect optional single top-level wrapper folder (e.g. macOS Finder "Compress" on a
    // `.photoproject` folder produces `MyShoot.photoproject/manifest.json`).
    let wrapper_prefix: Option<String> = {
        let has_root_manifest = raw_entries
            .iter()
            .any(|(_, name, is_dir)| !*is_dir && name == PACKAGE_MANIFEST_FILE);
        if has_root_manifest {
            None
        } else {
            let mut candidate_roots: HashSet<&str> = HashSet::new();
            for (_, name, _) in &raw_entries {
                if let Some(first) = name.trim_end_matches('/').split('/').next() {
                    candidate_roots.insert(first);
                }
            }
            if candidate_roots.len() == 1 {
                let root = *candidate_roots.iter().next().unwrap();
                let prefix = format!("{root}/");
                let has_wrapped_manifest = raw_entries.iter().any(|(_, name, is_dir)| {
                    !*is_dir && name.strip_prefix(&prefix) == Some(PACKAGE_MANIFEST_FILE)
                });
                if has_wrapped_manifest {
                    Some(prefix)
                } else {
                    None
                }
            } else {
                None
            }
        }
    };

    let mut entry_indices: HashMap<String, usize> = HashMap::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();

    for (idx, raw_name, is_dir) in raw_entries {
        let stripped = match &wrapper_prefix {
            Some(prefix) => {
                if raw_name.trim_end_matches('/') == prefix.trim_end_matches('/') {
                    continue;
                }
                raw_name.strip_prefix(prefix).ok_or_else(|| {
                    CoreError::InvalidPackage(format!(
                        "archive entry '{raw_name}' escapes top-level package folder '{prefix}'"
                    ))
                })?
            }
            None => raw_name.as_str(),
        };

        let normalized = stripped.trim_end_matches('/');
        if normalized.is_empty() {
            continue;
        }

        if is_dir {
            if normalized != "sources" && normalized != "assets" {
                return Err(CoreError::InvalidPackage(format!(
                    "unexpected directory '{normalized}' in project package archive"
                )));
            }
            seen_dirs.insert(normalized.to_string());
            continue;
        }

        if normalized == PACKAGE_MANIFEST_FILE {
            // Allowed at root.
        } else if normalized.starts_with("sources/") {
            validate_bundle_relative_path(normalized, "sources")?;
        } else if normalized.starts_with("assets/") {
            validate_bundle_relative_path(normalized, "assets")?;
        } else {
            return Err(CoreError::InvalidPackage(format!(
                "unexpected file entry '{normalized}' in project package archive"
            )));
        }

        if entry_indices.insert(normalized.to_string(), idx).is_some() {
            return Err(CoreError::InvalidPackage(format!(
                "archive contains duplicate entry path: '{normalized}'"
            )));
        }
    }

    let _ = seen_dirs;
    Ok((archive, entry_indices))
}

fn reconcile_imported_manifest(manifest: &mut ProjectManifest) -> Result<(), CoreError> {
    let photo_lookup: HashMap<&str, (&str, bool)> = manifest
        .photos
        .iter()
        .map(|p| (p.id.as_str(), (p.file_name.as_str(), p.is_flagged)))
        .collect();

    manifest
        .open_tabs
        .retain(|tab| photo_lookup.contains_key(tab.photo_id.as_str()));

    for tab in &mut manifest.open_tabs {
        if let Some(&(file_name, is_flagged)) = photo_lookup.get(tab.photo_id.as_str()) {
            tab.title = file_name.to_string();
            tab.is_flagged = is_flagged;
        }
        tab.view_state = tab.view_state.clone().sanitized();
    }

    if let Some(ref active_id) = manifest.active_tab_id {
        if !manifest.open_tabs.iter().any(|t| &t.id == active_id) {
            manifest.active_tab_id = manifest.open_tabs.first().map(|t| t.id.clone());
        }
    } else if let Some(first) = manifest.open_tabs.first() {
        manifest.active_tab_id = Some(first.id.clone());
    }

    if let Some(ref viewed_id) = manifest.last_viewed_photo_id {
        if !photo_lookup.contains_key(viewed_id.as_str()) {
            manifest.last_viewed_photo_id = manifest
                .active_tab_id
                .as_deref()
                .and_then(|tid| manifest.open_tabs.iter().find(|t| t.id == tid))
                .map(|t| t.photo_id.clone());
        }
    }

    if let Some(ref cover_id) = manifest.cover_photo_id {
        if !photo_lookup.contains_key(cover_id.as_str()) {
            manifest.cover_photo_id = manifest.photos.first().map(|p| p.id.clone());
        }
    } else if let Some(first) = manifest.photos.first() {
        manifest.cover_photo_id = Some(first.id.clone());
    }

    let mut sanitized_edits: BTreeMap<String, PhotoEditGraph> = BTreeMap::new();
    for (photo_id, raw_graph) in std::mem::take(&mut manifest.photo_edits) {
        if !photo_lookup.contains_key(photo_id.as_str()) {
            continue;
        }
        let valid = raw_graph.validate_and_sanitize()?;
        if !valid.is_unedited() {
            sanitized_edits.insert(photo_id, valid);
        }
    }
    manifest.photo_edits = sanitized_edits;

    for photo in &mut manifest.photos {
        photo.has_edits = manifest
            .photo_edits
            .get(&photo.id)
            .is_some_and(|g| !g.is_unedited());
    }

    Ok(())
}

fn read_bounded_to_vec<R: Read>(
    reader: R,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, CoreError> {
    let mut limited = reader.take(max_bytes.saturating_add(1));
    let mut out = Vec::new();
    limited.read_to_end(&mut out)?;
    if out.len() as u64 > max_bytes {
        return Err(CoreError::InvalidPackage(format!(
            "'{label}' exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(out)
}

/// Streams from `reader` (up to `read_cap` bytes), returning `(sha256_hex, bytes_read, hit_cap)`.
fn stream_hash_and_maybe_write<R: Read>(
    reader: R,
    read_cap: u64,
    dest_path: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(String, u64, bool), CoreError> {
    check_cancelled(cancel)?;
    let mut limited = reader.take(read_cap);
    let mut out_file = match dest_path {
        Some(path) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            Some(File::create(path)?)
        }
        None => None,
    };

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut total: u64 = 0;

    loop {
        check_cancelled(cancel)?;
        let n = limited.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if let Some(ref mut file) = out_file {
            file.write_all(&buf[..n])?;
        }
        total = total.saturating_add(n as u64);
    }

    if let Some(file) = out_file {
        file.sync_all()?;
    }

    let hit_cap = total >= read_cap;
    Ok((hex_lower(&hasher.finalize()), total, hit_cap))
}

fn map_zip_err(err: zip::result::ZipError) -> CoreError {
    match err {
        zip::result::ZipError::Io(io_err) => CoreError::from(io_err),
        other => CoreError::InvalidPackage(format!("invalid ZIP project package: {other}")),
    }
}
