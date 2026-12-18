//! Security, path-traversal, symlink, and container-detection helpers for portable packages.

use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::error::CoreError;
use crate::package::PackageFormat;

const UNIX_FILE_TYPE_MASK: u32 = 0o170000;
const UNIX_SYMLINK_MODE: u32 = 0o120000;
const UNIX_REGULAR_FILE_MODE: u32 = 0o100000;
const UNIX_DIRECTORY_MODE: u32 = 0o040000;

/// Maximum filename length (bytes) generated for bundled source/asset files.
const MAX_BUNDLE_FILENAME_BYTES: usize = 180;

/// Validates a raw archive entry name BEFORE any normalization or wrapper-prefix stripping.
///
/// Rejects empty paths, NUL/control characters, backslashes (`\`), leading slashes (`/`),
/// Windows drive prefixes (`C:`), and `.` or `..` traversal components.
pub fn validate_raw_archive_entry_name(raw: &str) -> Result<(), CoreError> {
    if raw.is_empty() {
        return Err(CoreError::InvalidPackage(
            "archive contains an empty entry path".to_string(),
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(CoreError::InvalidPackage(format!(
            "archive contains absolute entry path: '{raw}'"
        )));
    }
    if raw.contains('\\') {
        return Err(CoreError::InvalidPackage(format!(
            "archive contains unsafe backslash path separator: '{raw}'"
        )));
    }
    if raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(CoreError::InvalidPackage(format!(
            "archive contains control characters in entry path: '{raw}'"
        )));
    }

    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(CoreError::InvalidPackage(format!(
            "archive contains invalid root entry path: '{raw}'"
        )));
    }

    for (idx, segment) in trimmed.split('/').enumerate() {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(CoreError::InvalidPackage(format!(
                "archive contains unsafe path traversal component in '{raw}'"
            )));
        }
        // Reject Windows drive letters like `C:` or `C:foo`.
        if idx == 0 && segment.len() >= 2 {
            let bytes = segment.as_bytes();
            if bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                return Err(CoreError::InvalidPackage(format!(
                    "archive contains Windows drive-prefixed path: '{raw}'"
                )));
            }
        }
    }

    Ok(())
}

/// Validates a portable bundle relative path inside `manifest.json` (`sources/<file>` or
/// `assets/<file>`). Rejects traversal, nested subdirectories, absolute paths, and unsafe names.
pub fn validate_bundle_relative_path(
    rel: &str,
    required_dir: &str,
) -> Result<String, CoreError> {
    validate_raw_archive_entry_name(rel)?;
    if rel.ends_with('/') {
        return Err(CoreError::InvalidPackage(format!(
            "bundle path must name a file, not a directory: '{rel}'"
        )));
    }
    let mut parts = rel.split('/');
    let Some(dir) = parts.next() else {
        return Err(CoreError::InvalidPackage(format!(
            "invalid bundle relative path: '{rel}'"
        )));
    };
    let Some(file) = parts.next() else {
        return Err(CoreError::InvalidPackage(format!(
            "bundle path '{rel}' must be inside '{required_dir}/'"
        )));
    };
    if parts.next().is_some() {
        return Err(CoreError::InvalidPackage(format!(
            "nested subdirectories are not allowed in bundle path '{rel}'"
        )));
    }
    if dir != required_dir {
        return Err(CoreError::InvalidPackage(format!(
            "bundle path '{rel}' must reside under '{required_dir}/'"
        )));
    }
    if file.is_empty() || file == "." || file == ".." || file.starts_with('.') {
        return Err(CoreError::InvalidPackage(format!(
            "unsafe filename in bundle path '{rel}'"
        )));
    }
    Ok(rel.to_string())
}

/// Validates that `hex` is a 64-character hexadecimal SHA-256 digest and returns lowercase hex.
pub fn validate_sha256_hex(hex: &str) -> Result<String, CoreError> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CoreError::InvalidPackage(format!(
            "invalid SHA-256 digest in bundle manifest: '{hex}'"
        )));
    }
    Ok(hex.to_ascii_lowercase())
}

/// Validates a project ID inside an imported manifest to ensure it is safe as a directory name.
pub fn validate_bundle_project_id(project_id: &str) -> Result<(), CoreError> {
    if project_id.is_empty()
        || project_id.len() > 128
        || project_id == "."
        || project_id == ".."
        || project_id.starts_with('.')
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
        || project_id.chars().any(|c| c == '\0' || c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(CoreError::InvalidPackage(format!(
            "unsafe project id in bundle manifest: '{project_id}'"
        )));
    }
    Ok(())
}

/// Checks `symlink_metadata` on `path` and rejects symbolic links.
pub fn ensure_not_symlink(path: &Path) -> Result<Metadata, CoreError> {
    let meta = std::fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CoreError::NotFound(format!("path not found: {}", path.display()))
        } else {
            CoreError::from(err)
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(CoreError::InvalidPackage(format!(
            "symbolic links are not permitted in project packages: {}",
            path.display()
        )));
    }
    Ok(meta)
}

