use std::fs;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use chrono::Utc;
use thiserror::Error;
use uuid::Uuid;

pub const IMAGES_DIR_NAME: &str = "images";
pub const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

#[derive(Debug, Error)]
pub enum ImageStoreError {
    #[error("Unsupported image format: '{0}'")]
    UnsupportedFormat(String),
    #[error("Image data is empty")]
    EmptyImage,
    #[error("Image exceeds 32 MB limit ({0} bytes)")]
    TooLarge(usize),
    #[error("Image file not found: {0}")]
    NotFound(PathBuf),
    #[error("I/O error saving image: {0}")]
    Io(#[from] std::io::Error),
}

pub fn is_supported_image_extension(ext: &str) -> bool {
    let cleaned = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    SUPPORTED_IMAGE_EXTENSIONS.contains(&cleaned.as_str())
}

pub fn is_supported_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_supported_image_extension)
}

pub fn sanitize_alt_text(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(ch, '[' | ']' | '\r' | '\n') {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if ch.is_whitespace() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "image".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn generate_image_filename(cleaned_ext: &str) -> String {
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let id = Uuid::new_v4().simple().to_string();
    format!("img-{stamp}-{}.{cleaned_ext}", &id[..8])
}

fn write_file_atomic(
    images_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<PathBuf, std::io::Error> {
    let dest = images_dir.join(filename);
    let tmp = images_dir.join(format!(".{filename}.{}.tmp", Uuid::new_v4().simple()));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(dest)
}

pub fn save_image_bytes(
    data_dir: &Path,
    bytes: &[u8],
    extension: &str,
) -> Result<String, ImageStoreError> {
    let cleaned_ext = extension.trim().trim_start_matches('.').to_ascii_lowercase();
    if !is_supported_image_extension(&cleaned_ext) {
        return Err(ImageStoreError::UnsupportedFormat(extension.to_owned()));
    }
    if bytes.is_empty() {
        return Err(ImageStoreError::EmptyImage);
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ImageStoreError::TooLarge(bytes.len()));
    }

    let images_dir = data_dir.join(IMAGES_DIR_NAME);
    fs::create_dir_all(&images_dir)?;

    let filename = generate_image_filename(&cleaned_ext);
    write_file_atomic(&images_dir, &filename, bytes)?;

    Ok(format!("{IMAGES_DIR_NAME}/{filename}"))
}

pub fn import_image_file(
    data_dir: &Path,
    source: &Path,
) -> Result<(String, String), ImageStoreError> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !is_supported_image_extension(&ext) {
        return Err(ImageStoreError::UnsupportedFormat(ext));
    }
    if !source.exists() {
        return Err(ImageStoreError::NotFound(source.to_path_buf()));
    }
    let meta = fs::metadata(source)?;
    let len = meta.len() as usize;
    if len == 0 {
        return Err(ImageStoreError::EmptyImage);
    }
    if len > MAX_IMAGE_BYTES {
        return Err(ImageStoreError::TooLarge(len));
    }

    let images_dir = data_dir.join(IMAGES_DIR_NAME);
    fs::create_dir_all(&images_dir)?;

    let filename = generate_image_filename(&ext);
    let dest = images_dir.join(&filename);
    let tmp = images_dir.join(format!(".{filename}.{}.tmp", Uuid::new_v4().simple()));
    if let Err(err) = fs::copy(source, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }

    let alt = source
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_alt_text)
        .unwrap_or_else(|| "image".to_owned());

    Ok((alt, format!("{IMAGES_DIR_NAME}/{filename}")))
}

