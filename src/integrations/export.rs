use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use chrono::{Local, Utc};
use serde::Serialize;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::domain::{KeywordKind, Note, NoteSpace, Settings, VoidNote};
use crate::engine::keyword::parse_header;
use crate::engine::markdown::{parse_document, InlineStyle, LineKind, MarkdownLink, StyledSpan};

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

const MARGIN_LEFT: f32 = 54.0;
const MARGIN_RIGHT: f32 = 558.0;
const PAGE_TOP_Y: f32 = 738.0;
const PAGE_BOTTOM_Y: f32 = 54.0;
const QUOTE_BAR_X: f32 = 58.0;
const QUOTE_TEXT_X: f32 = 68.0;
const CODE_TEXT_X: f32 = 62.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PdfFont {
    Regular,
    Bold,
    Italic,
    BoldItalic,
    Mono,
}

impl PdfFont {
    fn pdf_ref(self) -> &'static str {
        match self {
            Self::Regular => "/F1",
            Self::Bold => "/F2",
            Self::Italic => "/F3",
            Self::BoldItalic => "/F4",
            Self::Mono => "/F5",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PdfColor(f32, f32, f32);

const COLOR_BLACK: PdfColor = PdfColor(0.0, 0.0, 0.0);
const COLOR_COMMENT: PdfColor = PdfColor(0.45, 0.45, 0.45);
const COLOR_CODE_BG: PdfColor = PdfColor(0.94, 0.94, 0.94);
const COLOR_QUOTE_BAR: PdfColor = PdfColor(0.75, 0.75, 0.75);
const COLOR_RULE: PdfColor = PdfColor(0.78, 0.78, 0.78);

#[derive(Clone, Debug)]
struct StyledRun {
    text: String,
    font: PdfFont,
    font_size: f32,
}

#[derive(Clone, Debug)]
enum PdfElement {
    TextLine {
        x: f32,
        runs: Vec<StyledRun>,
        leading: f32,
        space_before: f32,
        color: PdfColor,
        quote_bar: bool,
        code_bg: bool,
    },
    HorizontalRule {
        leading: f32,
    },
    Spacer {
        height: f32,
    },
}

#[derive(Clone, Debug)]
struct PdfRect {
    x: f32,
    bottom: f32,
    width: f32,
    top: f32,
    color: PdfColor,
}

#[derive(Clone, Debug)]
struct PdfStroke {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    width: f32,
    color: PdfColor,
}

#[derive(Clone, Debug)]
struct PdfTextLine {
    x: f32,
    y: f32,
    color: PdfColor,
    runs: Vec<StyledRun>,
}

#[derive(Clone, Debug, Default)]
struct PdfPage {
    rects: Vec<PdfRect>,
    strokes: Vec<PdfStroke>,
    texts: Vec<PdfTextLine>,
}

pub fn export_to_pdf(content: &str, path: &Path, settings: &Settings) -> std::io::Result<()> {
    ensure_parent_dir(path)?;
    let (title, body) = prepare_export_content(content, settings);

    let mut elements: Vec<PdfElement> = Vec::new();
    if settings.export_first_line_as_title && !title.is_empty() {
        let title_doc = parse_document(&title, false, false);
        let title_runs = if let Some(first_line) = title_doc.lines.first() {
            let runs = extract_line_runs(
                &title_doc.inline_spans,
                &title_doc.links,
                first_line.body_start,
                first_line.range.end,
                15.0,
                true,
                false,
            );
            if runs.is_empty() {
                vec![StyledRun {
                    text: title[first_line.body_start..first_line.range.end].to_owned(),
                    font: PdfFont::Bold,
                    font_size: 15.0,
                }]
            } else {
                runs
            }
        } else {
            vec![StyledRun {
                text: title.clone(),
                font: PdfFont::Bold,
                font_size: 15.0,
            }]
        };
        for wrapped in wrap_styled_runs(&title_runs, 68) {
            elements.push(PdfElement::TextLine {
                x: MARGIN_LEFT,
                runs: wrapped,
                leading: 20.0,
                space_before: 0.0,
                color: COLOR_BLACK,
                quote_bar: false,
                code_bg: false,
            });
        }
        if !body.is_empty() {
            elements.push(PdfElement::Spacer { height: 15.0 });
        }
    }

    if !body.is_empty() {
        let doc = parse_document(&body, false, false);
        for line in &doc.lines {
            match line.kind {
                LineKind::Heading(level) => {
                    let (font_size, leading, space_before, max_cols) = heading_metrics(level);
                    let runs = extract_line_runs(
                        &doc.inline_spans,
                        &doc.links,
                        line.body_start,
                        line.range.end,
                        font_size,
                        true,
                        false,
                    );
                    for (idx, wrapped) in wrap_styled_runs(&runs, max_cols).into_iter().enumerate() {
                        elements.push(PdfElement::TextLine {
                            x: MARGIN_LEFT,
                            runs: wrapped,
                            leading,
                            space_before: if idx == 0 { space_before } else { 0.0 },
                            color: COLOR_BLACK,
                            quote_bar: false,
                            code_bg: false,
                        });
                    }
                }
                LineKind::Normal => {
                    if line.range.is_empty() {
                        elements.push(PdfElement::Spacer { height: 15.0 });
                    } else {
                        let runs = extract_line_runs(
                            &doc.inline_spans,
                            &doc.links,
                            line.body_start,
                            line.range.end,
                            11.0,
                            false,
                            false,
                        );
                        for wrapped in wrap_styled_runs(&runs, 82) {
                            elements.push(PdfElement::TextLine {
                                x: MARGIN_LEFT,
                                runs: wrapped,
                                leading: 15.0,
                                space_before: 0.0,
                                color: COLOR_BLACK,
                                quote_bar: false,
                                code_bg: false,
                            });
                        }
                    }
                }
                LineKind::BlockQuote => {
                    let runs = extract_line_runs(
                        &doc.inline_spans,
                        &doc.links,
                        line.body_start,
                        line.range.end,
                        11.0,
                        false,
                        true,
                    );
                    for wrapped in wrap_styled_runs(&runs, 78) {
                        elements.push(PdfElement::TextLine {
                            x: QUOTE_TEXT_X,
                            runs: wrapped,
                            leading: 15.0,
                            space_before: 0.0,
                            color: COLOR_BLACK,
                            quote_bar: true,
                            code_bg: false,
                        });
                    }
                }
                LineKind::HorizontalRule => {
                    elements.push(PdfElement::HorizontalRule { leading: 15.0 });
                }
                LineKind::CodeFence => {
                    let is_closing = line.fence_idx.is_some_and(|idx| {
                        doc.fences
                            .get(idx)
                            .is_some_and(|f| f.closed && f.end_line == line.line_index)
                    });
                    elements.push(PdfElement::Spacer {
                        height: if is_closing { 4.0 } else { 3.0 },
                    });
                }
                LineKind::CodeBlockBody => {
                    let raw = &body[line.range.start..line.range.end];
                    for wrapped in wrap_code_line(raw, 84) {
                        let runs = if wrapped.is_empty() {
                            Vec::new()
                        } else {
                            vec![StyledRun {
                                text: wrapped,
                                font: PdfFont::Mono,
                                font_size: 9.5,
                            }]
                        };
                        elements.push(PdfElement::TextLine {
                            x: CODE_TEXT_X,
                            runs,
                            leading: 13.0,
                            space_before: 0.0,
                            color: COLOR_BLACK,
                            quote_bar: false,
                            code_bg: true,
                        });
                    }
                }
                LineKind::TableHeader => {
                    let runs = extract_line_runs(
                        &doc.inline_spans,
                        &doc.links,
                        line.body_start,
                        line.range.end,
                        11.0,
                        true,
                        false,
                    );
                    for wrapped in wrap_styled_runs(&runs, 82) {
                        elements.push(PdfElement::TextLine {
                            x: MARGIN_LEFT,
                            runs: wrapped,
                            leading: 15.0,
                            space_before: 2.0,
                            color: COLOR_BLACK,
                            quote_bar: false,
                            code_bg: false,
                        });
                    }
                }
                LineKind::TableDelimiter => {
                    elements.push(PdfElement::HorizontalRule { leading: 10.0 });
                }
                LineKind::TableRow => {
                    let runs = extract_line_runs(
                        &doc.inline_spans,
                        &doc.links,
                        line.body_start,
                        line.range.end,
                        11.0,
                        false,
                        false,
                    );
                    for wrapped in wrap_styled_runs(&runs, 82) {
                        elements.push(PdfElement::TextLine {
                            x: MARGIN_LEFT,
                            runs: wrapped,
                            leading: 15.0,
                            space_before: 0.0,
                            color: COLOR_BLACK,
                            quote_bar: false,
                            code_bg: false,
                        });
                    }
                }
                LineKind::Comment => {
                    let raw = &body[line.range.start..line.range.end];
                    let runs = vec![StyledRun {
                        text: raw.to_owned(),
                        font: PdfFont::Italic,
                        font_size: 11.0,
                    }];
                    for wrapped in wrap_styled_runs(&runs, 82) {
                        elements.push(PdfElement::TextLine {
                            x: MARGIN_LEFT,
                            runs: wrapped,
                            leading: 15.0,
                            space_before: 0.0,
                            color: COLOR_COMMENT,
                            quote_bar: false,
                            code_bg: false,
                        });
                    }
                }
            }
        }
    }

    let pages = paginate_pdf_elements(&elements);
    let pdf_bytes = build_pdf_document(&pages);
    fs::write(path, pdf_bytes)
}

fn heading_metrics(level: u8) -> (f32, f32, f32, usize) {
    match level {
        1 => (16.0, 22.0, 4.0, 54),
        2 => (14.0, 19.5, 3.0, 62),
        3 => (12.5, 17.5, 2.0, 70),
        _ => (11.5, 16.0, 1.0, 76),
    }
}

fn font_for_style(style: InlineStyle, base_bold: bool, base_italic: bool) -> PdfFont {
    if style.inline_code {
        return PdfFont::Mono;
    }
    let bold = base_bold || style.bold;
    let italic = base_italic || style.italic;
    match (bold, italic) {
        (true, true) => PdfFont::BoldItalic,
        (true, false) => PdfFont::Bold,
        (false, true) => PdfFont::Italic,
        (false, false) => PdfFont::Regular,
    }
}

fn push_styled_run(runs: &mut Vec<StyledRun>, text: &str, font: PdfFont, font_size: f32) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut() {
        if last.font == font && (last.font_size - font_size).abs() < 0.01 {
            last.text.push_str(text);
            return;
        }
    }
    runs.push(StyledRun {
        text: text.to_owned(),
        font,
        font_size,
    });
}

fn extract_line_runs(
    all_spans: &[StyledSpan],
    all_links: &[MarkdownLink],
    body_start: usize,
    line_end: usize,
    base_font_size: f32,
    base_bold: bool,
    base_italic: bool,
) -> Vec<StyledRun> {
    if body_start >= line_end {
        return Vec::new();
    }

    let base_font = font_for_style(InlineStyle::default(), base_bold, base_italic);
    let inline_code_size = (base_font_size - 1.0).max(8.5);

    let mut line_md_links: Vec<&MarkdownLink> = all_links
        .iter()
        .filter(|l| {
            l.is_markdown_link
                && l.full_range.start >= body_start
                && l.full_range.end <= line_end
        })
        .collect();
    line_md_links.sort_by_key(|l| l.full_range.start);

    let line_spans = all_spans
        .iter()
        .filter(|s| s.range.start >= body_start && s.range.end <= line_end);

    let mut runs: Vec<StyledRun> = Vec::new();
    let mut link_idx = 0usize;
    let mut in_link = false;
    let mut current_link_label = String::new();

    let finalize_link = |runs: &mut Vec<StyledRun>, label: &str, link: &MarkdownLink| {
        let trimmed_url = link.url.trim();
        if trimmed_url.is_empty() {
            return;
        }
        let trimmed_label = label.trim();
        if trimmed_label.is_empty() {
            push_styled_run(runs, trimmed_url, base_font, base_font_size);
        } else if trimmed_label != trimmed_url {
            let suffix = format!(" ({trimmed_url})");
            push_styled_run(runs, &suffix, base_font, base_font_size);
        }
    };

    for span in line_spans {
        if in_link && span.range.start >= line_md_links[link_idx].full_range.end {
            finalize_link(&mut runs, &current_link_label, line_md_links[link_idx]);
            current_link_label.clear();
            in_link = false;
            link_idx += 1;
        }

        while link_idx < line_md_links.len()
            && line_md_links[link_idx].full_range.end <= span.range.start
        {
            finalize_link(&mut runs, "", line_md_links[link_idx]);
            link_idx += 1;
        }

        if link_idx < line_md_links.len()
            && span.range.start >= line_md_links[link_idx].full_range.start
            && span.range.end <= line_md_links[link_idx].full_range.end
        {
            in_link = true;
            current_link_label.push_str(&span.text);
        }

        let font = font_for_style(span.style, base_bold, base_italic);
        let size = if span.style.inline_code {
            inline_code_size
        } else {
            base_font_size
        };
        push_styled_run(&mut runs, &span.text, font, size);
    }

    if in_link {
        finalize_link(&mut runs, &current_link_label, line_md_links[link_idx]);
        link_idx += 1;
    }

    for link in &line_md_links[link_idx..] {
        finalize_link(&mut runs, "", link);
    }

    runs
}

fn push_char_to_runs(runs: &mut Vec<StyledRun>, ch: char, font: PdfFont, font_size: f32) {
    if let Some(last) = runs.last_mut() {
        if last.font == font && (last.font_size - font_size).abs() < 0.01 {
            last.text.push(ch);
            return;
        }
    }
    let mut s = String::with_capacity(4);
    s.push(ch);
    runs.push(StyledRun {
        text: s,
        font,
        font_size,
    });
}

fn trim_trailing_spaces_runs(runs: &mut Vec<StyledRun>) {
    while let Some(last) = runs.last_mut() {
        let trimmed_len = last.text.trim_end_matches(' ').len();
        if trimmed_len == 0 {
            runs.pop();
        } else {
            last.text.truncate(trimmed_len);
            break;
        }
    }
}

fn runs_char_len(runs: &[StyledRun]) -> usize {
    runs.iter().map(|r| r.text.chars().count()).sum()
}

fn runs_trimmed_char_len(runs: &[StyledRun]) -> usize {
    let total = runs_char_len(runs);
    let mut trailing = 0usize;
    'outer: for run in runs.iter().rev() {
        for ch in run.text.chars().rev() {
            if ch == ' ' {
                trailing += 1;
            } else {
                break 'outer;
            }
        }
    }
    total.saturating_sub(trailing)
}

