use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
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
    if filename.is_empty() || filename.len() > 255 || filename.contains("..") {
        return false;
    }
    let bytes = filename.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    let Some((stem, ext)) = filename.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty()
        || stem.len() > 250
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b' ' | b'(' | b')' | b'-'))
    {
        return false;
    }
    if !ext.bytes().all(|b| b.is_ascii_alphabetic()) || !is_supported_image_extension(ext) {
        return false;
    }
    let p = Path::new(filename);
    let mut comps = p.components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    )
}

/// Save bytes under a specific managed image filename (`images/<filename>`) atomically.
pub fn save_managed_image_bytes(
    data_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<PathBuf, ImageStoreError> {
    if !validate_managed_image_filename(filename) {
        return Err(ImageStoreError::UnsupportedFormat(filename.to_owned()));
    }
    if bytes.is_empty() {
        return Err(ImageStoreError::EmptyImage);
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ImageStoreError::TooLarge(bytes.len()));
    }

    let images_dir = data_dir.join(IMAGES_DIR_NAME);
    fs::create_dir_all(&images_dir)?;

    Ok(write_file_atomic(&images_dir, filename, bytes)?)
}

/// Delete unreferenced managed image files inside `data_dir/images/`.
///
/// Only regular files whose filenames pass `validate_managed_image_filename` and are not in
/// `keep_filenames` are deleted. Subdirectories, `.tmp` files, and unrelated files are untouched.
pub fn cleanup_orphan_images(data_dir: &Path, keep_filenames: &HashSet<String>) -> usize {
    let images_dir = data_dir.join(IMAGES_DIR_NAME);
    let Ok(entries) = fs::read_dir(&images_dir) else {
        return 0;
    };
    let mut deleted = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !validate_managed_image_filename(&name) {
            continue;
        }
        if keep_filenames.contains(&name) {
            continue;
        }
        if fs::remove_file(entry.path()).is_ok() {
            deleted += 1;
        }
    }
    deleted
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

const PROBE_INITIAL_BYTES: usize = 4096;
const JPEG_MAX_SEGMENTS: usize = 256;

/// Fast header-only image dimension probe (no full pixel decode).
///
/// Supports PNG, GIF, BMP, JPEG (including large APP/EXIF segments and EXIF orientation),
/// WebP (VP8, VP8L, VP8X), and SVG (`width`/`height`/`viewBox`).
pub fn probe_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; PROBE_INITIAL_BYTES];
    let n = read_up_to(&mut file, &mut buf)?;
    let header = &buf[..n];

    if let Some(dims) = probe_png(header)
        .or_else(|| probe_gif(header))
        .or_else(|| probe_bmp(header))
        .or_else(|| probe_webp(header))
    {
        return Some(dims);
    }

    if header.len() >= 2 && header[0] == 0xFF && header[1] == 0xD8 {
        return probe_jpeg_with_file(header, &mut file);
    }

    probe_svg(header)
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> Option<usize> {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(total)
}

fn probe_png(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

fn probe_gif(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return None;
    }
    let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    (w > 0 && h > 0).then_some((w, h))
}

