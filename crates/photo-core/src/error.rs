use thiserror::Error;

/// Typed errors returned by `photo-core` operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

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