fn wrap_styled_runs(runs: &[StyledRun], max_cols: usize) -> Vec<Vec<StyledRun>> {
    if runs.is_empty() {
        return vec![Vec::new()];
    }

    let max_cols = max_cols.max(1);
    let mut words: Vec<Vec<StyledRun>> = Vec::new();
    let mut current_word: Vec<StyledRun> = Vec::new();
    let mut saw_space = false;

    for run in runs {
        for ch in run.text.chars() {
            if ch == '\t' {
                for _ in 0..4 {
                    push_char_to_runs(&mut current_word, ' ', run.font, run.font_size);
                }
                saw_space = true;
            } else if ch == ' ' {
                push_char_to_runs(&mut current_word, ' ', run.font, run.font_size);
                saw_space = true;
            } else {
                if saw_space && !current_word.is_empty() {
                    words.push(std::mem::take(&mut current_word));
                    saw_space = false;
                }
                push_char_to_runs(&mut current_word, ch, run.font, run.font_size);
            }
        }
    }
    if !current_word.is_empty() {
        words.push(current_word);
    }

    let mut out: Vec<Vec<StyledRun>> = Vec::new();
    let mut current_line: Vec<StyledRun> = Vec::new();
    let mut current_len = 0usize;

    for word in words {
        let word_len = runs_char_len(&word);
        let trimmed_len = runs_trimmed_char_len(&word);

        if current_len > 0 && current_len + trimmed_len > max_cols {
            trim_trailing_spaces_runs(&mut current_line);
            out.push(std::mem::take(&mut current_line));
            current_len = 0;
        }

        if trimmed_len > max_cols {
            for run in word {
                for ch in run.text.chars() {
                    if current_len >= max_cols {
                        trim_trailing_spaces_runs(&mut current_line);
                        out.push(std::mem::take(&mut current_line));
                        current_len = 0;
                        if ch == ' ' {
                            continue;
                        }
                    }
                    push_char_to_runs(&mut current_line, ch, run.font, run.font_size);
                    current_len += 1;
                }
            }
        } else {
            for run in word {
                push_styled_run(&mut current_line, &run.text, run.font, run.font_size);
            }
            current_len += word_len;
        }
    }

    trim_trailing_spaces_runs(&mut current_line);
    if !current_line.is_empty() || out.is_empty() {
        out.push(current_line);
    }
    out
}