fn probe_bmp(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 22 || &bytes[..2] != b"BM" {
        return None;
    }
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size == 12 {
        let w = u16::from_le_bytes([bytes[18], bytes[19]]) as u32;
        let h = u16::from_le_bytes([bytes[20], bytes[21]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    if dib_size >= 16 && bytes.len() >= 26 {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        let abs_h = h.unsigned_abs();
        if w > 0 && abs_h > 0 {
            return Some((w as u32, abs_h));
        }
    }
    None
}

fn probe_webp(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " => {
            if bytes.len() < 30 {
                return None;
            }
            // Keyframe bit (bit 0 of byte 20) must be 0, followed by VP8 start code 9d 01 2a.
            if (bytes[20] & 1) != 0 || bytes[23..26] != [0x9d, 0x01, 0x2a] {
                return None;
            }
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let w = (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16)) + 1;
            let h = (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16)) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

fn is_jpeg_sof(marker: u8) -> bool {
    matches!(
        marker,
        0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
    )
}

fn parse_tiff_exif_swaps_axes(tiff: &[u8]) -> bool {
    if tiff.len() < 8 {
        return false;
    }
    let little_endian = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return false,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let slice = tiff.get(off..off + 2)?;
        Some(if little_endian {
            u16::from_le_bytes([slice[0], slice[1]])
        } else {
            u16::from_be_bytes([slice[0], slice[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let slice = tiff.get(off..off + 4)?;
        Some(if little_endian {
            u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
        } else {
            u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]])
        })
    };
    if read_u16(2) != Some(42) {
        return false;
    }
    let ifd_offset = match read_u32(4) {
        Some(o) => o as usize,
        None => return false,
    };
    let count = match read_u16(ifd_offset) {
        Some(c) => (c as usize).min(128),
        None => return false,
    };
    for i in 0..count {
        let entry = match ifd_offset.checked_add(2).and_then(|v| v.checked_add(i * 12)) {
            Some(e) => e,
            None => return false,
        };
        if read_u16(entry) == Some(0x0112) {
            let orient = read_u16(entry + 8).unwrap_or(1);
            return matches!(orient, 5..=8);
        }
    }
    false
}

fn probe_jpeg_with_file(initial: &[u8], file: &mut File) -> Option<(u32, u32)> {
    let mut pos: usize = 2;
    let mut swaps_axes = false;
    let mut segments_seen = 0usize;

    // Fast path: scan inside the already-read initial header buffer.
    while pos < initial.len() && segments_seen < JPEG_MAX_SEGMENTS {
        while pos < initial.len() && initial[pos] != 0xFF {
            pos += 1;
        }
        while pos < initial.len() && initial[pos] == 0xFF {
            pos += 1;
        }
        if pos >= initial.len() {
            break;
        }
        let marker = initial[pos];
        pos += 1;
        segments_seen += 1;

        if matches!(marker, 0xD0..=0xD7 | 0xD8 | 0x01) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA || marker == 0x00 {
            return None;
        }
        if pos + 2 > initial.len() {
            return probe_jpeg_seek(file, (pos - 2) as u64, swaps_axes, segments_seen);
        }
        let seg_len = u16::from_be_bytes([initial[pos], initial[pos + 1]]) as usize;
        if seg_len < 2 {
            return None;
        }
        let payload_start = pos + 2;
        let next_pos = pos + seg_len;

        if is_jpeg_sof(marker) {
            if seg_len < 7 {
                return None;
            }
            if payload_start + 5 > initial.len() {
                return probe_jpeg_seek(file, (pos - 2) as u64, swaps_axes, segments_seen);
            }
            let h = u16::from_be_bytes([initial[payload_start + 1], initial[payload_start + 2]])
                as u32;
            let w = u16::from_be_bytes([initial[payload_start + 3], initial[payload_start + 4]])
                as u32;
            if w == 0 || h == 0 {
                return None;
            }
            return Some(if swaps_axes { (h, w) } else { (w, h) });
        }

        if marker == 0xE1 && !swaps_axes {
            let avail_end = next_pos.min(initial.len());
            if let Some(payload) = initial.get(payload_start..avail_end) {
                if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                    swaps_axes = parse_tiff_exif_swaps_axes(tiff);
                }
            }
        }

        if next_pos > initial.len() {
            return probe_jpeg_seek(file, next_pos as u64, swaps_axes, segments_seen);
        }
        pos = next_pos;
    }

    if initial.len() == PROBE_INITIAL_BYTES && segments_seen < JPEG_MAX_SEGMENTS {
        return probe_jpeg_seek(file, pos as u64, swaps_axes, segments_seen);
    }
    None
}

fn probe_jpeg_seek(
    file: &mut File,
    start_offset: u64,
    mut swaps_axes: bool,
    mut segments_seen: usize,
) -> Option<(u32, u32)> {
    file.seek(SeekFrom::Start(start_offset)).ok()?;
    let mut byte = [0u8; 1];

    while segments_seen < JPEG_MAX_SEGMENTS {
        // Seek to next 0xFF marker prefix.
        loop {
            if file.read_exact(&mut byte).is_err() {
                return None;
            }
            if byte[0] == 0xFF {
                break;
            }
        }
        // Skip fill 0xFF bytes.
        let marker = loop {
            if file.read_exact(&mut byte).is_err() {
                return None;
            }
            if byte[0] != 0xFF {
                break byte[0];
            }
        };
        segments_seen += 1;

        if matches!(marker, 0xD0..=0xD7 | 0xD8 | 0x01) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA || marker == 0x00 {
            return None;
        }

        let mut len_buf = [0u8; 2];
        file.read_exact(&mut len_buf).ok()?;
        let seg_len = u16::from_be_bytes(len_buf) as usize;
        if seg_len < 2 {
            return None;
        }
        let payload_len = seg_len - 2;

        if is_jpeg_sof(marker) {
            if payload_len < 5 {
                return None;
            }
            let mut sof = [0u8; 5];
            file.read_exact(&mut sof).ok()?;
            let h = u16::from_be_bytes([sof[1], sof[2]]) as u32;
            let w = u16::from_be_bytes([sof[3], sof[4]]) as u32;
            if w == 0 || h == 0 {
                return None;
            }
            return Some(if swaps_axes { (h, w) } else { (w, h) });
        }

        if marker == 0xE1 && !swaps_axes && payload_len >= 14 {
            let read_len = payload_len.min(512);
            let mut exif_buf = vec![0u8; read_len];
            file.read_exact(&mut exif_buf).ok()?;
            if let Some(tiff) = exif_buf.strip_prefix(b"Exif\0\0") {
                swaps_axes = parse_tiff_exif_swaps_axes(tiff);
            }
            let rem = payload_len - read_len;
            if rem > 0 {
                file.seek(SeekFrom::Current(rem as i64)).ok()?;
            }
        } else if payload_len > 0 {
            file.seek(SeekFrom::Current(payload_len as i64)).ok()?;
        }
    }
    None
}

#[derive(Clone, Copy, Debug)]
enum SvgLen {
    Abs(f32),
    Pct(f32),
}

fn parse_svg_length(raw: &str) -> Option<SvgLen> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(num_str) = s.strip_suffix('%') {
        let v: f32 = num_str.trim().parse().ok()?;
        return (v.is_finite() && v > 0.0).then_some(SvgLen::Pct(v / 100.0));
    }
    let (num_str, factor) = if let Some(n) = s.strip_suffix("px") {
        (n, 1.0_f32)
    } else if let Some(n) = s.strip_suffix("pt") {
        (n, 96.0 / 72.0)
    } else if let Some(n) = s.strip_suffix("pc") {
        (n, 16.0)
    } else if let Some(n) = s.strip_suffix("in") {
        (n, 96.0)
    } else if let Some(n) = s.strip_suffix("cm") {
        (n, 96.0 / 2.54)
    } else if let Some(n) = s.strip_suffix("mm") {
        (n, 96.0 / 25.4)
    } else if let Some(n) = s.strip_suffix('q').or_else(|| s.strip_suffix('Q')) {
        (n, 96.0 / 101.6)
    } else {
        (s, 1.0)
    };
    let v: f32 = num_str.trim().parse().ok()?;
    let px = v * factor;
    (px.is_finite() && px > 0.0).then_some(SvgLen::Abs(px))
}

fn parse_svg_viewbox(raw: &str) -> Option<(f32, f32)> {
    let mut nums = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f32>().ok());
    let _min_x = nums.next()??;
    let _min_y = nums.next()??;
    let vw = nums.next()??;
    let vh = nums.next()??;
    (vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0).then_some((vw, vh))
}

