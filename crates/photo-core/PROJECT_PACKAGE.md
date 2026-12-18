# Portable Project Package Specification (`photo-core`, Milestone 6)

`photo-core` packages any editable project into a self-contained `.photoproject` directory or
`.photoproject.zip` archive so photographers can start on an iPad in the field and continue on
macOS, Windows, or Linux with zero lost edits, selections, captions, or overlay assets.

Code: `src/package/` (`mod.rs` types, `safety.rs` path/symlink validation, `writer.rs` streaming
atomic exporter, `reader.rs` inspector and transactional importer) and `src/controller/package.rs`
(controller APIs).

## 1. Container Layout

Both `.photoproject` directories and `.photoproject.zip` archives share the same portable POSIX
layout:

```text
<ProjectName>.photoproject/   (or root of <ProjectName>.photoproject.zip)
├── manifest.json             # PortableProjectManifest (UTF-8 JSON; Deflated in ZIP)
├── sources/
│   ├── <photo_id>_<name>.dng # Immutable copy of original RAW/JPEG (Stored in ZIP by default)
│   └── <photo_id>_<name>.jpg
└── assets/
    └── <sha256_16>_<name>.png # Placed overlay image deduplicated by full SHA-256 hash
```

- **No local paths leak:** Every `PhotoItem::source_path` in the bundled manifest is rewritten to a
  portable relative `sources/<photo_id>_<safe_name>` path, and every `PlacedImageLayer::asset_path`
  is rewritten to its deduplicated `assets/<sha256_16>_<safe_name>` path.
- **Original files are never modified:** Source photos and overlay assets are read read-only while
  streaming SHA-256 digests in 64 KiB chunks.
- **Asset deduplication:** Multiple layers or photos referencing identical overlay bytes (even via
  different filenames or external paths) store a single file under `assets/` keyed by full SHA-256.
  Re-exporting an imported project strips existing `<16hex>_` prefixes so filenames stay stable.
- **ZIP compression & ZIP64:** `manifest.json` uses `Deflated`; `sources/*` and `assets/*` default
  to `Stored` (already-compressed RAW/JPEG/PNG media, avoiding mobile CPU/battery waste) with
  optional `compress_media = true`. ZIP64 is automatically enabled for entries ≥ 4 GiB.
- **Finder / Files compatibility:** When importing a ZIP produced by compressing a `.photoproject`
  folder in macOS Finder (`MyShoot.photoproject/manifest.json` + `__MACOSX/` + `.DS_Store`), the
  reader detects the single top-level wrapper folder and ignores benign OS metadata entries *only
  after* every raw entry passes path-traversal and symlink checks.

## 2. Manifest Schema (`manifest.json`)

Top-level `PortableProjectManifest`:

| Field | Description |
| --- | --- |
| `schema_version` | Core project schema version (`PROJECT_SCHEMA_VERSION`, currently `1`). |
| `package_format_version` | Portable container format version (`PACKAGE_FORMAT_VERSION`, currently `1`). |
| `created_by_core_version` | Semantic version of `photo-core` that wrote the bundle. |
| `exported_unix_secs` | UTC Unix timestamp when the package was exported. |
| `project` | Complete `ProjectManifest` (project metadata, catalog photos, selects, open tabs & view states, per-photo edit graphs / layer stacks, IPTC metadata, and project preset overrides). |
| `export_preset_overrides` | Project-level export preset overrides plus (by default) workspace built-in overrides and custom presets. |
| `source_files` | `Vec<PackageFileIntegrity>` (`relative_path`, `sha256`, `size_bytes`) for every bundled source photo. |
| `asset_files` | `Vec<PackageFileIntegrity>` (`relative_path`, `sha256`, `size_bytes`) for every deduplicated overlay asset. |

## 3. Integrity & Security Guarantees

### Always Rejected (`CoreError::InvalidPackage` / `CoreError::UnsupportedSchemaVersion`)

Regardless of `PackageIntegrityPolicy`, both `inspect_project_package` and `import_project_package`
reject:

- Path traversal (`..`, `.`), leading `/`, backslashes `\`, Windows drive prefixes (`C:`), NUL or
  control characters in any ZIP entry name or `manifest.json` path field.
- Any file outside `manifest.json`, `sources/<file>`, or `assets/<file>`.
- Symbolic links and special files (checked via Unix `S_IFLNK` mode bits in ZIP headers and
  `symlink_metadata` on directory bundles).
- Duplicate normalized paths inside a ZIP archive (zip-shadowing attacks).
- Oversized `manifest.json` (> 64 MiB), excessive entry counts (> 100,000), or entries exceeding
  their declared `size_bytes` (bounded streaming reads prevent decompression bombs).
- Unsupported `schema_version` or `package_format_version`.

### Missing & Corrupt Media Handling

- **Read-only inspection (`inspect_project_package`):** Verifies every source and asset file's
  presence, byte length, and SHA-256 without modifying the workspace, returning structured
  `PackageIntegrityIssue` records (`MissingSourceFile`, `CorruptSourceFile`, `MissingAssetFile`,
  `CorruptAssetFile`).
- **Transactional import (`import_project_package`):** Stages extracted files into
  `<data_dir>/projects/.import-<uuid>.partial/` with automatic cleanup on drop:
  - `PackageIntegrityPolicy::Strict` (default): any missing or hash-mismatched file fails with
    `CoreError::IntegrityError` and leaves zero partial files or projects in the workspace.
  - `PackageIntegrityPolicy::AllowIncomplete`: imports intact files, deletes/refuses any corrupt
    bytes, marks affected photos `is_missing = true`, and returns all issues in
    `PackageImportReport::integrity_issues`.
- **Project ID conflict resolution (`PackageImportConflictPolicy`):**
  - `CreateCopy` (default): preserves the package's `project.id` in a fresh workspace, or mints a
    new UUID if that ID already exists locally.
  - `ReplaceExisting`: atomically swaps the verified import over the existing project directory
    with rollback on failure.
  - `FailIfExists`: fails without modifying the workspace.

## 4. Verification

- Core & security tests: `cargo test -p photo-core --test milestone6`
- FFI round-trip & integrity test: `cargo test -p photo-ffi ffi_milestone6`