fn wrap_code_line(raw: &str, max_cols: usize) -> Vec<String> {
    let expanded = raw.replace('\t', "    ");
    if expanded.is_empty() {
        return vec![String::new()];
    }
    let max_cols = max_cols.max(1);
    let chars: Vec<char> = expanded.chars().collect();
    if chars.len() <= max_cols {
        return vec![expanded];
    }

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let end = (start + max_cols).min(chars.len());
        let chunk: String = chars[start..end].iter().collect();
        out.push(chunk);
        start = end;
    }
    out
}

fn paginate_pdf_elements(elements: &[PdfElement]) -> Vec<PdfPage> {
    let mut pages: Vec<PdfPage> = vec![PdfPage::default()];
    let mut y = PAGE_TOP_Y;
    let mut last_was_code_bg = false;
    let mut last_was_quote_bar = false;

    for elem in elements {
        match elem {
            PdfElement::Spacer { height } => {
                last_was_code_bg = false;
                last_was_quote_bar = false;
                if (y - PAGE_TOP_Y).abs() < 0.01 {
                    continue;
                }
                y -= *height;
                if y < PAGE_BOTTOM_Y {
                    pages.push(PdfPage::default());
                    y = PAGE_TOP_Y;
                }
            }
            PdfElement::HorizontalRule { leading } => {
                last_was_code_bg = false;
                last_was_quote_bar = false;
                if y < PAGE_BOTTOM_Y {
                    pages.push(PdfPage::default());
                    y = PAGE_TOP_Y;
                }
                let rule_y = y + 4.0;
                pages.last_mut().unwrap().strokes.push(PdfStroke {
                    x1: MARGIN_LEFT,
                    y1: rule_y,
                    x2: MARGIN_RIGHT,
                    y2: rule_y,
                    width: 0.75,
                    color: COLOR_RULE,
                });
                y -= *leading;
            }
            PdfElement::TextLine {
                x,
                runs,
                leading,
                space_before,
                color,
                quote_bar,
                code_bg,
            } => {
                let at_top = (y - PAGE_TOP_Y).abs() < 0.01;
                let effective_before = if at_top { 0.0 } else { *space_before };
                if y - effective_before < PAGE_BOTTOM_Y {
                    pages.push(PdfPage::default());
                    y = PAGE_TOP_Y;
                    last_was_code_bg = false;
                    last_was_quote_bar = false;
                } else {
                    y -= effective_before;
                }

                let page = pages.last_mut().unwrap();
                if *code_bg {
                    let line_bottom = y - 4.5;
                    let line_top = y + 10.5;
                    if last_was_code_bg {
                        if let Some(prev) = page.rects.last_mut() {
                            prev.bottom = prev.bottom.min(line_bottom);
                            prev.top = prev.top.max(line_top);
                        }
                    } else {
                        page.rects.push(PdfRect {
                            x: MARGIN_LEFT,
                            bottom: line_bottom,
                            width: MARGIN_RIGHT - MARGIN_LEFT,
                            top: line_top,
                            color: COLOR_CODE_BG,
                        });
                    }
                    last_was_code_bg = true;
                    last_was_quote_bar = false;
                } else if *quote_bar {
                    let bar_bottom = y - 3.5;
                    let bar_top = y + 11.5;
                    if last_was_quote_bar {
                        if let Some(prev) = page.strokes.last_mut() {
                            prev.y1 = prev.y1.min(bar_bottom);
                            prev.y2 = prev.y2.max(bar_top);
                        }
                    } else {
                        page.strokes.push(PdfStroke {
                            x1: QUOTE_BAR_X,
                            y1: bar_bottom,
                            x2: QUOTE_BAR_X,
                            y2: bar_top,
                            width: 1.5,
                            color: COLOR_QUOTE_BAR,
                        });
                    }
                    last_was_quote_bar = true;
                    last_was_code_bg = false;
                } else {
                    last_was_code_bg = false;
                    last_was_quote_bar = false;
                }

                if runs.iter().any(|r| !r.text.is_empty()) {
                    page.texts.push(PdfTextLine {
                        x: *x,
                        y,
                        color: *color,
                        runs: runs.clone(),
                    });
                }

                y -= *leading;
            }
        }
    }

    pages
}