/// Rejects ZIP entries carrying Unix symlink or special-file mode bits.
pub fn ensure_zip_entry_not_symlink<R: Read>(
    entry: &zip::read::ZipFile<'_, R>,
) -> Result<(), CoreError> {
    if let Some(mode) = entry.unix_mode() {
        let file_type = mode & UNIX_FILE_TYPE_MASK;
        if file_type == UNIX_SYMLINK_MODE {
            return Err(CoreError::InvalidPackage(format!(
                "archive contains disallowed symbolic link entry: '{}'",
                entry.name()
            )));
        }
        // If explicit Unix file type bits are present, allow only regular files or directories.
        if file_type != 0 && file_type != UNIX_REGULAR_FILE_MODE && file_type != UNIX_DIRECTORY_MODE
        {
            return Err(CoreError::InvalidPackage(format!(
                "archive contains disallowed special file entry: '{}'",
                entry.name()
            )));
        }
    }
    Ok(())
}

/// Returns `true` for harmless OS Finder metadata entries (checked only AFTER path safety).
pub fn is_benign_os_metadata_entry(raw_name: &str) -> bool {
    let trimmed = raw_name.trim_end_matches('/');
    if trimmed == "__MACOSX" || trimmed.starts_with("__MACOSX/") {
        return true;
    }
    if trimmed == ".DS_Store" || trimmed.ends_with("/.DS_Store") {
        return true;
    }
    if let Some(file_name) = trimmed.rsplit('/').next() {
        if file_name.starts_with("._") {
            return true;
        }
    }
    false
}

/// Strips an existing leading `<16-hex>_` hash prefix from an asset filename so repeated
/// export/import cycles do not grow filenames indefinitely.
pub fn strip_hash_prefix(file_name: &str) -> &str {
    let bytes = file_name.as_bytes();
    if bytes.len() > 17
        && bytes[16] == b'_'
        && bytes[..16].iter().all(|b| b.is_ascii_hexdigit())
    {
        &file_name[17..]
    } else {
        file_name
    }
}

/// Produces a safe, cross-platform single filename segment for `sources/` or `assets/`.
pub fn sanitize_bundle_filename(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim_end_matches([' ', '.']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return fallback.to_string();
    }
    if trimmed.len() <= MAX_BUNDLE_FILENAME_BYTES {
        return trimmed.to_string();
    }
    // Preserve extension while truncating stem to UTF-8 char boundary.
    let (stem, ext) = match trimmed.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 16 => (s, Some(e)),
        _ => (trimmed, None),
    };
    let ext_len = ext.map(|e| e.len() + 1).unwrap_or(0);
    let max_stem = MAX_BUNDLE_FILENAME_BYTES.saturating_sub(ext_len).max(1);
    let mut cut = max_stem.min(stem.len());
    while cut > 0 && !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    let truncated_stem = if cut == 0 { fallback } else { &stem[..cut] };
    match ext {
        Some(e) => format!("{truncated_stem}.{e}"),
        None => truncated_stem.to_string(),
    }
}

/// Detects whether `path` is a `.photoproject` directory bundle or a `.photoproject.zip` archive.
pub fn detect_package_format(path: &Path) -> Result<PackageFormat, CoreError> {
    let meta = ensure_not_symlink(path)?;
    if meta.is_dir() {
        return Ok(PackageFormat::Directory);
    }
    if !meta.is_file() {
        return Err(CoreError::InvalidPackage(format!(
            "package path is neither a regular file nor a directory: {}",
            path.display()
        )));
    }

    let mut file = File::open(path)?;
    let mut magic = [0u8; 4];
    let n = file.read(&mut magic)?;
    if n < 4
        || !(magic == [b'P', b'K', 0x03, 0x04]
            || magic == [b'P', b'K', 0x05, 0x06]
            || magic == [b'P', b'K', 0x07, 0x08])
    {
        return Err(CoreError::InvalidPackage(format!(
            "file is not a valid ZIP project package: {}",
            path.display()
        )));
    }
    Ok(PackageFormat::ZipArchive)
}

/// Returns `true` if `candidate` is equal to or inside `ancestor` (lexical + canonical check).
pub fn is_descendant_path(candidate: &Path, ancestor: &Path) -> bool {
    let norm_ancestor = canonicalize_or_lexical(ancestor);
    let norm_candidate = canonicalize_or_lexical(candidate);
    norm_candidate == norm_ancestor || norm_candidate.starts_with(&norm_ancestor)
}

fn canonicalize_or_lexical(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    // Canonicalize the deepest existing ancestor, then append remaining components.
    let mut existing = path.to_path_buf();
    let mut tail = Vec::new();
    while !existing.exists() {
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        } else {
            break;
        }
        if !existing.pop() {
            break;
        }
    }
    let mut base = std::fs::canonicalize(&existing).unwrap_or(existing);
    for comp in tail.into_iter().rev() {
        base.push(comp);
    }
    // Clean any lexical `.` or `..`.
    let mut cleaned = PathBuf::new();
    for comp in base.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                cleaned.pop();
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    cleaned
}
