use thiserror::Error;

#[derive(Debug, Error)]
pub enum M3InM2Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("tag error: {0}")]
    Tag(#[from] mandrake_common::M2Error),
    #[error("invalid m3m2 manifest: {0}")]
    ManifestParse(String),
    #[error("invalid m3m2 balance overlay: {0}")]
    BalanceParse(String),
    #[error("Myth III assets not found: {0}")]
    AssetNotFound(String),
    #[error("Myth III map not found: {0}")]
    MapNotFound(String),
    #[error("invalid Myth III mesh: {0}")]
    InvalidMesh(String),
    #[error("Myth III MP asset import failed: {0}")]
    ImportError(String),
}

pub type Result<T> = std::result::Result<T, M3InM2Error>;
