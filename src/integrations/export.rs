use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use chrono::Local;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::domain::{KeywordKind, Note, NoteSpace, Settings};

pub fn prepare_export_content(content: &str, settings: &Settings) -> (String, String) {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.lines().collect();

    if settings.export_omit_keyword && settings.enable_keywords {
        if let Some(first_idx) = lines.iter().position(|line| !line.trim().is_empty()) {
            if is_keyword_header_line(lines[first_idx], settings) {
                lines.remove(first_idx);
            }
        }
    }

    if settings.export_first_line_as_title {
        if let Some(title_idx) = lines.iter().position(|line| !line.trim().is_empty()) {
            let title = lines[title_idx].trim().to_owned();
            let remaining = &lines[title_idx + 1..];
            let body = remaining.join("\n").trim_start_matches('\n').to_owned();
            return (title, body);
        }
        return ("Untitled".into(), String::new());
    }

    let default_title = format!("Note {}", Local::now().format("%Y-%m-%d"));
    let body = lines.join("\n");
    (default_title, body)
}

fn is_keyword_header_line(line: &str, settings: &Settings) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if settings.keyword_aliases.resolve(trimmed).is_some() {
        return true;
    }
    let first_token = trimmed
        .split(|c: char| c.is_whitespace() || c == ':')
        .next()
        .unwrap_or("");
    matches!(
        settings.keyword_aliases.resolve(first_token),
        Some(KeywordKind::Code)
    )
}

