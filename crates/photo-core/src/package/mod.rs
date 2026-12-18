//! Milestone 6 — Cross-platform portable project bundles (`.photoproject` & `.photoproject.zip`).
//!
//! A portable bundle is a self-contained directory (`.photoproject`) or ZIP archive
//! (`.photoproject.zip`) containing:
//! - `manifest.json`: versioned [`PortableProjectManifest`] carrying project metadata, photo
//!   catalog, selects, open tabs, per-photo edit layer stacks, IPTC captions/credits, export
//!   preset overrides, and SHA-256 integrity records for every bundled file.
//! - `sources/`: immutable copies of the project's original RAW/JPEG source photos.
//! - `assets/`: overlay assets (e.g. transparent PNG logos) deduplicated by SHA-256 content hash.

pub mod reader;
pub mod safety;
pub mod writer;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::{ExportPreset, ProjectManifest, ProjectSummary};

/// Current portable project package container format version.
pub const PACKAGE_FORMAT_VERSION: u32 = 1;

/// Directory bundle extension (`.photoproject`).
pub const PACKAGE_DIR_EXTENSION: &str = "photoproject";

/// Single-file ZIP archive extension (`.photoproject.zip`).
pub const PACKAGE_ZIP_EXTENSION: &str = "photoproject.zip";

/// Manifest filename at the root of every portable package.
pub const PACKAGE_MANIFEST_FILE: &str = "manifest.json";

/// Maximum accepted `manifest.json` size when reading a bundle (64 MiB).
pub const PACKAGE_MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum accepted entry count inside a ZIP package archive.
pub const PACKAGE_MAX_ENTRY_COUNT: usize = 100_000;

/// Portable bundle container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PackageFormat {
    /// Uncompressed `.photoproject` directory package (ideal for USB drives, macOS/iOS packages).
    Directory,
    /// Single-file `.photoproject.zip` archive (ideal for AirDrop, Files, cross-platform handoff).
    #[default]
    ZipArchive,
}

/// Strategy for placing source files into a `.photoproject` directory bundle during staging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SourceStagingMode {
    /// Always write independent byte-for-byte copies (safest; isolates originals completely).
    #[default]
    Copy,
    /// Verify SHA-256 and use a hardlink when possible on the same filesystem, falling back to copy.
    HardlinkOrCopy,
}

/// How [`import_project_package`](crate::AppController::import_project_package) handles missing or
/// hash-corrupted source/asset files.
///
/// Note: Security violations (path traversal, symlinks, malformed archives, unsupported schema
/// versions) are **always** rejected regardless of policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PackageIntegrityPolicy {
    /// Reject the import if any bundled source photo or overlay asset is missing or corrupt.
    #[default]
    Strict,
    /// Import intact files, refuse to write corrupt bytes, mark affected photos `is_missing = true`,
    /// and report every issue in [`PackageImportReport::integrity_issues`].
    AllowIncomplete,
}

/// How package import resolves a project ID that already exists in the target workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PackageImportConflictPolicy {
    /// Keep the package's project ID when unused; mint a new project ID if it already exists.
    #[default]
    CreateCopy,
    /// Atomically replace the existing project with the same ID after full verification.
    ReplaceExisting,
    /// Fail without modifying the workspace if a project with the same ID already exists.
    FailIfExists,
}

/// Options controlling portable project package export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageExportOptions {
    pub format: PackageFormat,
    /// Staging mode for `PackageFormat::Directory` (ignored for `ZipArchive`).
    pub staging_mode: SourceStagingMode,
    /// Also include workspace built-in preset overrides and custom presets in the bundle's
    /// `export_preset_overrides` (in addition to project-level overrides).
    pub include_workspace_preset_overrides: bool,
    /// When `false` (default), missing source photos fail export. When `true`, missing sources are
    /// omitted from `sources/`, flagged `is_missing = true` in the bundle manifest, and reported.
    pub allow_missing_sources: bool,
    /// When `true` (default), fail export if a source photo's current SHA-256 differs from its
    /// recorded catalog `content_hash`.
    pub strict_source_integrity: bool,
    /// When `true`, atomically replace an existing bundle at `destination`.
    pub overwrite_existing: bool,
    /// When `true`, deflate media files (`sources/*`, `assets/*`) inside ZIP archives.
    /// Defaults to `false` (`Stored`), since RAW/JPEG/PNG files are already compressed.
    pub compress_media: bool,
}

impl Default for PackageExportOptions {
    fn default() -> Self {
        Self {
            format: PackageFormat::ZipArchive,
            staging_mode: SourceStagingMode::Copy,
            include_workspace_preset_overrides: true,
            allow_missing_sources: false,
            strict_source_integrity: true,
            overwrite_existing: false,
            compress_media: false,
        }
    }
}