fn extract_svg_open_tag(text: &str) -> Option<&str> {
    let s = text.trim_start_matches('\u{feff}');
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rel = s[i..].find('<')?;
        i += rel;
        if s[i..].starts_with("<!--") {
            let end = s[i + 4..].find("-->")?;
            i += 4 + end + 3;
            continue;
        }
        if s[i..].starts_with("<?") {
            let end = s[i + 2..].find("?>")?;
            i += 2 + end + 2;
            continue;
        }
        if s[i..].starts_with("<!") {
            let end = s[i + 2..].find('>')?;
            i += 2 + end + 1;
            continue;
        }
        // Check for `<svg` (or `<prefix:svg`? Standard `<svg` followed by whitespace, `/`, or `>`).
        let after_lt = &s[i + 1..];
        let tag_rest = after_lt
            .strip_prefix("svg")
            .or_else(|| after_lt.strip_prefix("SVG"));
        if let Some(rest) = tag_rest {
            let next_ok = rest.as_bytes().first().is_some_and(|b| {
                b.is_ascii_whitespace() || *b == b'>' || *b == b'/'
            });
            if next_ok {
                // Find the matching `>` outside of quotes.
                let attr_start = i + 4;
                let mut j = attr_start;
                let mut quote: Option<u8> = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    match quote {
                        Some(q) if b == q => quote = None,
                        Some(_) => {}
                        None if b == b'"' || b == b'\'' => quote = Some(b),
                        None if b == b'>' => return Some(&s[attr_start..j]),
                        None => {}
                    }
                    j += 1;
                }
                return None;
            }
        }
        // First non-comment/PI/DOCTYPE element is not `<svg`.
        return None;
    }
    None
}