fn ensure_parent_dir(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

pub fn export_to_txt(content: &str, path: &Path, settings: &Settings) -> std::io::Result<()> {
    ensure_parent_dir(path)?;
    let (title, body) = prepare_export_content(content, settings);
    let output = if settings.export_first_line_as_title {
        if body.is_empty() {
            format!("{title}\n")
        } else {
            format!("{title}\n\n{body}\n")
        }
    } else if body.is_empty() {
        String::new()
    } else {
        format!("{body}\n")
    };
    fs::write(path, output)
}

pub fn export_to_markdown(content: &str, path: &Path, settings: &Settings) -> std::io::Result<()> {
    ensure_parent_dir(path)?;
    let (title, body) = prepare_export_content(content, settings);
    let output = if settings.export_first_line_as_title {
        let heading = if title.starts_with('#') {
            title
        } else {
            format!("# {title}")
        };
        if body.is_empty() {
            format!("{heading}\n")
        } else {
            format!("{heading}\n\n{body}\n")
        }
    } else if body.is_empty() {
        String::new()
    } else {
        format!("{body}\n")
    };
    fs::write(path, output)
}

pub fn export_to_pdf(content: &str, path: &Path, settings: &Settings) -> std::io::Result<()> {
    ensure_parent_dir(path)?;
    let (title, body) = prepare_export_content(content, settings);

    let mut rendered_lines: Vec<(bool, String)> = Vec::new();
    if settings.export_first_line_as_title && !title.is_empty() {
        for wrapped in wrap_text(&title, 68) {
            rendered_lines.push((true, wrapped));
        }
        if !body.is_empty() {
            rendered_lines.push((false, String::new()));
        }
    }

    if body.is_empty() && rendered_lines.is_empty() {
        rendered_lines.push((false, String::new()));
    } else {
        for raw_line in body.lines() {
            if raw_line.is_empty() {
                rendered_lines.push((false, String::new()));
            } else {
                for wrapped in wrap_text(raw_line, 82) {
                    rendered_lines.push((false, wrapped));
                }
            }
        }
    }

    let lines_per_page = 44usize;
    let pages: Vec<&[(bool, String)]> = if rendered_lines.is_empty() {
        vec![&[]]
    } else {
        rendered_lines.chunks(lines_per_page).collect()
    };

    let pdf_bytes = build_pdf_document(&pages);
    fs::write(path, pdf_bytes)
}

fn wrap_text(line: &str, max_cols: usize) -> Vec<String> {
    if line.is_empty() {
        return vec![String::new()];
    }

    let mut out = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    for word in line.split_inclusive(' ') {
        let word_len = word.chars().count();
        if current_len + word_len > max_cols && current_len > 0 {
            out.push(current.trim_end().to_owned());
            current.clear();
            current_len = 0;
        }
        if word_len > max_cols {
            let mut chunk = String::new();
            let mut chunk_len = 0usize;
            for ch in word.chars() {
                if chunk_len >= max_cols {
                    out.push(chunk);
                    chunk = String::new();
                    chunk_len = 0;
                }
                chunk.push(ch);
                chunk_len += 1;
            }
            current = chunk;
            current_len = chunk_len;
        } else {
            current.push_str(word);
            current_len += word_len;
        }
    }

    if !current.is_empty() || out.is_empty() {
        out.push(current.trim_end().to_owned());
    }
    out
}

fn sanitize_pdf_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\t' => out.push_str("    "),
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{201C}' | '\u{201D}' => out.push('"'),
            '\u{2013}' | '\u{2014}' => out.push('-'),
            '\u{2022}' => out.push('*'),
            '\u{2026}' => out.push_str("..."),
            '\u{2610}' => out.push_str("[ ]"),
            '\u{2611}' | '\u{2612}' => out.push_str("[x]"),
            c if (' '..='~').contains(&c) => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

fn build_pdf_document(pages: &[&[(bool, String)]]) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let page_count = pages.len().max(1);
    let total_objects = 4 + page_count * 2;
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    // Object 1: Catalog
    offsets[1] = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // Object 2: Pages
    offsets[2] = buf.len();
    let kids: Vec<String> = (0..page_count)
        .map(|i| format!("{} 0 R", 5 + i * 2))
        .collect();
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids.join(" "),
        page_count
    );
    buf.extend_from_slice(pages_obj.as_bytes());

    // Object 3: Helvetica Regular
    offsets[3] = buf.len();
    buf.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );

    // Object 4: Helvetica Bold
    offsets[4] = buf.len();
    buf.extend_from_slice(
        b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n",
    );

    for (idx, page_lines) in pages.iter().enumerate() {
        let page_obj_id = 5 + idx * 2;
        let content_obj_id = page_obj_id + 1;

        let mut stream = String::new();
        stream.push_str("BT\n");
        let mut y = 738i32;

        for (is_title, line) in *page_lines {
            let font_size = if *is_title { 15 } else { 11 };
            let leading = if *is_title { 20 } else { 15 };
            let font_ref = if *is_title { "/F2" } else { "/F1" };
            if !line.is_empty() {
                let escaped = sanitize_pdf_text(line);
                stream.push_str(&format!(
                    "{font_ref} {font_size} Tf\n1 0 0 1 54 {y} Tm\n({escaped}) Tj\n"
                ));
            }
            y -= leading;
        }
        stream.push_str("ET\n");

        offsets[page_obj_id] = buf.len();
        let page_obj = format!(
            "{page_obj_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_obj_id} 0 R >>\nendobj\n"
        );
        buf.extend_from_slice(page_obj.as_bytes());

        offsets[content_obj_id] = buf.len();
        let content_header = format!(
            "{content_obj_id} 0 obj\n<< /Length {} >>\nstream\n",
            stream.len()
        );
        buf.extend_from_slice(content_header.as_bytes());
        buf.extend_from_slice(stream.as_bytes());
        buf.extend_from_slice(b"endstream\nendobj\n");
    }

    let xref_offset = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n", total_objects + 1).as_bytes());
    buf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets[1..] {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }

    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        total_objects + 1,
        xref_offset
    );
    buf.extend_from_slice(trailer.as_bytes());
    buf
}