/// Options controlling portable project package import.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PackageImportOptions {
    pub integrity_policy: PackageIntegrityPolicy,
    pub conflict_policy: PackageImportConflictPolicy,
    /// When `true`, custom export presets carried in the bundle are also added to workspace presets.
    /// Project-level preset overrides are always preserved on the imported project regardless.
    pub import_export_presets_to_workspace: bool,
    /// When `true`, immediately open the imported project as the active project.
    pub open_after_import: bool,
}

/// SHA-256 and byte-size integrity record for a single file inside a portable bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageFileIntegrity {
    /// Portable POSIX relative path inside the bundle (`sources/<file>` or `assets/<file>`).
    pub relative_path: String,
    /// Lowercase 64-character hex SHA-256 digest of the file bytes.
    pub sha256: String,
    /// Exact byte length of the file.
    pub size_bytes: u64,
}

/// Self-contained JSON manifest written to `manifest.json` inside every `.photoproject` bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableProjectManifest {
    /// Core project schema version (`PROJECT_SCHEMA_VERSION`).
    pub schema_version: u32,
    /// Portable bundle container format version (`PACKAGE_FORMAT_VERSION`).
    pub package_format_version: u32,
    /// Semantic version of `photo-core` that generated this package.
    pub created_by_core_version: String,
    /// Unix timestamp (seconds) when the package was exported.
    pub exported_unix_secs: i64,
    /// Complete portable project manifest (relative `sources/...` and deduplicated `assets/...`).
    pub project: ProjectManifest,
    /// Export preset overrides carried with the project.
    #[serde(default)]
    pub export_preset_overrides: Vec<ExportPreset>,
    /// Integrity manifest for all files under `sources/`.
    #[serde(default)]
    pub source_files: Vec<PackageFileIntegrity>,
    /// Integrity manifest for all deduplicated files under `assets/`.
    #[serde(default)]
    pub asset_files: Vec<PackageFileIntegrity>,
}

/// Category of an integrity issue found while inspecting or importing a portable package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PackageIssueKind {
    MissingSourceFile,
    CorruptSourceFile,
    MissingAssetFile,
    CorruptAssetFile,
}

/// Detailed description of a missing or hash-mismatched file in a portable package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageIntegrityIssue {
    pub kind: PackageIssueKind,
    pub relative_path: String,
    pub photo_id: Option<String>,
    pub expected_sha256: Option<String>,
    pub actual_sha256: Option<String>,
    pub detail: String,
}

/// Summary returned after exporting a project to a portable `.photoproject` bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageExportReport {
    pub package_path: PathBuf,
    pub format: PackageFormat,
    pub project_id: String,
    pub project_name: String,
    pub photo_count: u32,
    pub bundled_source_count: u32,
    pub bundled_asset_count: u32,
    /// Number of additional placed-image references that reused an already-bundled asset by hash.
    pub deduplicated_asset_references: u32,
    pub export_preset_override_count: u32,
    pub total_bytes: u64,
    pub missing_source_photo_ids: Vec<String>,
    pub warnings: Vec<String>,
}

/// Read-only inspection and integrity verification summary for a portable project package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInspectionReport {
    pub package_path: PathBuf,
    pub format: PackageFormat,
    pub schema_version: u32,
    pub package_format_version: u32,
    pub project_id: String,
    pub project_name: String,
    pub photo_count: u32,
    pub select_count: u32,
    pub open_tab_count: u32,
    pub asset_count: u32,
    pub export_preset_override_count: u32,
    pub total_bytes: u64,
    pub is_valid: bool,
    pub issues: Vec<PackageIntegrityIssue>,
}

/// Summary returned after importing a portable project package into a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageImportReport {
    pub project: ProjectSummary,
    pub original_project_id: String,
    pub reassigned_project_id: bool,
    pub imported_photo_count: u32,
    pub missing_photo_count: u32,
    pub imported_asset_count: u32,
    pub export_preset_override_count: u32,
    pub integrity_issues: Vec<PackageIntegrityIssue>,
}

/// Self-contained snapshot of a project ready to be written to a portable package outside any
/// controller lock.
#[derive(Debug, Clone)]
pub struct PackageExportInputs {
    pub manifest: ProjectManifest,
    pub project_dir: Option<PathBuf>,
    pub export_preset_overrides: Vec<ExportPreset>,
}

pub use reader::{
    import_project_package_into_store, import_project_package_into_store_cancellable,
    inspect_project_package,
};
pub use writer::{write_project_package, write_project_package_cancellable};