fn probe_svg(bytes: &[u8]) -> Option<(u32, u32)> {
    // Reject obvious binary files quickly.
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let attrs = extract_svg_open_tag(text)?;

    let mut width_len: Option<SvgLen> = None;
    let mut height_len: Option<SvgLen> = None;
    let mut view_box: Option<(f32, f32)> = None;

    let ab = attrs.as_bytes();
    let mut i = 0;
    while i < ab.len() {
        while i < ab.len() && (ab[i].is_ascii_whitespace() || ab[i] == b'/') {
            i += 1;
        }
        if i >= ab.len() {
            break;
        }
        let name_start = i;
        while i < ab.len() && !ab[i].is_ascii_whitespace() && ab[i] != b'=' && ab[i] != b'/' {
            i += 1;
        }
        let name = &attrs[name_start..i];
        while i < ab.len() && ab[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= ab.len() || ab[i] != b'=' {
            continue;
        }
        i += 1;
        while i < ab.len() && ab[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= ab.len() {
            break;
        }
        let val = if ab[i] == b'"' || ab[i] == b'\'' {
            let q = ab[i];
            i += 1;
            let val_start = i;
            while i < ab.len() && ab[i] != q {
                i += 1;
            }
            let v = &attrs[val_start..i];
            if i < ab.len() {
                i += 1;
            }
            v
        } else {
            let val_start = i;
            while i < ab.len() && !ab[i].is_ascii_whitespace() {
                i += 1;
            }
            &attrs[val_start..i]
        };

        if name == "width" {
            width_len = parse_svg_length(val);
        } else if name == "height" {
            height_len = parse_svg_length(val);
        } else if name.eq_ignore_ascii_case("viewBox") {
            view_box = parse_svg_viewbox(val);
        }
    }

    let eff_w = match width_len {
        Some(SvgLen::Abs(w)) => Some(w),
        Some(SvgLen::Pct(p)) => Some(view_box.map_or(300.0 * p, |(vw, _)| vw * p)),
        None => None,
    };
    let eff_h = match height_len {
        Some(SvgLen::Abs(h)) => Some(h),
        Some(SvgLen::Pct(p)) => Some(view_box.map_or(150.0 * p, |(_, vh)| vh * p)),
        None => None,
    };
    let (w, h) = match (eff_w, eff_h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, view_box.map_or(150.0, |(vw, vh)| w * (vh / vw))),
        (None, Some(h)) => (view_box.map_or(300.0, |(vw, vh)| h * (vw / vh)), h),
        (None, None) => view_box.unwrap_or((300.0, 150.0)),
    };

    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((
        w.round().clamp(1.0, u32::MAX as f32) as u32,
        h.round().clamp(1.0, u32::MAX as f32) as u32,
    ))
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

    fn write_temp_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn probes_png_gif_bmp_jpeg_webp_svg_and_rejects_corrupt() {
        let dir = std::env::temp_dir().join(format!("rustnotes-probe-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        // 1. PNG (IHDR big-endian 1280x720)
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1280u32.to_be_bytes());
        png.extend_from_slice(&720u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        let png_path = write_temp_file(&dir, "test.png", &png);
        assert_eq!(probe_image_dimensions(&png_path), Some((1280, 720)));

        // 2. GIF87a and GIF89a
        let mut gif87 = b"GIF87a".to_vec();
        gif87.extend_from_slice(&320u16.to_le_bytes());
        gif87.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "a.gif", &gif87)),
            Some((320, 240))
        );
        let mut gif89 = b"GIF89a".to_vec();
        gif89.extend_from_slice(&640u16.to_le_bytes());
        gif89.extend_from_slice(&480u16.to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "b.gif", &gif89)),
            Some((640, 480))
        );

        // 3. BMP (BITMAPINFOHEADER positive height, top-down negative height, and OS/2 core size 12)
        let mut bmp_info = vec![0u8; 26];
        bmp_info[0..2].copy_from_slice(b"BM");
        bmp_info[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp_info[18..22].copy_from_slice(&800i32.to_le_bytes());
        bmp_info[22..26].copy_from_slice(&600i32.to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "info.bmp", &bmp_info)),
            Some((800, 600))
        );

        let mut bmp_topdown = bmp_info.clone();
        bmp_topdown[22..26].copy_from_slice(&(-450i32).to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "topdown.bmp", &bmp_topdown)),
            Some((800, 450))
        );

        let mut bmp_os2 = vec![0u8; 22];
        bmp_os2[0..2].copy_from_slice(b"BM");
        bmp_os2[14..18].copy_from_slice(&12u32.to_le_bytes());
        bmp_os2[18..20].copy_from_slice(&128u16.to_le_bytes());
        bmp_os2[20..22].copy_from_slice(&96u16.to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "os2.bmp", &bmp_os2)),
            Some((128, 96))
        );

        // 4. JPEG: SOF0, SOF2 progressive, large >4KB APP segment before SOF, and EXIF orientation 6
        let mut jpg_sof0 = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpg_sof0.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8]);
        jpg_sof0.extend_from_slice(&900u16.to_be_bytes()); // height
        jpg_sof0.extend_from_slice(&1600u16.to_be_bytes()); // width
        jpg_sof0.extend_from_slice(&[1, 1, 0x11, 0, 0xFF, 0xD9]);
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "sof0.jpg", &jpg_sof0)),
            Some((1600, 900))
        );

        // Progressive SOF2 with a 6 KB APP2 ICC segment before SOF (exercises seek path)
        let mut jpg_large_app = vec![0xFF, 0xD8, 0xFF, 0xE2];
        let app2_len: u16 = 6002;
        jpg_large_app.extend_from_slice(&app2_len.to_be_bytes());
        jpg_large_app.extend(std::iter::repeat_n(0x42u8, 6000));
        jpg_large_app.extend_from_slice(&[0xFF, 0xC2, 0x00, 0x0B, 8]);
        jpg_large_app.extend_from_slice(&500u16.to_be_bytes());
        jpg_large_app.extend_from_slice(&1000u16.to_be_bytes());
        jpg_large_app.extend_from_slice(&[1, 1, 0x11, 0, 0xFF, 0xD9]);
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "seek.jpg", &jpg_large_app)),
            Some((1000, 500))
        );

        // JPEG with EXIF orientation 6 (90 deg CW -> swaps 640x480 to 480x640)
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend_from_slice(b"II"); // little-endian TIFF
        exif.extend_from_slice(&42u16.to_le_bytes());
        exif.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
        exif.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        exif.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation tag
        exif.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        exif.extend_from_slice(&1u32.to_le_bytes()); // count
        exif.extend_from_slice(&6u16.to_le_bytes()); // orientation 6
        exif.extend_from_slice(&0u16.to_le_bytes());
        let mut jpg_rot = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpg_rot.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        jpg_rot.extend_from_slice(&exif);
        jpg_rot.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8]);
        jpg_rot.extend_from_slice(&480u16.to_be_bytes());
        jpg_rot.extend_from_slice(&640u16.to_be_bytes());
        jpg_rot.extend_from_slice(&[1, 1, 0x11, 0, 0xFF, 0xD9]);
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "rot.jpg", &jpg_rot)),
            Some((480, 640))
        );

        // 5. WebP: VP8 (lossy), VP8L (lossless), VP8X (extended)
        let mut vp8 = vec![0u8; 30];
        vp8[0..4].copy_from_slice(b"RIFF");
        vp8[8..12].copy_from_slice(b"WEBP");
        vp8[12..16].copy_from_slice(b"VP8 ");
        vp8[20] = 0x00; // keyframe
        vp8[23..26].copy_from_slice(&[0x9d, 0x01, 0x2a]);
        vp8[26..28].copy_from_slice(&640u16.to_le_bytes());
        vp8[28..30].copy_from_slice(&360u16.to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "vp8.webp", &vp8)),
            Some((640, 360))
        );

        let mut vp8l = vec![0u8; 25];
        vp8l[0..4].copy_from_slice(b"RIFF");
        vp8l[8..12].copy_from_slice(b"WEBP");
        vp8l[12..16].copy_from_slice(b"VP8L");
        vp8l[20] = 0x2f;
        let packed: u32 = (512 - 1) | ((256 - 1) << 14);
        vp8l[21..25].copy_from_slice(&packed.to_le_bytes());
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "vp8l.webp", &vp8l)),
            Some((512, 256))
        );

        let mut vp8x = vec![0u8; 30];
        vp8x[0..4].copy_from_slice(b"RIFF");
        vp8x[8..12].copy_from_slice(b"WEBP");
        vp8x[12..16].copy_from_slice(b"VP8X");
        let w_m1 = 1920u32 - 1;
        let h_m1 = 1080u32 - 1;
        vp8x[24..27].copy_from_slice(&w_m1.to_le_bytes()[..3]);
        vp8x[27..30].copy_from_slice(&h_m1.to_le_bytes()[..3]);
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "vp8x.webp", &vp8x)),
            Some((1920, 1080))
        );

        // 6. SVG: explicit width/height, viewBox-only, width+viewBox, units, and leading XML comments
        let svg_wh = br#"<?xml version="1.0"?><!-- <svg width="1" height="1"> --><svg xmlns="http://www.w3.org/2000/svg" width="480px" height="240px"><rect/></svg>"#;
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "wh.svg", svg_wh)),
            Some((480, 240))
        );

        let svg_vb = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 300"><circle/></svg>"#;
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "vb.svg", svg_vb)),
            Some((800, 300))
        );

        let svg_partial = br#"<svg width="2in" viewBox="0, 0, 100, 50"></svg>"#;
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "partial.svg", svg_partial)),
            Some((192, 96))
        );

        // 7. Corrupt / truncated / empty / missing files
        assert_eq!(probe_image_dimensions(&dir.join("does-not-exist.png")), None);
        assert_eq!(probe_image_dimensions(&write_temp_file(&dir, "empty.png", b"")), None);
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "corrupt.png", b"not an image at all")),
            None
        );
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "trunc.png", b"\x89PNG\r\n\x1a\n\x00\x00")),
            None
        );
        assert_eq!(
            probe_image_dimensions(&write_temp_file(&dir, "bad.jpg", &[0xFF, 0xD8, 0xFF, 0xD9])),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_orphan_images_deletes_only_unreferenced_managed_images() {
        let dir = std::env::temp_dir().join(format!("rustnotes-gc-test-{}", Uuid::new_v4()));
        // Missing images directory returns 0 without error
        assert_eq!(cleanup_orphan_images(&dir, &HashSet::new()), 0);

        let images_dir = dir.join(IMAGES_DIR_NAME);
        fs::create_dir_all(images_dir.join("nested")).unwrap();

        let keep_png = write_temp_file(&images_dir, "img-keep.png", b"keep");
        let orphan_png = write_temp_file(&images_dir, "img-orphan.png", b"orphan");
        let orphan_jpg = write_temp_file(&images_dir, "img-orphan2.jpg", b"orphan2");
        let tmp_file = write_temp_file(&images_dir, ".img-keep.png.abc.tmp", b"tmp");
        let txt_file = write_temp_file(&images_dir, "readme.txt", b"text");
        let nested_png = write_temp_file(&images_dir.join("nested"), "img-sub.png", b"sub");

        let mut keep = HashSet::new();
        keep.insert("img-keep.png".to_owned());

        let deleted = cleanup_orphan_images(&dir, &keep);
        assert_eq!(deleted, 2);
        assert!(keep_png.exists());
        assert!(!orphan_png.exists());
        assert!(!orphan_jpg.exists());
        assert!(tmp_file.exists());
        assert!(txt_file.exists());
        assert!(nested_png.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_managed_image_filename_matches_server_rules() {
        assert!(validate_managed_image_filename("img-20260101-120000-abcd1234.png"));
        assert!(validate_managed_image_filename("my diagram (1).png"));
        assert!(validate_managed_image_filename("diagram.v2.JPG"));
        assert!(validate_managed_image_filename(&format!(
            "{}.png",
            "a".repeat(250)
        )));

        assert!(!validate_managed_image_filename(""));
        assert!(!validate_managed_image_filename(".hidden.png"));
        assert!(!validate_managed_image_filename("..png"));
        assert!(!validate_managed_image_filename("foo..bar.png"));
        assert!(!validate_managed_image_filename("sub/img.png"));
        assert!(!validate_managed_image_filename("sub\\img.png"));
        assert!(!validate_managed_image_filename("bad\x00name.png"));
        assert!(!validate_managed_image_filename("bad\nname.png"));
        assert!(!validate_managed_image_filename(" leading.png"));
        assert!(!validate_managed_image_filename("trailing.png "));
        assert!(!validate_managed_image_filename("note.txt"));
        assert!(!validate_managed_image_filename(&format!(
            "{}.png",
            "a".repeat(251)
        )));
        assert!(!validate_managed_image_filename(&format!(
            "{}.png",
            "a".repeat(252)
        )));
    }
}