pub fn export_all_to_zip(notes: &[Note], path: &Path, settings: &Settings) -> Result<usize, String> {
    ensure_parent_dir(path).map_err(|err| format!("Failed to create output directory: {err}"))?;
    let file = File::create(path).map_err(|err| format!("Failed to create ZIP file: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    let mut used_names = HashSet::new();
    let mut written = 0usize;

    for (idx, note) in notes.iter().enumerate() {
        let (title, body) = prepare_export_content(&note.content, settings);
        let prefix = match note.space {
            NoteSpace::Ephemeral => format!("note-{:03}", idx + 1),
            NoteSpace::Slotted(slot) => format!("slot-{}-{}", slot.shortcut_number(), slot.planet_name().to_lowercase()),
        };
        let slug = slugify_filename(&title);
        let base_name = if slug.is_empty() {
            prefix
        } else {
            format!("{prefix}-{slug}")
        };

        let mut candidate = format!("{base_name}.txt");
        let mut suffix = 2usize;
        while !used_names.insert(candidate.clone()) {
            candidate = format!("{base_name}-{suffix}.txt");
            suffix += 1;
        }

        let content_str = if settings.export_first_line_as_title {
            if body.is_empty() {
                format!("{title}\n")
            } else {
                format!("{title}\n\n{body}\n")
            }
        } else {
            format!("{body}\n")
        };

        zip.start_file(&candidate, options)
            .map_err(|err| format!("Failed to add '{candidate}' to ZIP: {err}"))?;
        zip.write_all(content_str.as_bytes())
            .map_err(|err| format!("Failed to write '{candidate}' to ZIP: {err}"))?;
        written += 1;
    }

    zip.finish()
        .map_err(|err| format!("Failed to finalize ZIP archive: {err}"))?;
    Ok(written)
}

fn slugify_filename(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars().take(48) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_end_matches('-').to_owned()
}

fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

pub fn build_obsidian_url(content: &str, settings: &Settings) -> String {
    let (title, body) = prepare_export_content(content, settings);
    let mut params = Vec::new();
    if !settings.obsidian_vault.trim().is_empty() {
        params.push(format!(
            "vault={}",
            url_encode_component(settings.obsidian_vault.trim())
        ));
    }
    params.push(format!("name={}", url_encode_component(&title)));
    params.push(format!("content={}", url_encode_component(&body)));
    format!("obsidian://new?{}", params.join("&"))
}

pub fn build_bear_url(content: &str, settings: &Settings) -> String {
    let (title, body) = prepare_export_content(content, settings);
    format!(
        "bear://x-callback-url/create?title={}&text={}",
        url_encode_component(&title),
        url_encode_component(&body)
    )
}

pub fn build_custom_url(content: &str, settings: &Settings) -> Option<String> {
    let template = settings.custom_export_url_scheme.trim();
    if template.is_empty() {
        return None;
    }

    let (title, body) = prepare_export_content(content, settings);
    let date = Local::now().format("%Y-%m-%d").to_string();

    let query_start = template.find('?');
    let content_in_path = match (template.find("{CONTENT}"), query_start) {
        (Some(c_pos), Some(q_pos)) => c_pos < q_pos,
        (Some(_), None) => true,
        _ => false,
    };

    let prepared_content = if content_in_path {
        body.replace('&', "+").replace('%', " percent")
    } else {
        body
    };

    let encoded_content = url_encode_component(&prepared_content);
    let encoded_title = url_encode_component(&title);
    let encoded_date = url_encode_component(&date);

    let result = template
        .replace("{CONTENT}", &encoded_content)
        .replace("{TITLE}", &encoded_title)
        .replace("{DATE}", &encoded_date);

    Some(result)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use zip::ZipArchive;

    use super::*;
    use crate::domain::{NoteId, SlotIndex};

    #[test]
    fn prepare_export_content_omits_keyword_and_extracts_title() {
        let mut settings = Settings::default();
        settings.export_omit_keyword = true;
        settings.export_first_line_as_title = true;

        let (title, body) = prepare_export_content("list\nGroceries\n- Milk\n- Eggs", &settings);
        assert_eq!(title, "Groceries");
        assert_eq!(body, "- Milk\n- Eggs");

        let (title2, body2) = prepare_export_content("code rs\nMain Snippet\nfn main() {}", &settings);
        assert_eq!(title2, "Main Snippet");
        assert_eq!(body2, "fn main() {}");

        settings.export_omit_keyword = false;
        let (title3, body3) = prepare_export_content("list\nGroceries\n- Milk", &settings);
        assert_eq!(title3, "list");
        assert_eq!(body3, "Groceries\n- Milk");
    }

    #[test]
    fn pdf_export_generates_valid_multipage_pdf_1_4_with_xref() {
        let dir = std::env::temp_dir().join(format!("rustnotes-pdf-{}", uuid::Uuid::new_v4()));
        let pdf_path = dir.join("note.pdf");
        let settings = Settings::default();

        let mut long_note = String::from("Long Multi-Page Report\n");
        for i in 1..=65 {
            long_note.push_str(&format!("Line {i}: testing (parentheses) and \\backslash\\ wrapping.\n"));
        }

        export_to_pdf(&long_note, &pdf_path, &settings).unwrap();
        let bytes = fs::read(&pdf_path).unwrap();
        let text = String::from_utf8_lossy(&bytes);

        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.contains("/BaseFont /Helvetica"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("xref\n"));
        assert!(text.ends_with("%%EOF\n"));

        let xref_pos = bytes
            .windows(5)
            .position(|w| w == b"xref\n")
            .unwrap();
        assert!(text.contains(&format!("startxref\n{xref_pos}\n%%EOF\n")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_export_writes_readable_archive_with_all_notes() {
        let dir = std::env::temp_dir().join(format!("rustnotes-zip-{}", uuid::Uuid::new_v4()));
        let zip_path = dir.join("notes.zip");
        let settings = Settings::default();
        let now = Utc::now();

        let notes = vec![
            Note {
                id: NoteId::new(),
                space: NoteSpace::Ephemeral,
                content: "math\nBudget\n100 + 200".into(),
                stack_order: 2,
                created_at: now,
                updated_at: now,
            },
            Note {
                id: NoteId::new(),
                space: NoteSpace::Slotted(SlotIndex::new(0).unwrap()),
                content: "Zeus\nPinned thoughts".into(),
                stack_order: 0,
                created_at: now,
                updated_at: now,
            },
        ];

        let count = export_all_to_zip(&notes, &zip_path, &settings).unwrap();
        assert_eq!(count, 2);

        let file = File::open(&zip_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 2);

        let mut first_contents = String::new();
        std::io::Read::read_to_string(&mut archive.by_index(0).unwrap(), &mut first_contents).unwrap();
        assert!(first_contents.contains("Budget"));
        assert!(first_contents.contains("100 + 200"));
        assert!(!first_contents.contains("math\n"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn url_builders_encode_obsidian_bear_and_custom_schemes() {
        let mut settings = Settings::default();
        settings.obsidian_vault = "My Vault".into();

        let obs = build_obsidian_url("Title One\nHello world", &settings);
        assert_eq!(
            obs,
            "obsidian://new?vault=My%20Vault&name=Title%20One&content=Hello%20world"
        );

        let bear = build_bear_url("Title One\nHello world", &settings);
        assert_eq!(
            bear,
            "bear://x-callback-url/create?title=Title%20One&text=Hello%20world"
        );

        settings.custom_export_url_scheme = "myapp://note/{CONTENT}?title={TITLE}&date={DATE}".into();
        let custom_path = build_custom_url("My Note\nA & B 50%", &settings).unwrap();
        assert!(custom_path.starts_with("myapp://note/A%20%2B%20B%2050%20percent?title=My%20Note&date="));

        settings.custom_export_url_scheme = "myapp://note?body={CONTENT}&title={TITLE}".into();
        let custom_query = build_custom_url("My Note\nA & B 50%", &settings).unwrap();
        assert_eq!(
            custom_query,
            "myapp://note?body=A%20%26%20B%2050%25&title=My%20Note"
        );
    }
}