fn fmt_pdf_num(v: f32) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 0.005 {
        format!("{}", rounded.round() as i32)
    } else {
        let s = format!("{rounded:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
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

fn build_pdf_page_stream(page: &PdfPage) -> String {
    let mut stream = String::new();

    for rect in &page.rects {
        stream.push_str(&format!(
            "{} {} {} rg\n{} {} {} {} re f\n",
            fmt_pdf_num(rect.color.0),
            fmt_pdf_num(rect.color.1),
            fmt_pdf_num(rect.color.2),
            fmt_pdf_num(rect.x),
            fmt_pdf_num(rect.bottom),
            fmt_pdf_num(rect.width),
            fmt_pdf_num((rect.top - rect.bottom).max(0.0)),
        ));
    }

    for stroke in &page.strokes {
        stream.push_str(&format!(
            "{} {} {} RG {} w {} {} m {} {} l S\n",
            fmt_pdf_num(stroke.color.0),
            fmt_pdf_num(stroke.color.1),
            fmt_pdf_num(stroke.color.2),
            fmt_pdf_num(stroke.width),
            fmt_pdf_num(stroke.x1),
            fmt_pdf_num(stroke.y1),
            fmt_pdf_num(stroke.x2),
            fmt_pdf_num(stroke.y2),
        ));
    }

    if !page.rects.is_empty() {
        stream.push_str("0 0 0 rg\n");
    }

    stream.push_str("BT\n");
    let mut current_color = COLOR_BLACK;
    for line in &page.texts {
        if line.color != current_color {
            stream.push_str(&format!(
                "{} {} {} rg\n",
                fmt_pdf_num(line.color.0),
                fmt_pdf_num(line.color.1),
                fmt_pdf_num(line.color.2),
            ));
            current_color = line.color;
        }
        stream.push_str(&format!(
            "1 0 0 1 {} {} Tm\n",
            fmt_pdf_num(line.x),
            fmt_pdf_num(line.y),
        ));
        for run in &line.runs {
            if run.text.is_empty() {
                continue;
            }
            let escaped = sanitize_pdf_text(&run.text);
            stream.push_str(&format!(
                "{} {} Tf\n({escaped}) Tj\n",
                run.font.pdf_ref(),
                fmt_pdf_num(run.font_size),
            ));
        }
    }
    stream.push_str("ET\n");
    stream
}

fn build_pdf_document(pages: &[PdfPage]) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let empty_fallback = [PdfPage::default()];
    let pages = if pages.is_empty() {
        &empty_fallback[..]
    } else {
        pages
    };
    let page_count = pages.len();
    let total_objects = 7 + page_count * 2;
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    // Object 1: Catalog
    offsets[1] = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // Object 2: Pages
    offsets[2] = buf.len();
    let kids: Vec<String> = (0..page_count)
        .map(|i| format!("{} 0 R", 8 + i * 2))
        .collect();
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids.join(" "),
        page_count
    );
    buf.extend_from_slice(pages_obj.as_bytes());

    // Object 3: /F1 Helvetica Regular
    offsets[3] = buf.len();
    buf.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );

    // Object 4: /F2 Helvetica Bold
    offsets[4] = buf.len();
    buf.extend_from_slice(
        b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n",
    );

    // Object 5: /F3 Helvetica Oblique
    offsets[5] = buf.len();
    buf.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique >>\nendobj\n",
    );

    // Object 6: /F4 Helvetica BoldOblique
    offsets[6] = buf.len();
    buf.extend_from_slice(
        b"6 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-BoldOblique >>\nendobj\n",
    );

    // Object 7: /F5 Courier
    offsets[7] = buf.len();
    buf.extend_from_slice(
        b"7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>\nendobj\n",
    );

    for (idx, page) in pages.iter().enumerate() {
        let page_obj_id = 8 + idx * 2;
        let content_obj_id = page_obj_id + 1;

        let stream = build_pdf_page_stream(page);

        offsets[page_obj_id] = buf.len();
        let page_obj = format!(
            "{page_obj_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R /F5 7 0 R >> >> /Contents {content_obj_id} 0 R >>\nendobj\n"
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

#[derive(Serialize)]
struct ExportManifest {
    version: u32,
    exported_at: String,
    counts: ExportManifestCounts,
    spaces: ExportManifestSpaces,
}

#[derive(Serialize)]
struct ExportManifestCounts {
    total_notes: usize,
    ephemeral: usize,
    slotted: usize,
    void: usize,
    images: usize,
}

#[derive(Serialize)]
struct ExportManifestSpaces {
    ephemeral: Vec<String>,
    slotted: Vec<String>,
    void: Vec<String>,
    images: Vec<String>,
}

fn bundle_note_images(
    zip: &mut ZipWriter<File>,
    content: &str,
    data_dir: Option<&Path>,
    settings: &Settings,
    bundled_images: &mut HashSet<String>,
    manifest_images: Option<&mut Vec<String>>,
) -> Result<(), String> {
    let Some(dir) = data_dir else {
        return Ok(());
    };
    let header = parse_header(content, settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let skip_first_line = header.kind.is_some();
    let doc = parse_document(content, skip_first_line, is_code_note);
    let mut manifest_images = manifest_images;
    for img in &doc.images {
        if let Some(rel) = crate::storage::managed_image_rel_path(&img.url) {
            if bundled_images.insert(rel.clone()) {
                if let Some(abs_path) = crate::storage::resolve_image_path(dir, &rel) {
                    if let Ok(bytes) = fs::read(&abs_path) {
                        let stored = SimpleFileOptions::default()
                            .compression_method(CompressionMethod::Stored);
                        zip.start_file(&rel, stored).map_err(|err| {
                            format!("Failed to add image '{rel}' to ZIP: {err}")
                        })?;
                        zip.write_all(&bytes).map_err(|err| {
                            format!("Failed to write image '{rel}' to ZIP: {err}")
                        })?;
                        if let Some(list) = manifest_images.as_deref_mut() {
                            list.push(rel);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn export_all_to_zip(notes: &[Note], path: &Path, settings: &Settings) -> Result<usize, String> {
    export_all_to_zip_with_images(notes, path, None, settings)
}

pub fn export_all_to_zip_with_images(
    notes: &[Note],
    path: &Path,
    data_dir: Option<&Path>,
    settings: &Settings,
) -> Result<usize, String> {
    ensure_parent_dir(path).map_err(|err| format!("Failed to create output directory: {err}"))?;
    let file = File::create(path).map_err(|err| format!("Failed to create ZIP file: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    let mut used_names = HashSet::new();
    let mut written = 0usize;
    let mut bundled_images = HashSet::new();

    for (idx, note) in notes.iter().enumerate() {
        let (title, body) = prepare_export_content(&note.content, settings);
        let prefix = match note.space {
            NoteSpace::Ephemeral => format!("note-{:03}", idx + 1),
            NoteSpace::Slotted(slot) => format!(
                "slot-{}-{}",
                slot.shortcut_number(),
                slot.planet_name().to_lowercase()
            ),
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

        bundle_note_images(
            &mut zip,
            &note.content,
            data_dir,
            settings,
            &mut bundled_images,
            None,
        )?;
    }

    zip.finish()
        .map_err(|err| format!("Failed to finalize ZIP archive: {err}"))?;
    Ok(written)
}

pub fn export_all_to_zip_full(
    notes: &[Note],
    void_notes: &[VoidNote],
    path: &Path,
    data_dir: Option<&Path>,
    settings: &Settings,
) -> Result<usize, String> {
    ensure_parent_dir(path).map_err(|err| format!("Failed to create output directory: {err}"))?;
    let file = File::create(path).map_err(|err| format!("Failed to create ZIP file: {err}"))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    let mut used_names = HashSet::new();
    let mut written = 0usize;
    let mut bundled_images = HashSet::new();
    let mut ephemeral_entries = Vec::new();
    let mut slotted_entries = Vec::new();
    let mut void_entries = Vec::new();
    let mut image_entries = Vec::new();

    for (idx, note) in notes.iter().enumerate() {
        let (title, body) = prepare_export_content(&note.content, settings);
        let prefix = match note.space {
            NoteSpace::Ephemeral => format!("note-{:03}", idx + 1),
            NoteSpace::Slotted(slot) => format!(
                "slot-{}-{}",
                slot.shortcut_number(),
                slot.planet_name().to_lowercase()
            ),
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
        match note.space {
            NoteSpace::Ephemeral => ephemeral_entries.push(candidate),
            NoteSpace::Slotted(_) => slotted_entries.push(candidate),
        }

        bundle_note_images(
            &mut zip,
            &note.content,
            data_dir,
            settings,
            &mut bundled_images,
            Some(&mut image_entries),
        )?;
    }

    for (idx, void_note) in void_notes.iter().enumerate() {
        let (title, _) = prepare_export_content(&void_note.content, settings);
        let slug = slugify_filename(&title);
        let base_name = if slug.is_empty() {
            format!("void/{:03}", idx + 1)
        } else {
            format!("void/{:03}-{slug}", idx + 1)
        };

        let mut candidate = format!("{base_name}.txt");
        let mut suffix = 2usize;
        while !used_names.insert(candidate.clone()) {
            candidate = format!("{base_name}-{suffix}.txt");
            suffix += 1;
        }

        zip.start_file(&candidate, options)
            .map_err(|err| format!("Failed to add '{candidate}' to ZIP: {err}"))?;
        zip.write_all(void_note.content.as_bytes())
            .map_err(|err| format!("Failed to write '{candidate}' to ZIP: {err}"))?;
        written += 1;
        void_entries.push(candidate);

        bundle_note_images(
            &mut zip,
            &void_note.content,
            data_dir,
            settings,
            &mut bundled_images,
            Some(&mut image_entries),
        )?;
    }

    let manifest = ExportManifest {
        version: 1,
        exported_at: Utc::now().to_rfc3339(),
        counts: ExportManifestCounts {
            total_notes: written,
            ephemeral: ephemeral_entries.len(),
            slotted: slotted_entries.len(),
            void: void_entries.len(),
            images: image_entries.len(),
        },
        spaces: ExportManifestSpaces {
            ephemeral: ephemeral_entries,
            slotted: slotted_entries,
            void: void_entries,
            images: image_entries,
        },
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|err| format!("Failed to serialize export manifest: {err}"))?;
    zip.start_file("manifest.json", options)
        .map_err(|err| format!("Failed to add 'manifest.json' to ZIP: {err}"))?;
    zip.write_all(manifest_json.as_bytes())
        .map_err(|err| format!("Failed to write 'manifest.json' to ZIP: {err}"))?;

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

    fn assert_valid_pdf_xref(bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.ends_with("%%EOF\n"));

        let xref_pos = bytes
            .windows(5)
            .position(|w| w == b"xref\n")
            .expect("xref table missing");
        assert!(
            text.contains(&format!("startxref\n{xref_pos}\n%%EOF\n")),
            "startxref does not match exact xref byte offset"
        );

        let xref_section =
            std::str::from_utf8(&bytes[xref_pos..]).expect("xref section should be valid ASCII");
        let mut lines = xref_section.lines();
        assert_eq!(lines.next(), Some("xref"));
        let header = lines.next().expect("xref header missing");
        let count: usize = header
            .strip_prefix("0 ")
            .expect("expected xref starting at 0")
            .parse()
            .expect("invalid xref count");

        assert_eq!(lines.next(), Some("0000000000 65535 f "));
        for obj_id in 1..count {
            let entry = lines.next().expect("missing xref entry");
            let offset: usize = entry[..10].parse().expect("invalid object offset");
            let expected_prefix = format!("{obj_id} 0 obj\n");
            assert!(
                bytes[offset..].starts_with(expected_prefix.as_bytes()),
                "xref entry for object {obj_id} at offset {offset} did not match '{expected_prefix}'"
            );
        }
    }

    #[test]
    fn pdf_export_renders_markdown_structure_and_strips_raw_delimiters() {
        let dir = std::env::temp_dir().join(format!("rustnotes-pdf-md-{}", uuid::Uuid::new_v4()));
        let pdf_path = dir.join("styled.pdf");
        let mut settings = Settings::default();
        settings.export_first_line_as_title = false;

        let md = "\
# Heading One
## Heading Two
### Heading Three
#### Heading Four
Plain **bold**, *italic*, ***both***, ~~struck~~, __under__, and `inline_code`.
Visit [Rust Lang](https://rust-lang.org) or [https://example.com](https://example.com).
> Quoted text with **emphasis**
---
// A gray comment line
```rust
fn main() {
    println!(\"hi\");
}
```
";

        export_to_pdf(md, &pdf_path, &settings).unwrap();
        let bytes = fs::read(&pdf_path).unwrap();
        assert_valid_pdf_xref(&bytes);
        let text = String::from_utf8_lossy(&bytes);

        // Standard Type1 fonts registered
        assert!(text.contains("/BaseFont /Helvetica >>"));
        assert!(text.contains("/BaseFont /Helvetica-Bold >>"));
        assert!(text.contains("/BaseFont /Helvetica-Oblique >>"));
        assert!(text.contains("/BaseFont /Helvetica-BoldOblique >>"));
        assert!(text.contains("/BaseFont /Courier >>"));

        // Heading sizes and bold font
        assert!(text.contains("/F2 16 Tf\n(Heading One) Tj"));
        assert!(text.contains("/F2 14 Tf\n(Heading Two) Tj"));
        assert!(text.contains("/F2 12.5 Tf\n(Heading Three) Tj"));
        assert!(text.contains("/F2 11.5 Tf\n(Heading Four) Tj"));

        // Inline styles
        assert!(text.contains("/F2 11 Tf\n(bold) Tj"));
        assert!(text.contains("/F3 11 Tf\n(italic) Tj"));
        assert!(text.contains("/F4 11 Tf\n(both) Tj"));
        assert!(text.contains("/F5 10 Tf\n(inline_code) Tj"));
        assert!(text.contains("struck"));
        assert!(text.contains("under"));

        // Markdown links rendered cleanly without raw brackets
        assert!(text.contains("Rust Lang \\(https://rust-lang.org\\)"));
        assert!(text.contains("https://example.com"));
        assert!(!text.contains("]("));
        assert!(!text.contains("[Rust Lang]"));

        // Blockquote indented, italic + bold-italic, with vertical gray bar
        assert!(text.contains("0.75 0.75 0.75 RG 1.5 w 58 "));
        assert!(text.contains("1 0 0 1 68 "));
        assert!(text.contains("/F3 11 Tf\n(Quoted text with ) Tj"));
        assert!(text.contains("/F4 11 Tf\n(emphasis) Tj"));

        // Horizontal rule drawn as vector stroke, not literal ---
        assert!(text.contains("0.78 0.78 0.78 RG 0.75 w 54 "));
        assert!(text.contains(" l S\n"));
        assert!(!text.contains("(---) Tj"));

        // Comment line rendered in oblique gray
        assert!(text.contains("0.45 0.45 0.45 rg\n"));
        assert!(text.contains("(// A gray comment line) Tj"));

        // Fenced code block rendered in Courier 9.5pt over light-gray rect with fill reset before BT
        assert!(text.contains("0.94 0.94 0.94 rg\n"));
        assert!(text.contains(" re f\n"));
        let rect_pos = text.find(" re f\n").unwrap();
        let reset_pos = text.find("0 0 0 rg\nBT\n").unwrap();
        assert!(rect_pos < reset_pos);
        assert!(text.contains("/F5 9.5 Tf\n(fn main\\(\\) {) Tj"));
        assert!(text.contains("1 0 0 1 62 "));

        // Raw markdown delimiters stripped
        assert!(!text.contains("**"));
        assert!(!text.contains("```"));
        assert!(!text.contains("### "));
        assert!(!text.contains("~~"));
        assert!(!text.contains("__"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_export_maintains_valid_xref_across_styled_multipage_document() {
        let dir = std::env::temp_dir().join(format!(
            "rustnotes-pdf-styled-multi-{}",
            uuid::Uuid::new_v4()
        ));
        let pdf_path = dir.join("multipage_styled.pdf");
        let settings = Settings::default();

        let mut note = String::from("# Styled Multi-Page Architecture Guide\n\n");
        for section in 1..=12 {
            note.push_str(&format!("## Section {section}: **Core** *Overview*\n"));
            note.push_str(&format!(
                "Paragraph with **bold**, *italic*, ***bold-italic***, `code_{section}`, and [Link {section}](https://example.com/{section}) that wraps cleanly across multiple columns without breaking syntax markers.\n"
            ));
            note.push_str(&format!("> Quote {section}: `inline` and **strong** note\n"));
            note.push_str("---\n");
            note.push_str("```rs\n");
            note.push_str(&format!("let value_{section} = {section} * 2;\n"));
            note.push_str("```\n");
            note.push_str(&format!("// Comment for section {section}\n\n"));
        }

        export_to_pdf(&note, &pdf_path, &settings).unwrap();
        let bytes = fs::read(&pdf_path).unwrap();
        assert_valid_pdf_xref(&bytes);

        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("/Count 1"));
        assert!(text.contains("/BaseFont /Helvetica-BoldOblique >>"));
        assert!(text.contains("/BaseFont /Courier >>"));
        assert!(!text.contains("```"));
        assert!(!text.contains("**Core**"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_export_full_bundles_all_spaces_void_manifest_and_images() {
        let dir = std::env::temp_dir().join(format!("rustnotes-zip-full-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("full.zip");
        let settings = Settings::default();
        let now = Utc::now();

        let eph_img_bytes = b"\x89PNG\r\n\x1a\neph-image-bytes".to_vec();
        let void_img_bytes = b"\x89PNG\r\n\x1a\nvoid-image-bytes".to_vec();
        let fake_img_bytes = b"\x89PNG\r\n\x1a\ncode-only-image".to_vec();
        let eph_rel = crate::storage::save_image_bytes(&dir, &eph_img_bytes, "png").unwrap();
        let void_rel = crate::storage::save_image_bytes(&dir, &void_img_bytes, "png").unwrap();
        let fake_rel = crate::storage::save_image_bytes(&dir, &fake_img_bytes, "png").unwrap();

        let notes = vec![
            Note {
                id: NoteId::new(),
                space: NoteSpace::Ephemeral,
                content: format!("Ephemeral Title\nBody text\n![pic]({eph_rel})"),
                stack_order: 2,
                created_at: now,
                updated_at: now,
            },
            Note {
                id: NoteId::new(),
                space: NoteSpace::Ephemeral,
                content: format!("code: rs\nlet s = \"![not_an_image]({fake_rel})\";"),
                stack_order: 1,
                created_at: now,
                updated_at: now,
            },
            Note {
                id: NoteId::new(),
                space: NoteSpace::Slotted(SlotIndex::new(0).unwrap()),
                content: "Zeus Note\nSlotted content".into(),
                stack_order: 0,
                created_at: now,
                updated_at: now,
            },
        ];
        let void_notes = vec![VoidNote {
            id: NoteId::new(),
            content: format!("Archived Draft\nFull void body\n![vpic]({void_rel})"),
            original_stack_order: 5,
            deleted_at: now,
            created_at: now,
            updated_at: now,
        }];

        let count =
            export_all_to_zip_full(&notes, &void_notes, &zip_path, Some(&dir), &settings).unwrap();
        assert_eq!(count, 4);

        let file = File::open(&zip_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut entries: std::collections::HashMap<String, Vec<u8>> =
            std::collections::HashMap::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut buf).unwrap();
            entries.insert(name, buf);
        }

        // Ephemeral and slotted notes exported
        assert!(entries
            .iter()
            .any(|(k, v)| k.starts_with("note-") && String::from_utf8_lossy(v).contains("Ephemeral Title")));
        assert!(entries
            .iter()
            .any(|(k, v)| k.starts_with("slot-1-") && String::from_utf8_lossy(v).contains("Slotted content")));

        // Void note exported under void/<index>-<sanitized-title>.txt with full body
        let void_entry = entries
            .iter()
            .find(|(k, _)| k.starts_with("void/001-archived-draft"))
            .expect("missing void note entry");
        let void_text = String::from_utf8_lossy(void_entry.1);
        assert!(void_text.contains("Full void body"));
        assert!(void_text.contains(&void_rel));

        // Images from ephemeral and void bundled byte-for-byte; code note string NOT bundled
        assert_eq!(entries.get(&eph_rel).map(Vec::as_slice), Some(eph_img_bytes.as_slice()));
        assert_eq!(entries.get(&void_rel).map(Vec::as_slice), Some(void_img_bytes.as_slice()));
        assert!(!entries.contains_key(&fake_rel));

        // Manifest summarizes counts and spaces
        let manifest_raw = entries.get("manifest.json").expect("missing manifest.json");
        let manifest: serde_json::Value = serde_json::from_slice(manifest_raw).unwrap();
        assert_eq!(manifest["counts"]["total_notes"], 4);
        assert_eq!(manifest["counts"]["ephemeral"], 2);
        assert_eq!(manifest["counts"]["slotted"], 1);
        assert_eq!(manifest["counts"]["void"], 1);
        assert_eq!(manifest["counts"]["images"], 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