/// Resolve a Markdown image target into a safe local filesystem path, or `None` for remote URLs
/// and unsafe/invalid paths.
pub fn resolve_image_path(data_dir: &Path, target: &str) -> Option<PathBuf> {
    let trimmed = target.trim();
    let unbracketed = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed)
        .trim();
    if unbracketed.is_empty() {
        return None;
    }

    // Reject remote schemes (local-first privacy)
    let lower = unbracketed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("data:") {
        return None;
    }

    // Managed relative path: `images/<filename>` or `./images/<filename>`
    let rel_candidate = unbracketed.strip_prefix("./").unwrap_or(unbracketed);
    if let Some(rest) = rel_candidate
        .strip_prefix("images/")
        .or_else(|| rel_candidate.strip_prefix("images\\"))
    {
        if rest.is_empty() || rest.contains('/') || rest.contains('\\') {
            return None;
        }
        let p = Path::new(rest);
        let mut comps = p.components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(name)), None) => {
                let candidate = data_dir.join(IMAGES_DIR_NAME).join(name);
                if is_supported_image_file(&candidate) {
                    return Some(candidate);
                }
                return None;
            }
            _ => return None,
        }
    }

    // `file://` URL
    if lower.starts_with("file://") {
        let parsed = url::Url::parse(unbracketed).ok()?;
        let path = parsed.to_file_path().ok()?;
        if is_supported_image_file(&path) {
            return Some(path);
        }
        return None;
    }

    // `~/...` home-relative path
    if let Some(after_tilde) = unbracketed.strip_prefix("~/") {
        let home = dirs::home_dir()?;
        let path = home.join(after_tilde);
        if is_supported_image_file(&path) {
            return Some(path);
        }
        return None;
    }

    // Absolute local path
    let direct = Path::new(unbracketed);
    if direct.is_absolute() && is_supported_image_file(direct) {
        return Some(direct.to_path_buf());
    }

    None
}

pub fn validate_managed_image_filename(filename: &str) -> bool {
    if filename.is_empty() || filename.contains('/') || filename.contains('\\') {
        return false;
    }
    let p = Path::new(filename);
    let mut comps = p.components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    ) && is_supported_image_file(p)
}

/// Extract unique managed image filenames (`img-...png`) referenced via Markdown `![alt](images/...)`.
pub fn extract_managed_image_filenames(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = content.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == b'!' && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b']' && bytes[j] != b'\n' {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    j += 2;
                } else {
                    j += 1;
                }
            }
            if j + 1 < bytes.len() && bytes[j] == b']' && bytes[j + 1] == b'(' {
                let target_start = j + 2;
                let mut k = target_start;
                let mut in_angle = false;
                if k < bytes.len() && bytes[k] == b'<' {
                    in_angle = true;
                }
                while k < bytes.len() && bytes[k] != b'\n' {
                    if in_angle {
                        if bytes[k] == b'>' && k + 1 < bytes.len() && bytes[k + 1] == b')' {
                            k += 1;
                            break;
                        }
                    } else if bytes[k] == b')' {
                        break;
                    }
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b')' {
                    if let Some(target) = content.get(target_start..k) {
                        if let Some(rel) = managed_image_rel_path(target) {
                            if let Some(fname) = rel.strip_prefix("images/") {
                                if !out.iter().any(|existing: &String| existing == fname) {
                                    out.push(fname.to_owned());
                                }
                            }
                        }
                    }
                    i = k + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}
/// Extract a safe managed relative path (`images/<filename>`) if `target` points into `images/`.
pub fn managed_image_rel_path(target: &str) -> Option<String> {
    let trimmed = target.trim();
    let unbracketed = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed)
        .trim();
    let rel_candidate = unbracketed.strip_prefix("./").unwrap_or(unbracketed);
    let rest = rel_candidate
        .strip_prefix("images/")
        .or_else(|| rel_candidate.strip_prefix("images\\"))?;
    if rest.is_empty() || rest.contains('/') || rest.contains('\\') {
        return None;
    }
    let p = Path::new(rest);
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) if is_supported_image_file(p) => {
            Some(format!("{IMAGES_DIR_NAME}/{rest}"))
        }
        _ => None,
    }
}

pub fn format_image_markdown(alt: &str, target: &str) -> String {
    let clean_alt = sanitize_alt_text(alt);
    let trimmed = target.trim();
    if trimmed.contains([' ', '\t', '(', ')']) {
        format!("![{clean_alt}](<{trimmed}>)")
    } else {
        format!("![{clean_alt}]({trimmed})")
    }
}

fn clamp_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Insert one or more Markdown image lines cleanly on their own line(s) at the cursor/selection
/// and place the caret on the line directly below so the live preview immediately renders.
pub fn insert_image_markdown(
    content: &str,
    cursor_byte: usize,
    selection: Option<(usize, usize)>,
    markdown: &str,
) -> (String, usize) {
    let (start, end) = match selection {
        Some((a, b)) => (
            clamp_boundary(content, a.min(b)),
            clamp_boundary(content, a.max(b)),
        ),
        None => {
            let c = clamp_boundary(content, cursor_byte);
            (c, c)
        }
    };

    let before = &content[..start];
    let after = &content[end..];

    let mut out = String::with_capacity(content.len() + markdown.len() + 4);
    out.push_str(before);
    if !before.is_empty() && !before.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(markdown);

    let next_cursor = if after.starts_with('\n') {
        out.push_str(after);
        // Move caret past the existing newline onto the line below the image
        out.len() - after.len() + 1
    } else {
        out.push('\n');
        let cur = out.len();
        out.push_str(after);
        cur
    };

    (out, next_cursor)
}

