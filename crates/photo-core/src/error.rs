use std::io::ErrorKind;

use thiserror::Error;

/// Typed errors returned by `photo-core` operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(std::io::Error),

    #[error("Disk full or storage quota exceeded: {0}")]
    DiskFull(String),

    #[error("Permission denied: {0}")]
    PermissionDenied(String),

    #[error("Missing source file: {path}")]
    MissingSourceFile { path: String },

    #[error("Missing overlay asset: {path}")]
    MissingOverlayAsset { path: String },

    #[error("Unsupported camera RAW format: {0}")]
    UnsupportedRaw(String),

    #[error("Invalid export preset: {0}")]
    InvalidPreset(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("No active project is currently open")]
    NoActiveProject,

    #[error("Unsupported project schema version {found} (supported: {supported})")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },

    #[error("Image decode error: {0}")]
    Decode(String),

    #[error("Invalid project package: {0}")]
    InvalidPackage(String),

    #[error("Integrity error: {0}")]
    IntegrityError(String),

    #[error("Operation cancelled")]
    Cancelled,
}

impl From<std::io::Error> for CoreError {
    fn from(err: std::io::Error) -> Self {
        if is_disk_full_io_error(&err) {
            return Self::DiskFull(err.to_string());
        }
        if err.kind() == ErrorKind::PermissionDenied {
            return Self::PermissionDenied(err.to_string());
        }
        Self::Io(err)
    }
}

/// Returns `true` when `err` represents an out-of-space / storage-quota condition across
/// macOS, Linux, iOS, Android, and Windows.
pub fn is_disk_full_io_error(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::StorageFull {
        return true;
    }
    match err.raw_os_error() {
        // Unix ENOSPC (28), Linux EDQUOT (122), macOS/iOS EDQUOT (69),
        // Windows ERROR_HANDLE_DISK_FULL (39) & ERROR_DISK_FULL (112).
        #[cfg(unix)]
        Some(28 | 69 | 122) => true,
        #[cfg(windows)]
        Some(39 | 112) => true,
        _ => false,
    }
}
