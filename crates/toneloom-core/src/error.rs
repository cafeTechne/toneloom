use std::path::PathBuf;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, ToneloomError>;

#[derive(Debug, Error)]
pub enum ToneloomError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Audio decode error for {path}: {message}")]
    AudioDecode { path: PathBuf, message: String },

    #[error("Resampling error: {0}")]
    Resample(String),

    #[error("RIFF/WAV error: {0}")]
    Riff(String),

    #[error("Profile error: {0}")]
    Profile(String),

    #[error("Format parse error ({format}): {message}")]
    FormatParse { format: &'static str, message: String },

    #[error("Catalog database error: {0}")]
    Catalog(#[from] rusqlite::Error),

    #[error("Serialization error: {0}")]
    Serde(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),
}