/// Remove a Markdown image range from `content`, collapsing its line cleanly when the image was
/// the only content on that line.
pub fn remove_image_markdown(content: &str, range: Range<usize>) -> (String, usize) {
    if range.start >= range.end || range.end > content.len() {
        return (content.to_owned(), clamp_boundary(content, range.start));
    }
    let start = clamp_boundary(content, range.start);
    let end = clamp_boundary(content, range.end);

    let line_start = content[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = content[end..]
        .find('\n')
        .map_or(content.len(), |rel| end + rel);

    let before_on_line = content[line_start..start].trim();
    let after_on_line = content[end..line_end].trim();

    if before_on_line.is_empty() && after_on_line.is_empty() {
        // Image occupied the entire line — drop the whole line cleanly
        if line_end < content.len() {
            let mut out = String::with_capacity(content.len() - (line_end - line_start + 1));
            out.push_str(&content[..line_start]);
            out.push_str(&content[line_end + 1..]);
            (out, line_start)
        } else if line_start > 0 {
            let out = content[..line_start - 1].to_owned();
            (out, line_start - 1)
        } else {
            (String::new(), 0)
        }
    } else {
        let mut out = String::with_capacity(content.len() - (end - start));
        out.push_str(&content[..start]);
        out.push_str(&content[end..]);
        (out, start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_resolves_managed_images_safely() {
        let dir = std::env::temp_dir().join(format!("rustnotes-img-test-{}", Uuid::new_v4()));
        let fake_png = b"\x89PNG\r\n\x1a\nfake-image-bytes";
        let rel = save_image_bytes(&dir, fake_png, "png").unwrap();
        assert!(rel.starts_with("images/img-"));
        assert!(rel.ends_with(".png"));

        let resolved = resolve_image_path(&dir, &rel).unwrap();
        assert!(resolved.exists());
        assert_eq!(fs::read(&resolved).unwrap(), fake_png);

        // Reject path traversal & remote URLs
        assert_eq!(resolve_image_path(&dir, "images/../notes.db"), None);
        assert_eq!(resolve_image_path(&dir, "images/sub/a.png"), None);
        assert_eq!(
            resolve_image_path(&dir, "https://example.com/pic.png"),
            None
        );
        assert_eq!(resolve_image_path(&dir, "images/secret.txt"), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_existing_image_file_with_clean_alt_text() {
        let dir = std::env::temp_dir().join(format!("rustnotes-img-import-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("My [Screenshot] 01.PNG");
        fs::write(&src, b"\x89PNG\r\n\x1a\npayload").unwrap();

        let (alt, rel) = import_image_file(&dir, &src).unwrap();
        assert_eq!(alt, "My Screenshot 01");
        assert!(rel.starts_with("images/img-"));
        assert!(rel.ends_with(".png"));
        assert!(resolve_image_path(&dir, &rel).unwrap().exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inserts_and_removes_image_markdown_cleanly() {
        let md = format_image_markdown("screenshot", "images/img-1.png");
        assert_eq!(md, "![screenshot](images/img-1.png)");

        // Insert at end of non-empty line -> adds newline before and after, caret below
        let (out, cur) = insert_image_markdown("Hello world", 11, None, &md);
        assert_eq!(out, "Hello world\n![screenshot](images/img-1.png)\n");
        assert_eq!(cur, out.len());

        // Insert into empty note
        let (out2, cur2) = insert_image_markdown("", 0, None, &md);
        assert_eq!(out2, "![screenshot](images/img-1.png)\n");
        assert_eq!(cur2, out2.len());

        // Remove whole-line image collapses the line cleanly
        let img_start = "Hello world\n".len();
        let img_end = img_start + md.len();
        let (removed, rem_cur) = remove_image_markdown(&out, img_start..img_end);
        assert_eq!(removed, "Hello world\n");
        assert_eq!(rem_cur, img_start);
    }
}
