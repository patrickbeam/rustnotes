use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;
use uuid::Uuid;

pub const SUPPORTED_OCR_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp"];

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("Unsupported image format: '{0}' (supported: jpg, jpeg, png, gif, webp, bmp)")]
    UnsupportedFormat(String),
    #[error("Image file not found: {0}")]
    FileNotFound(PathBuf),
    #[error("Local OCR requires 'tesseract' to be installed and available on PATH")]
    TesseractNotFound,
    #[error("Tesseract OCR failed: {0}")]
    ExecutionFailed(String),
    #[error("I/O error during OCR: {0}")]
    Io(#[from] std::io::Error),
}

pub fn is_supported_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(is_supported_extension)
        .unwrap_or(false)
}

fn is_supported_extension(ext: &str) -> bool {
    let cleaned = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    SUPPORTED_OCR_EXTENSIONS.contains(&cleaned.as_str())
}

pub fn ocr_image_file(path: &Path) -> Result<String, OcrError> {
    if !is_supported_image_path(path) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_owned();
        return Err(OcrError::UnsupportedFormat(ext));
    }

    if !path.exists() {
        return Err(OcrError::FileNotFound(path.to_path_buf()));
    }

    let output = Command::new("tesseract")
        .arg(path)
        .arg("stdout")
        .output()
        .map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                OcrError::TesseractNotFound
            } else {
                OcrError::Io(err)
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(OcrError::ExecutionFailed(if stderr.is_empty() {
            format!("exited with status {}", output.status)
        } else {
            stderr
        }));
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok(text)
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn ocr_image_bytes(bytes: &[u8], extension: &str) -> Result<String, OcrError> {
    let cleaned_ext = extension.trim().trim_start_matches('.').to_ascii_lowercase();
    if !is_supported_extension(&cleaned_ext) {
        return Err(OcrError::UnsupportedFormat(extension.to_owned()));
    }

    let temp_path =
        std::env::temp_dir().join(format!("rustnotes-ocr-{}.{}", Uuid::new_v4(), cleaned_ext));
    fs::write(&temp_path, bytes)?;
    let _guard = TempFileGuard(temp_path.clone());

    ocr_image_file(&temp_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_image_path_checks_extensions_case_insensitively() {
        assert!(is_supported_image_path(Path::new("photo.jpg")));
        assert!(is_supported_image_path(Path::new("photo.JPEG")));
        assert!(is_supported_image_path(Path::new("/tmp/shot.Png")));
        assert!(is_supported_image_path(Path::new("anim.gif")));
        assert!(is_supported_image_path(Path::new("shot.webp")));
        assert!(is_supported_image_path(Path::new("shot.WEBP")));
        assert!(is_supported_image_path(Path::new("scan.bmp")));
        assert!(is_supported_image_path(Path::new("scan.BMP")));
        assert!(!is_supported_image_path(Path::new("doc.pdf")));
        assert!(!is_supported_image_path(Path::new("notes.txt")));
        assert!(!is_supported_image_path(Path::new("no_extension")));
    }

    #[test]
    fn ocr_rejects_unsupported_format_and_missing_files() {
        let err = ocr_image_file(Path::new("/tmp/not-an-image.txt")).unwrap_err();
        assert!(matches!(err, OcrError::UnsupportedFormat(_)));

        let missing = std::env::temp_dir().join(format!("missing-{}.png", Uuid::new_v4()));
        let err = ocr_image_file(&missing).unwrap_err();
        assert!(matches!(err, OcrError::FileNotFound(_)));

        let err = ocr_image_bytes(b"fake", "txt").unwrap_err();
        assert!(matches!(err, OcrError::UnsupportedFormat(_)));
        let err = ocr_image_bytes(b"fake", "pdf").unwrap_err();
        assert!(matches!(err, OcrError::UnsupportedFormat(_)));
    }
}
