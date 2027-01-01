use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{
    col, el, row, text, text_input, Block, ClipboardContent, CodeBlockStyle, Color, Cursor,
    DisplayMap, El, FieldMenuContext, InputPress, Key, KeyEvent, LineFill, Link, LinkPaint,
    PopupEntry, PopupItem, PopupMenu, RichStyle, ScrollSpec, Span, SurfaceFit, TextEdit,
    TextHighlight, Tx, MAX_LIST_LEVEL,
};

use crate::domain::{KeywordKind, NoteId, PaperType, Settings};
use crate::engine::aggregate::{
    evaluate_avg_note, evaluate_count_note, evaluate_sum_note, AvgResult, CountResult, SumResult,
};
use crate::engine::autopaste::parse_autopaste_command;
use crate::engine::checklist::{
    apply_check_trigger_if_typed, cycle_list_marker, handle_enter_in_list, indent_line,
    indent_lines, outdent_line, outdent_lines, parse_list_lines_with_doc,
    parse_list_lines_with_fences, parse_single_non_numbered_list_line, renumber_lists,
    toggle_check_lines, LineMarkerKind, ParsedListLine,
};
use crate::engine::clipboard::{cut_current_line, prepare_copy, transform_paste};
use crate::engine::code::{tokenize_lines, CodeToken, TokenKind};
use crate::engine::keyword::{apply_slash_keyword, parse_header, slash_command_items, NoteHeader};
use crate::engine::links::{detect_links_from_doc, link_at_offset, DetectedLink};
use crate::engine::markdown::{
    blockquote_prefix_len, classify_non_fence_line, cycle_heading_lines,
    find_code_fence_blocks_detailed, insert_markdown_link, move_lines, parse_document,
    parse_inline_slice_with_buf, parse_table_row_pipes_into, toggle_comment_lines,
    toggle_wrap_markdown, CodeFenceBlock, ConcealGroup, InlineParseResult, LineKind,
    MarkdownImage, ParsedDocument, StyledSpan,
};
use crate::engine::math::{
    autocomplete_variables, evaluate_math_note_with_start, MathContext, MathEvaluation,
    MathLineResult,
};
use crate::engine::timer::{parse_timer_command, TimerCommand};
use crate::extensions::{parse_extension_trigger, CommandType, ExtensionRegistry};
use crate::storage::{is_supported_image_file, resolve_image_path};
use crate::ui::app::{AppImageCache, LightboxImage, RustNotesApp};
use crate::ui::fonts::{note_text_style, ui_text_style};
use crate::ui::paper::{paper_canvas, paper_line_height};
use crate::ui::scrollbar::{scrollbar_colors_for_theme, with_vertical_scrollbar};
use crate::ui::theme::{hex_to_color, hex_to_color_alpha, ThemePalette};

pub const PRIMARY_EDITOR_KEY: &str = "note-editor-primary";
pub const SECONDARY_EDITOR_KEY: &str = "note-editor-secondary";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorPlacement {
    Start,
    End,
    Byte(usize),
}

#[derive(Clone, Debug, Default)]
pub enum PaneSummaryInfo {
    #[default]
    None,
    Sum(String),
    Avg {
        formatted: String,
        count: usize,
    },
    Count(CountResult),
}

#[derive(Clone, Debug)]
pub struct CachedNoteParse {
    pub note_id: NoteId,
    pub text_len: usize,
    pub text_hash: u64,
    pub settings_fingerprint: u64,
    pub header: NoteHeader,
    pub doc: ParsedDocument,
    pub list_lines: Vec<ParsedListLine>,
    pub list_inline_parses: Vec<Option<InlineParseResult>>,
    pub links: Arc<Vec<DetectedLink>>,
    pub math_eval: Option<MathEvaluation>,
    pub sum_eval: Option<SumResult>,
    pub avg_eval: Option<AvgResult>,
    pub count_eval: Option<CountResult>,
    pub code_line_tokens: Vec<Option<Vec<CodeToken>>>,
    pub table_col_widths: HashMap<usize, Vec<usize>>,
}

fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn settings_parse_fingerprint(
    settings: &Settings,
    currency_rates: &BTreeMap<String, f64>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    settings.enable_keywords.hash(&mut hasher);
    settings.keyword_aliases.list.hash(&mut hasher);
    settings.keyword_aliases.math.hash(&mut hasher);
    settings.keyword_aliases.sum.hash(&mut hasher);
    settings.keyword_aliases.average.hash(&mut hasher);
    settings.keyword_aliases.count.hash(&mut hasher);
    settings.keyword_aliases.code.hash(&mut hasher);
    settings.auto_bullets.hash(&mut hasher);
    settings.auto_checkboxes.hash(&mut hasher);
    settings.auto_numbered_lists.hash(&mut hasher);
    settings.default_list_style.hash(&mut hasher);
    settings.detect_and_highlight_links.hash(&mut hasher);
    settings.default_code_language.hash(&mut hasher);
    settings.math_significant_digits.hash(&mut hasher);
    settings.math_thousands_separator.hash(&mut hasher);
    settings.math_ans_keyword.hash(&mut hasher);
    settings.math_primary_currency_symbol.hash(&mut hasher);
    settings.math_primary_currency.hash(&mut hasher);
    settings.math_secondary_currency.hash(&mut hasher);
    settings.math_custom_rates.len().hash(&mut hasher);
    for (k, v) in &settings.math_custom_rates {
        k.hash(&mut hasher);
        v.to_bits().hash(&mut hasher);
    }
    currency_rates.len().hash(&mut hasher);
    for (k, v) in currency_rates {
        k.hash(&mut hasher);
        v.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn compute_code_line_tokens(
    content: &str,
    header: &NoteHeader,
    doc: &ParsedDocument,
    settings: &Settings,
) -> Vec<Option<Vec<CodeToken>>> {
    let is_code_note = header.kind == Some(KeywordKind::Code);
    if !is_code_note && doc.fences.is_empty() {
        return Vec::new();
    }
    let code_lang = header
        .code_language
        .as_deref()
        .unwrap_or(&settings.default_code_language);
    let mut code_line_tokens: Vec<Option<Vec<CodeToken>>> = vec![None; doc.lines.len()];

    if is_code_note {
        let start_idx = usize::from(header.kind.is_some());
        if start_idx < doc.lines.len() {
            let slices: Vec<&str> = doc.lines[start_idx..]
                .iter()
                .map(|l| content.get(l.range.clone()).unwrap_or(""))
                .collect();
            for (rel, toks) in tokenize_lines(&slices, code_lang).into_iter().enumerate() {
                code_line_tokens[start_idx + rel] = Some(toks);
            }
        }
    } else {
        for fence in &doc.fences {
            let lang = if fence.language.is_empty() {
                code_lang
            } else {
                fence.language.as_str()
            };
            let mut body_indices = Vec::new();
            let mut body_slices = Vec::new();
            for line_idx in (fence.start_line + 1)..=fence.end_line {
                if let Some(l) = doc.lines.get(line_idx) {
                    if l.kind == LineKind::CodeBlockBody {
                        body_indices.push(line_idx);
                        body_slices.push(content.get(l.range.clone()).unwrap_or(""));
                    }
                }
            }
            if !body_slices.is_empty() {
                for (idx, toks) in body_indices
                    .into_iter()
                    .zip(tokenize_lines(&body_slices, lang))
                {
                    code_line_tokens[idx] = Some(toks);
                }
            }
        }
    }

    code_line_tokens
}

fn compute_list_inline_parses(
    content: &str,
    header: &NoteHeader,
    doc: &ParsedDocument,
    list_lines: &[ParsedListLine],
) -> Vec<Option<InlineParseResult>> {
    let is_code_note = header.kind == Some(KeywordKind::Code);
    if is_code_note || list_lines.is_empty() {
        return Vec::new();
    }
    let has_any_marker = list_lines.iter().any(|l| l.marker.is_some());
    if !has_any_marker {
        return Vec::new();
    }

    let mut out: Vec<Option<InlineParseResult>> = vec![None; doc.lines.len()];
    let mut inline_buf = String::with_capacity(128);

    for line in &doc.lines {
        let line_idx = line.line_index;
        if (line_idx == 0 && header.kind.is_some())
            || matches!(
                line.kind,
                LineKind::CodeBlockBody
                    | LineKind::CodeFence
                    | LineKind::Comment
                    | LineKind::HorizontalRule
                    | LineKind::TableHeader
                    | LineKind::TableDelimiter
                    | LineKind::TableRow
            )
        {
            continue;
        }
        let Some(parsed) = list_lines.get(line_idx) else {
            continue;
        };
        if parsed.marker.is_none() {
            continue;
        }
        let clean_line = content.get(line.range.clone()).unwrap_or("");
        let clean_len = clean_line.len();
        let prefix_len = clean_len.saturating_sub(parsed.text.len());
        let body_offset_in_line = match &parsed.marker {
            Some(LineMarkerKind::Bullet) => prefix_len,
            Some(LineMarkerKind::Checkbox { .. }) | Some(LineMarkerKind::Numbered { .. }) => {
                let indent_len = clean_line
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count();
                if prefix_len > indent_len {
                    prefix_len
                } else {
                    0
                }
            }
            None => 0,
        };
        if body_offset_in_line > 0 && line.range.start + body_offset_in_line < line.range.end {
            let body_abs_start = line.range.start + body_offset_in_line;
            out[line_idx] = Some(parse_inline_slice_with_buf(
                &clean_line[body_offset_in_line..],
                body_abs_start,
                line_idx,
                &mut inline_buf,
            ));
        }
    }

    out
}

fn compute_note_parse(
    note_id: &NoteId,
    content: &str,
    text_hash: u64,
    settings_fp: u64,
    settings: &Settings,
    currency_rates: &BTreeMap<String, f64>,
) -> CachedNoteParse {
    let header = parse_header(content, settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
    let skip_first_line = header.kind.is_some();
    let doc = parse_document(content, skip_first_line, is_code_note);
    let list_lines =
        parse_list_lines_with_doc(content, is_list_note, is_code_note, settings, &doc);
    let list_inline_parses = compute_list_inline_parses(content, &header, &doc, &list_lines);
    let code_line_tokens = compute_code_line_tokens(content, &header, &doc, settings);
    let table_col_widths = compute_all_table_col_widths(content, &doc);
    let links = Arc::new(detect_links_from_doc(
        content,
        &doc,
        is_code_note || !settings.detect_and_highlight_links,
    ));

    let (math_eval, sum_eval, avg_eval, count_eval) = match header.kind {
        Some(KeywordKind::Math) => {
            let ctx = MathContext::from_settings(settings, currency_rates);
            (
                Some(evaluate_math_note_with_start(
                    content,
                    header.body_start_line,
                    &ctx,
                )),
                None,
                None,
                None,
            )
        }
        Some(KeywordKind::Sum) => {
            let ctx = MathContext::from_settings(settings, currency_rates);
            (
                None,
                Some(evaluate_sum_note(content, header.body_start_line, &ctx)),
                None,
                None,
            )
        }
        Some(KeywordKind::Average) => {
            let ctx = MathContext::from_settings(settings, currency_rates);
            (
                None,
                None,
                Some(evaluate_avg_note(content, header.body_start_line, &ctx)),
                None,
            )
        }
        Some(KeywordKind::Count) => (
            None,
            None,
            None,
            Some(evaluate_count_note(content, header.body_start_line)),
        ),
        _ => (None, None, None, None),
    };

    CachedNoteParse {
        note_id: note_id.clone(),
        text_len: content.len(),
        text_hash,
        settings_fingerprint: settings_fp,
        header,
        doc,
        list_lines,
        list_inline_parses,
        links,
        math_eval,
        sum_eval,
        avg_eval,
        count_eval,
        code_line_tokens,
        table_col_widths,
    }
}

pub const MAX_SAVED_NOTE_EDITS: usize = 64;

#[derive(Clone, Debug)]
pub struct NotePaneState {
    pub pane_id: &'static str,
    pub editor_key: &'static str,
    pub note_id: Option<NoteId>,
    pub edit: TextEdit,
    saved_edits: HashMap<NoteId, (TextEdit, u64)>,
    saved_edit_tick: u64,
    pub cached_parse: Option<CachedNoteParse>,
    pub scroll_offset_y: f32,
    pub expanded_links: HashSet<String>,
    pub last_cursor_byte: usize,
    pub last_selection: Option<(usize, usize)>,
    pub pending_cursor_placement: Option<CursorPlacement>,
    pub slash_menu_open: bool,
    pub ext_menu_query: Option<(usize, String)>,
    pub var_autocomplete_prefix: Option<(usize, String)>,
    pub selected_popup_idx: usize,
    pub request_focus: bool,
    pub summary_info: PaneSummaryInfo,
}

#[inline]
fn shift_usize(val: usize, delta: isize) -> usize {
    (val as isize + delta) as usize
}

#[inline]
fn shift_range(r: &mut Range<usize>, delta: isize) {
    r.start = shift_usize(r.start, delta);
    r.end = shift_usize(r.end, delta);
}

fn shift_inline_parse_result(res: &mut InlineParseResult, delta: isize) {
    for sp in &mut res.spans {
        shift_range(&mut sp.range, delta);
    }
    for cg in &mut res.conceal_groups {
        shift_range(&mut cg.reveal_range, delta);
        for r in &mut cg.conceal_ranges {
            shift_range(r, delta);
        }
    }
    for link in &mut res.links {
        shift_range(&mut link.full_range, delta);
        shift_range(&mut link.label_range, delta);
    }
    for img in &mut res.images {
        shift_range(&mut img.full_range, delta);
    }
    for (outer, inner) in &mut res.code_spans {
        shift_range(outer, delta);
        shift_range(inner, delta);
    }
}

fn list_body_offset_in_line(clean_line: &str, parsed: &ParsedListLine) -> usize {
    let prefix_len = clean_line.len().saturating_sub(parsed.text.len());
    match &parsed.marker {
        Some(LineMarkerKind::Bullet) => prefix_len,
        Some(LineMarkerKind::Checkbox { .. }) | Some(LineMarkerKind::Numbered { .. }) => {
            let indent_len = clean_line
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            if prefix_len > indent_len {
                prefix_len
            } else {
                0
            }
        }
        None => 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn try_update_note_parse_incremental(
    cached: &mut CachedNoteParse,
    note_id: &NoteId,
    old_text: &str,
    new_text: &str,
    new_text_hash: u64,
    settings_fp: u64,
    settings: &Settings,
    currency_rates: &BTreeMap<String, f64>,
) -> bool {
    if &cached.note_id != note_id
        || cached.settings_fingerprint != settings_fp
        || cached.text_len != old_text.len()
        || cached.header.kind == Some(KeywordKind::Code)
        || old_text.is_empty()
        || new_text.is_empty()
    {
        return false;
    }

    let old_bytes = old_text.as_bytes();
    let new_bytes = new_text.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());
    let mut prefix = 0usize;
    while prefix < min_len && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    let max_suffix = min_len - prefix;
    while suffix < max_suffix
        && old_bytes[old_bytes.len() - 1 - suffix] == new_bytes[new_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_changed = &old_bytes[prefix..old_bytes.len() - suffix];
    let new_changed = &new_bytes[prefix..new_bytes.len() - suffix];
    if old_changed.contains(&b'\n')
        || new_changed.contains(&b'\n')
        || old_changed.contains(&b'\r')
        || new_changed.contains(&b'\r')
    {
        return false;
    }

    let line_idx = cached.doc.lines.partition_point(|l| l.raw_end < prefix);
    if line_idx == 0 || line_idx >= cached.doc.lines.len() {
        return false;
    }

    let old_line = &cached.doc.lines[line_idx];
    if old_line.kind == LineKind::CodeFence || old_line.kind.is_table() {
        return false;
    }
    let old_line_kind = old_line.kind;
    let old_line_start = old_line.range.start;
    let old_clean_end = old_line.range.end;
    let old_raw_end = old_line.raw_end;
    if prefix < old_line_start || (old_bytes.len() - suffix) > old_raw_end {
        return false;
    }

    let delta = new_text.len() as isize - old_text.len() as isize;
    let new_raw_end = shift_usize(old_raw_end, delta);
    let Some(new_raw_line) = new_text.get(old_line_start..new_raw_end) else {
        return false;
    };
    let new_clean_line = new_raw_line.strip_suffix('\r').unwrap_or(new_raw_line);
    let new_clean_end = old_line_start + new_clean_line.len();
    let old_clean_line = old_text.get(old_line_start..old_clean_end).unwrap_or("");

    // Fast path for edits inside a fenced code block body (without typing a closing fence)
    if old_line_kind == LineKind::CodeBlockBody {
        let trimmed = new_clean_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            return false;
        }
        let Some(fence_pos) = cached
            .doc
            .fences
            .iter()
            .position(|f| f.start_line < line_idx && line_idx <= f.end_line)
        else {
            return false;
        };

        {
            let line = &mut cached.doc.lines[line_idx];
            line.range = old_line_start..new_clean_end;
            line.raw_end = new_raw_end;
        }
        if delta != 0 {
            for line in &mut cached.doc.lines[line_idx + 1..] {
                shift_range(&mut line.range, delta);
                line.raw_end = shift_usize(line.raw_end, delta);
                if let Some(pr) = &mut line.prefix_range {
                    shift_range(pr, delta);
                }
                line.body_start = shift_usize(line.body_start, delta);
            }
            {
                let f = &mut cached.doc.fences[fence_pos];
                f.end_byte = shift_usize(f.end_byte, delta);
                f.body_end_byte = shift_usize(f.body_end_byte, delta);
            }
            for fence in &mut cached.doc.fences[fence_pos + 1..] {
                fence.start_byte = shift_usize(fence.start_byte, delta);
                fence.end_byte = shift_usize(fence.end_byte, delta);
                fence.body_start_byte = shift_usize(fence.body_start_byte, delta);
                fence.body_end_byte = shift_usize(fence.body_end_byte, delta);
            }
            let s1 = cached
                .doc
                .inline_spans
                .partition_point(|s| s.range.start <= old_raw_end);
            for sp in &mut cached.doc.inline_spans[s1..] {
                shift_range(&mut sp.range, delta);
            }
            let c1 = cached
                .doc
                .conceal_groups
                .partition_point(|g| g.line_index <= line_idx);
            for cg in &mut cached.doc.conceal_groups[c1..] {
                shift_range(&mut cg.reveal_range, delta);
                for r in &mut cg.conceal_ranges {
                    shift_range(r, delta);
                }
            }
            let l1 = cached
                .doc
                .links
                .partition_point(|l| l.full_range.start <= old_raw_end);
            for link in &mut cached.doc.links[l1..] {
                shift_range(&mut link.full_range, delta);
                shift_range(&mut link.label_range, delta);
            }
            let i1 = cached
                .doc
                .images
                .partition_point(|im| im.line_index <= line_idx);
            for im in &mut cached.doc.images[i1..] {
                shift_range(&mut im.full_range, delta);
            }
            let cs1 = cached
                .doc
                .inline_code_spans
                .partition_point(|(o, _)| o.start <= old_raw_end);
            for (outer, inner) in &mut cached.doc.inline_code_spans[cs1..] {
                shift_range(outer, delta);
                shift_range(inner, delta);
            }
            if !cached.list_inline_parses.is_empty() {
                for entry in cached.list_inline_parses[line_idx + 1..].iter_mut().flatten() {
                    shift_inline_parse_result(entry, delta);
                }
            }
            if !cached.links.is_empty() {
                let links_mut = Arc::make_mut(&mut cached.links);
                let first_after = links_mut.partition_point(|l| l.range.start <= old_raw_end);
                for link in &mut links_mut[first_after..] {
                    shift_range(&mut link.range, delta);
                    shift_range(&mut link.label_range, delta);
                }
            }
        }
        if let Some(ll) = cached.list_lines.get_mut(line_idx) {
            ll.text = new_clean_line.to_owned();
        }
        // Re-tokenize ONLY the edited fenced code block
        let fence = &cached.doc.fences[fence_pos];
        let default_lang = cached
            .header
            .code_language
            .as_deref()
            .unwrap_or(&settings.default_code_language);
        let lang = if fence.language.is_empty() {
            default_lang
        } else {
            fence.language.as_str()
        };
        let mut body_indices = Vec::new();
        let mut body_slices = Vec::new();
        for idx in (fence.start_line + 1)..=fence.end_line {
            if let Some(l) = cached.doc.lines.get(idx) {
                if l.kind == LineKind::CodeBlockBody {
                    body_indices.push(idx);
                    body_slices.push(new_text.get(l.range.clone()).unwrap_or(""));
                }
            }
        }
        if !body_slices.is_empty() && cached.code_line_tokens.len() == cached.doc.lines.len() {
            for (idx, toks) in body_indices
                .into_iter()
                .zip(tokenize_lines(&body_slices, lang))
            {
                cached.code_line_tokens[idx] = Some(toks);
            }
        }
        cached.text_len = new_text.len();
        cached.text_hash = new_text_hash;
        return true;
    }

    let prev_touches_table = line_idx > 0
        && (cached.doc.lines[line_idx - 1].kind.is_table()
            || old_text
                .get(cached.doc.lines[line_idx - 1].range.clone())
                .is_some_and(|l| l.contains('|')));
    let next_touches_table = line_idx + 1 < cached.doc.lines.len()
        && (cached.doc.lines[line_idx + 1].kind.is_table()
            || old_text
                .get(cached.doc.lines[line_idx + 1].range.clone())
                .is_some_and(|l| l.contains('|')));
    if prev_touches_table
        || next_touches_table
        || old_clean_line.contains('|')
        || new_clean_line.contains('|')
    {
        return false;
    }

    let Some((new_kind, new_prefix_range, new_body_start)) =
        classify_non_fence_line(new_clean_line, old_line_start, new_clean_end)
    else {
        return false;
    };

    let is_list_note = cached.header.kind == Some(KeywordKind::List);
    let new_list_line = if let Some(old_ll) = cached.list_lines.get(line_idx) {
        if matches!(old_ll.marker, Some(LineMarkerKind::Numbered { .. })) {
            let old_prefix_len = old_clean_line.len().saturating_sub(old_ll.text.len());
            if old_prefix_len == 0
                || prefix < old_line_start + old_prefix_len
                || new_clean_line.len() < old_prefix_len
                || new_clean_line.as_bytes()[..old_prefix_len]
                    != old_clean_line.as_bytes()[..old_prefix_len]
            {
                return false;
            }
            let mut updated = old_ll.clone();
            updated.text = new_clean_line[old_prefix_len..].to_owned();
            updated
        } else {
            let Some(parsed) = parse_single_non_numbered_list_line(
                new_clean_line,
                line_idx,
                is_list_note,
                settings,
            ) else {
                return false;
            };
            parsed
        }
    } else {
        return false;
    };
    if new_list_line.marker.is_some() && cached.list_inline_parses.is_empty() {
        return false;
    }

    // 1. Update edited line + shift subsequent lines and fences
    {
        let line = &mut cached.doc.lines[line_idx];
        line.range = old_line_start..new_clean_end;
        line.raw_end = new_raw_end;
        line.kind = new_kind;
        line.prefix_range = new_prefix_range;
        line.body_start = new_body_start;
    }
    if delta != 0 {
        for line in &mut cached.doc.lines[line_idx + 1..] {
            shift_range(&mut line.range, delta);
            line.raw_end = shift_usize(line.raw_end, delta);
            if let Some(pr) = &mut line.prefix_range {
                shift_range(pr, delta);
            }
            line.body_start = shift_usize(line.body_start, delta);
        }
        for fence in &mut cached.doc.fences {
            if fence.start_line > line_idx {
                fence.start_byte = shift_usize(fence.start_byte, delta);
                fence.end_byte = shift_usize(fence.end_byte, delta);
                fence.body_start_byte = shift_usize(fence.body_start_byte, delta);
                fence.body_end_byte = shift_usize(fence.body_end_byte, delta);
            }
        }
    }

    // 2. Re-parse inline markdown for ONLY the edited line & splice/shift doc vectors
    let mut inline_buf = String::new();
    let new_inline = if matches!(
        new_kind,
        LineKind::Normal | LineKind::Heading(_) | LineKind::BlockQuote
    ) && new_body_start < new_clean_end
    {
        parse_inline_slice_with_buf(
            &new_text[new_body_start..new_clean_end],
            new_body_start,
            line_idx,
            &mut inline_buf,
        )
    } else {
        InlineParseResult::default()
    };

    let s0 = cached
        .doc
        .inline_spans
        .partition_point(|s| s.range.start < old_line_start);
    let s1 = cached
        .doc
        .inline_spans
        .partition_point(|s| s.range.start <= old_raw_end);
    if delta != 0 {
        for sp in &mut cached.doc.inline_spans[s1..] {
            shift_range(&mut sp.range, delta);
        }
    }
    cached.doc.inline_spans.splice(s0..s1, new_inline.spans);

    let c0 = cached
        .doc
        .conceal_groups
        .partition_point(|g| g.line_index < line_idx);
    let c1 = cached
        .doc
        .conceal_groups
        .partition_point(|g| g.line_index <= line_idx);
    if delta != 0 {
        for cg in &mut cached.doc.conceal_groups[c1..] {
            shift_range(&mut cg.reveal_range, delta);
            for r in &mut cg.conceal_ranges {
                shift_range(r, delta);
            }
        }
    }
    cached
        .doc
        .conceal_groups
        .splice(c0..c1, new_inline.conceal_groups);

    let l0 = cached
        .doc
        .links
        .partition_point(|l| l.full_range.start < old_line_start);
    let l1 = cached
        .doc
        .links
        .partition_point(|l| l.full_range.start <= old_raw_end);
    let had_doc_link = l0 < l1;
    let has_new_doc_link = !new_inline.links.is_empty();
    if delta != 0 {
        for link in &mut cached.doc.links[l1..] {
            shift_range(&mut link.full_range, delta);
            shift_range(&mut link.label_range, delta);
        }
    }
    cached.doc.links.splice(l0..l1, new_inline.links);

    let i0 = cached
        .doc
        .images
        .partition_point(|im| im.line_index < line_idx);
    let i1 = cached
        .doc
        .images
        .partition_point(|im| im.line_index <= line_idx);
    if delta != 0 {
        for im in &mut cached.doc.images[i1..] {
            shift_range(&mut im.full_range, delta);
        }
    }
    cached.doc.images.splice(i0..i1, new_inline.images);

    let cs0 = cached
        .doc
        .inline_code_spans
        .partition_point(|(o, _)| o.start < old_line_start);
    let cs1 = cached
        .doc
        .inline_code_spans
        .partition_point(|(o, _)| o.start <= old_raw_end);
    if delta != 0 {
        for (outer, inner) in &mut cached.doc.inline_code_spans[cs1..] {
            shift_range(outer, delta);
            shift_range(inner, delta);
        }
    }
    cached
        .doc
        .inline_code_spans
        .splice(cs0..cs1, new_inline.code_spans);

    // 3. Update list line + list_inline_parses
    if line_idx < cached.list_lines.len() {
        cached.list_lines[line_idx] = new_list_line;
    }
    if !cached.list_inline_parses.is_empty() {
        if delta != 0 {
            for entry in cached.list_inline_parses[line_idx + 1..].iter_mut().flatten() {
                shift_inline_parse_result(entry, delta);
            }
        }
        let body_off = if matches!(
            new_kind,
            LineKind::CodeBlockBody
                | LineKind::CodeFence
                | LineKind::Comment
                | LineKind::HorizontalRule
                | LineKind::TableHeader
                | LineKind::TableDelimiter
                | LineKind::TableRow
        ) {
            0
        } else {
            list_body_offset_in_line(new_clean_line, &cached.list_lines[line_idx])
        };
        cached.list_inline_parses[line_idx] =
            if body_off > 0 && old_line_start + body_off < new_clean_end {
                Some(parse_inline_slice_with_buf(
                    &new_clean_line[body_off..],
                    old_line_start + body_off,
                    line_idx,
                    &mut inline_buf,
                ))
            } else {
                None
            };
    }

    // 4. Update links: shift offsets when the edited line touches no links/URLs
    let link_touched = had_doc_link
        || has_new_doc_link
        || old_clean_line.contains("http")
        || new_clean_line.contains("http")
        || cached
            .links
            .iter()
            .any(|l| l.range.start >= old_line_start && l.range.end <= old_raw_end);
    if link_touched {
        cached.links = Arc::new(detect_links_from_doc(
            new_text,
            &cached.doc,
            !settings.detect_and_highlight_links,
        ));
    } else if delta != 0 && !cached.links.is_empty() {
        let links_mut = Arc::make_mut(&mut cached.links);
        let first_after = links_mut.partition_point(|l| l.range.start <= old_raw_end);
        for link in &mut links_mut[first_after..] {
            shift_range(&mut link.range, delta);
            shift_range(&mut link.label_range, delta);
        }
    }

    // 5. Update keyword evaluation only when affected
    match cached.header.kind {
        Some(KeywordKind::Math) => {
            let line_affects_math = cached
                .math_eval
                .as_ref()
                .is_some_and(|m| m.line_results.contains_key(&line_idx))
                || old_clean_line.contains(':')
                || new_clean_line.contains(':')
                || old_clean_line.trim_end().ends_with('=')
                || new_clean_line.trim_end().ends_with('=');
            if line_affects_math {
                let ctx = MathContext::from_settings(settings, currency_rates);
                cached.math_eval = Some(evaluate_math_note_with_start(
                    new_text,
                    cached.header.body_start_line,
                    &ctx,
                ));
            }
        }
        Some(KeywordKind::Sum) => {
            let ctx = MathContext::from_settings(settings, currency_rates);
            cached.sum_eval = Some(evaluate_sum_note(
                new_text,
                cached.header.body_start_line,
                &ctx,
            ));
        }
        Some(KeywordKind::Average) => {
            let ctx = MathContext::from_settings(settings, currency_rates);
            cached.avg_eval = Some(evaluate_avg_note(
                new_text,
                cached.header.body_start_line,
                &ctx,
            ));
        }
        Some(KeywordKind::Count) => {
            cached.count_eval = Some(evaluate_count_note(new_text, cached.header.body_start_line));
        }
        _ => {}
    }

    cached.text_len = new_text.len();
    cached.text_hash = new_text_hash;
    true
}

impl NotePaneState {
    pub fn new(pane_id: &'static str) -> Self {
        let editor_key = if pane_id == "secondary" {
            SECONDARY_EDITOR_KEY
        } else {
            PRIMARY_EDITOR_KEY
        };
        Self {
            pane_id,
            editor_key,
            note_id: None,
            edit: TextEdit::default(),
            saved_edits: HashMap::new(),
            saved_edit_tick: 0,
            cached_parse: None,
            scroll_offset_y: 0.0,
            expanded_links: HashSet::new(),
            last_cursor_byte: 0,
            last_selection: None,
            pending_cursor_placement: None,
            slash_menu_open: false,
            ext_menu_query: None,
            var_autocomplete_prefix: None,
            selected_popup_idx: 0,
            request_focus: false,
            summary_info: PaneSummaryInfo::None,
        }
    }

    pub fn ensure_parse_cache(
        &mut self,
        note_id: &NoteId,
        settings: &Settings,
        currency_rates: &BTreeMap<String, f64>,
    ) {
        let text_len = self.edit.text.len();
        let text_hash = hash_text(&self.edit.text);
        let fp = settings_parse_fingerprint(settings, currency_rates);
        let hit = self.cached_parse.as_ref().is_some_and(|c| {
            &c.note_id == note_id
                && c.text_len == text_len
                && c.text_hash == text_hash
                && c.settings_fingerprint == fp
        });
        if !hit {
            self.cached_parse = Some(compute_note_parse(
                note_id,
                &self.edit.text,
                text_hash,
                fp,
                settings,
                currency_rates,
            ));
        }
    }

    pub fn update_parse_cache_for_edit(
        &mut self,
        note_id: &NoteId,
        old_text: &str,
        settings: &Settings,
        currency_rates: &BTreeMap<String, f64>,
    ) {
        let text_len = self.edit.text.len();
        let text_hash = hash_text(&self.edit.text);
        let fp = settings_parse_fingerprint(settings, currency_rates);
        if let Some(cached) = self.cached_parse.as_mut() {
            if &cached.note_id == note_id
                && cached.text_len == text_len
                && cached.text_hash == text_hash
                && cached.settings_fingerprint == fp
            {
                return;
            }
            if try_update_note_parse_incremental(
                cached,
                note_id,
                old_text,
                &self.edit.text,
                text_hash,
                fp,
                settings,
                currency_rates,
            ) {
                return;
            }
        }
        self.cached_parse = Some(compute_note_parse(
            note_id,
            &self.edit.text,
            text_hash,
            fp,
            settings,
            currency_rates,
        ));
    }

    pub fn update_popovers_from_cache(&mut self, settings: &Settings) {
        let content = self.edit.text.as_str();
        let cur_byte = clamp_char_boundary(content, self.last_cursor_byte);
        let cur_line_idx = line_index_at_byte(content, cur_byte);
        let (line_start, _line_end) = line_bounds_at_byte(content, cur_byte);
        let before_cursor = &content[line_start..cur_byte];

        let header_kind = self
            .cached_parse
            .as_ref()
            .map(|c| c.header.kind)
            .unwrap_or_else(|| parse_header(content, settings).kind);

        let first_line = content.split('\n').next().unwrap_or("");
        self.slash_menu_open = settings.enable_keywords
            && cur_line_idx == 0
            && first_line.trim() == "/"
            && header_kind.is_none();

        if settings.enable_extensions {
            let next_ext =
                parse_extension_trigger(before_cursor).map(|(start, name, _)| (start, name));
            if next_ext != self.ext_menu_query {
                self.selected_popup_idx = 0;
            }
            self.ext_menu_query = next_ext;
        } else {
            self.ext_menu_query = None;
        }

        if header_kind == Some(KeywordKind::Math) {
            if let Some(m) = self.cached_parse.as_ref().and_then(|c| c.math_eval.as_ref()) {
                let next_var = extract_var_prefix(before_cursor)
                    .filter(|(_, prefix)| !autocomplete_variables(prefix, m).is_empty());
                if next_var != self.var_autocomplete_prefix {
                    self.selected_popup_idx = 0;
                }
                self.var_autocomplete_prefix = next_var;
            } else {
                self.var_autocomplete_prefix = None;
            }
        } else {
            self.var_autocomplete_prefix = None;
        }
    }

    pub fn dismiss_popovers(&mut self) {
        self.slash_menu_open = false;
        self.ext_menu_query = None;
        self.var_autocomplete_prefix = None;
        self.selected_popup_idx = 0;
    }

    pub fn forget_saved_edit(&mut self, id: &NoteId) {
        self.saved_edits.remove(id);
    }

    pub fn clear_saved_edits(&mut self) {
        self.saved_edits.clear();
    }

    pub fn saved_edit_texts(&self) -> impl Iterator<Item = &str> {
        self.saved_edits.values().map(|(e, _)| e.text.as_str())
    }

    pub fn saved_edits_len(&self) -> usize {
        self.saved_edits.len()
    }

    fn stash_saved_edit(&mut self, id: NoteId, mut edit: TextEdit) {
        edit.focused = false;
        edit.cancel_composition();
        self.saved_edit_tick += 1;
        let tick = self.saved_edit_tick;
        if !self.saved_edits.contains_key(&id) && self.saved_edits.len() >= MAX_SAVED_NOTE_EDITS {
            if let Some(oldest_id) = self
                .saved_edits
                .iter()
                .min_by_key(|(_, (_, t))| *t)
                .map(|(k, _)| k.clone())
            {
                self.saved_edits.remove(&oldest_id);
            }
        }
        self.saved_edits.insert(id, (edit, tick));
    }

    pub fn bind_note(
        &mut self,
        id: &NoteId,
        content: &str,
        settings: &Settings,
        currency_rates: &BTreeMap<String, f64>,
    ) {
        let note_changed = self.note_id.as_ref() != Some(id);
        if note_changed {
            let was_focused = self.edit.focused;
            if let Some(old_id) = self.note_id.take() {
                let stashed = std::mem::take(&mut self.edit);
                self.stash_saved_edit(old_id, stashed);
            }
            self.note_id = Some(id.clone());
            self.expanded_links.clear();
            self.dismiss_popovers();
            self.scroll_offset_y = 0.0;

            let restored = self
                .saved_edits
                .remove(id)
                .filter(|(cached, _)| cached.text == content);
            if let Some((mut cached_edit, _)) = restored {
                cached_edit.focused = was_focused;
                self.edit = cached_edit;
                if let Some(placement) = self.pending_cursor_placement.take() {
                    apply_cursor_placement(&mut self.edit, placement);
                } else {
                    let anchor = clamp_char_boundary(&self.edit.text, self.edit.anchor);
                    let focus = clamp_char_boundary(&self.edit.text, self.edit.focus);
                    if anchor != self.edit.anchor || focus != self.edit.focus {
                        if anchor == focus {
                            self.edit.set_caret(focus);
                        } else {
                            self.edit.set_selection(anchor, focus);
                        }
                    }
                }
            } else {
                self.edit = TextEdit::new(content);
                self.edit.focused = was_focused;
                let placement = self
                    .pending_cursor_placement
                    .take()
                    .unwrap_or(CursorPlacement::End);
                apply_cursor_placement(&mut self.edit, placement);
            }
        } else if self.edit.text != content {
            self.edit.replace_text(content);
            if let Some(placement) = self.pending_cursor_placement.take() {
                apply_cursor_placement(&mut self.edit, placement);
            }
        } else if let Some(placement) = self.pending_cursor_placement.take() {
            apply_cursor_placement(&mut self.edit, placement);
        }

        self.ensure_parse_cache(id, settings, currency_rates);
        if let Some(cached) = &self.cached_parse {
            let is_code_note = cached.header.kind == Some(KeywordKind::Code);
            sync_editor_blocks_from_parsed(
                &mut self.edit,
                is_code_note,
                &cached.doc,
                &cached.list_lines,
            );
        } else {
            sync_editor_blocks(&mut self.edit, settings);
        }
        self.sync_cursor_tracking();
    }

    pub fn sync_cursor_tracking(&mut self) {
        self.last_cursor_byte = clamp_char_boundary(&self.edit.text, self.edit.focus);
        let (a, b) = (
            clamp_char_boundary(&self.edit.text, self.edit.anchor),
            self.last_cursor_byte,
        );
        if a != b {
            self.last_selection = Some((a.min(b), a.max(b)));
        } else {
            self.last_selection = None;
        }
    }
}

pub fn apply_cursor_placement(edit: &mut TextEdit, placement: CursorPlacement) {
    let target = match placement {
        CursorPlacement::Start => 0,
        CursorPlacement::End => edit.text.len(),
        CursorPlacement::Byte(b) => clamp_char_boundary(&edit.text, b),
    };
    edit.set_caret(target);
}

/// Synchronize Rune paragraph `Block` attributes onto `edit` (bullets, blockquotes, fenced code).
pub fn sync_editor_blocks(edit: &mut TextEdit, settings: &Settings) {
    let header = parse_header(&edit.text, settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
    let blocks = compute_blocks_for_text(&edit.text, is_list_note, is_code_note, settings);
    if edit.blocks() != blocks.as_slice() {
        edit.set_blocks(blocks);
    }
}

pub fn sync_editor_blocks_from_parsed(
    edit: &mut TextEdit,
    is_code_note: bool,
    doc: &ParsedDocument,
    list_lines: &[ParsedListLine],
) {
    let blocks = compute_blocks_for_parsed(is_code_note, doc, list_lines);
    if edit.blocks() != blocks.as_slice() {
        edit.set_blocks(blocks);
    }
}

pub fn compute_blocks_for_parsed(
    is_code_note: bool,
    doc: &ParsedDocument,
    list_lines: &[ParsedListLine],
) -> Vec<Block> {
    let line_count = doc.lines.len();
    if is_code_note {
        return vec![Block::Paragraph; line_count];
    }
    let mut blocks = vec![Block::Paragraph; line_count];
    for (i, line) in doc.lines.iter().enumerate() {
        blocks[i] = match line.kind {
            LineKind::CodeFence | LineKind::CodeBlockBody => Block::Code,
            LineKind::BlockQuote => Block::Quote,
            LineKind::TableHeader | LineKind::TableDelimiter | LineKind::TableRow => {
                Block::Paragraph
            }
            _ => {
                if let Some(item) = list_lines.get(i) {
                    if item.marker == Some(LineMarkerKind::Bullet) {
                        let lvl = item.indent_level.min(MAX_LIST_LEVEL as usize) as u8;
                        Block::Bullet(lvl)
                    } else {
                        Block::Paragraph
                    }
                } else {
                    Block::Paragraph
                }
            }
        };
    }
    blocks
}

pub fn compute_blocks_for_text(
    text: &str,
    is_list_note: bool,
    is_code_note: bool,
    settings: &Settings,
) -> Vec<Block> {
    let line_count = text.split('\n').count();
    if is_code_note {
        return vec![Block::Paragraph; line_count];
    }
    let skip_first_line = parse_header(text, settings).kind.is_some();
    let doc = parse_document(text, skip_first_line, is_code_note);
    let list_lines =
        parse_list_lines_with_doc(text, is_list_note, is_code_note, settings, &doc);
    compute_blocks_for_parsed(is_code_note, &doc, &list_lines)
}

pub fn byte_to_char_idx(s: &str, byte_idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_idx);
    s[..clamped].chars().count()
}

pub fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_pos, _)| byte_pos)
}

pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn line_index_at_byte(content: &str, byte_idx: usize) -> usize {
    let clamped = clamp_char_boundary(content, byte_idx);
    content[..clamped].bytes().filter(|&b| b == b'\n').count()
}

pub fn line_bounds_at_byte(content: &str, byte_idx: usize) -> (usize, usize) {
    let clamped = clamp_char_boundary(content, byte_idx);
    let start = content[..clamped].rfind('\n').map_or(0, |i| i + 1);
    let end = content[clamped..]
        .find('\n')
        .map_or(content.len(), |rel| clamped + rel);
    (start, end)
}

pub fn line_start_byte(content: &str, line_idx: usize) -> usize {
    if line_idx == 0 {
        return 0;
    }
    let mut cur = 0usize;
    for (idx, b) in content.bytes().enumerate() {
        if b == b'\n' {
            cur += 1;
            if cur == line_idx {
                return idx + 1;
            }
        }
    }
    content.len()
}

fn remove_line_at_byte(content: &str, byte_idx: usize) -> (String, usize) {
    let (start, end) = line_bounds_at_byte(content, byte_idx);
    if end < content.len() {
        let mut out = String::with_capacity(content.len() - (end - start + 1));
        out.push_str(&content[..start]);
        out.push_str(&content[end + 1..]);
        (out, start)
    } else if start > 0 {
        let out = content[..start - 1].to_string();
        (out, start - 1)
    } else {
        (String::new(), 0)
    }
}

pub fn format_math_pill(res: &MathLineResult) -> String {
    match &res.unit_or_currency {
        Some(unit) if !unit.is_empty() && !res.formatted.ends_with(unit) => {
            format!("{} {}", res.formatted, unit)
        }
        _ => res.formatted.clone(),
    }
}

fn extract_var_prefix(line_before_cursor: &str) -> Option<(usize, String)> {
    let mut start = line_before_cursor.len();
    for (idx, ch) in line_before_cursor.char_indices().rev() {
        if ch.is_alphanumeric() || ch == '_' {
            start = idx;
        } else {
            break;
        }
    }
    let token = &line_before_cursor[start..];
    if token.chars().count() >= 3 && token.chars().next().is_some_and(char::is_alphabetic) {
        Some((start, token.to_owned()))
    } else {
        None
    }
}

fn apply_extension_execution(
    content: &str,
    cursor_byte: usize,
    trigger_rel_start: usize,
    cmd_type: CommandType,
    payload: &str,
) -> (String, usize) {
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let trigger_abs_start = (line_start + trigger_rel_start).min(cursor_byte);

    match cmd_type {
        CommandType::Insert => {
            let mut out = String::with_capacity(content.len() + payload.len());
            out.push_str(&content[..trigger_abs_start]);
            out.push_str(payload);
            out.push_str(&content[cursor_byte..]);
            (out, trigger_abs_start + payload.len())
        }
        CommandType::ReplaceLine => {
            let mut out = String::with_capacity(content.len() + payload.len());
            out.push_str(&content[..line_start]);
            out.push_str(payload);
            out.push_str(&content[line_end..]);
            (out, line_start + payload.len())
        }
        CommandType::ReplaceAll => (payload.to_owned(), payload.len()),
        CommandType::OpenUrl => {
            let mut out = String::with_capacity(content.len());
            out.push_str(&content[..trigger_abs_start]);
            out.push_str(&content[cursor_byte..]);
            (out, trigger_abs_start)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NoteDecorations {
    pub spans: Vec<Span>,
    pub strikes: Vec<(usize, usize, Option<Color>)>,
    pub line_fills: Vec<LineFill>,
    pub highlights: Vec<TextHighlight>,
    pub concealed: Vec<Range<usize>>,
    pub replacements: Vec<(Range<usize>, String)>,
    pub checkbox_hits: Vec<(Range<usize>, usize)>,
    pub math_hits: Vec<(Range<usize>, String)>,
    pub non_equals_math: Vec<(usize, String)>,
}

fn caret_intersects(sel: (usize, usize), range: &Range<usize>) -> bool {
    let (lo, hi) = if sel.0 <= sel.1 { sel } else { (sel.1, sel.0) };
    if lo == hi {
        lo >= range.start && lo <= range.end
    } else {
        lo <= range.end && hi >= range.start
    }
}

fn merge_sorted_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

fn overlaps_merged(merged: &[Range<usize>], target: &Range<usize>) -> bool {
    if merged.is_empty() || target.start >= target.end {
        return false;
    }
    let idx = merged.partition_point(|r| r.end <= target.start);
    idx < merged.len() && merged[idx].start < target.end
}

#[derive(Clone, Copy)]
struct CodeTokenPalette {
    keyword: Color,
    type_name: Color,
    string_lit: Color,
    number: Color,
    function: Color,
    comment: Color,
    operator: Color,
}

/// Compute all visual spans, cursor-aware live preview conceals/replacements,
/// checkbox glyph replacements, inline math `=` answers, multiline code highlighting,
/// links, and Find highlights.
#[allow(clippy::too_many_arguments)]
pub fn build_note_decorations(
    text: &str,
    settings: &Settings,
    theme: &ThemePalette,
    header: &NoteHeader,
    doc: &ParsedDocument,
    list_lines: &[ParsedListLine],
    links: &[DetectedLink],
    caret_selection: (usize, usize),
    expanded_links: &HashSet<String>,
    math_eval: Option<&MathEvaluation>,
    sum_line_calcs: Option<&BTreeMap<usize, MathLineResult>>,
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
) -> NoteDecorations {
    build_note_decorations_cached(
        text,
        settings,
        theme,
        header,
        doc,
        list_lines,
        None,
        None,
        None,
        links,
        caret_selection,
        expanded_links,
        math_eval,
        sum_line_calcs,
        find_matches,
        active_find_match,
        420.0,
    )
}

fn compute_all_table_col_widths(text: &str, doc: &ParsedDocument) -> HashMap<usize, Vec<usize>> {
    let mut map = HashMap::new();
    let mut scan_pipes = Vec::new();
    for line in &doc.lines {
        if line.kind == LineKind::TableHeader {
            let mut widths = Vec::new();
            compute_table_col_widths(text, doc, line.line_index, &mut widths, &mut scan_pipes);
            if !widths.is_empty() {
                map.insert(line.line_index, widths);
            }
        }
    }
    map
}

fn table_pipe_overlaps_inline(
    pipe_abs: usize,
    line_code_spans: &[(Range<usize>, Range<usize>)],
    line_doc_links: &[crate::engine::markdown::MarkdownLink],
    line_doc_images: &[MarkdownImage],
) -> bool {
    let e = pipe_abs + 1;
    line_code_spans.iter().any(|(o, _)| o.start < e && pipe_abs < o.end)
        || line_doc_links
            .iter()
            .any(|l| l.full_range.start < e && pipe_abs < l.full_range.end)
        || line_doc_images
            .iter()
            .any(|im| im.full_range.start < e && pipe_abs < im.full_range.end)
}

fn measure_table_cell_visible_width(
    text: &str,
    abs_start: usize,
    abs_end: usize,
    line_conceal_groups: &[ConcealGroup],
) -> usize {
    if abs_start >= abs_end {
        return 0;
    }
    let raw = text.get(abs_start..abs_end).unwrap_or("");
    let lead_trim = raw.len() - raw.trim_start().len();
    let trimmed = raw[lead_trim..].trim_end();
    if trimmed.is_empty() {
        return 0;
    }
    let cell_s = abs_start + lead_trim;
    let cell_e = cell_s + trimmed.len();
    let mut vis = trimmed.chars().count();
    for g in line_conceal_groups {
        if g.reveal_range.end <= cell_s || g.reveal_range.start >= cell_e {
            continue;
        }
        for r in &g.conceal_ranges {
            let cs = r.start.max(cell_s);
            let ce = r.end.min(cell_e);
            if cs < ce {
                if let Some(sub) = text.get(cs..ce) {
                    vis = vis.saturating_sub(sub.chars().count());
                }
            }
        }
    }
    vis
}

fn compute_table_col_widths(
    text: &str,
    doc: &ParsedDocument,
    header_idx: usize,
    col_widths: &mut Vec<usize>,
    scan_pipes: &mut Vec<usize>,
) {
    col_widths.clear();
    let mut row_idx = header_idx;
    while let Some(row_line) = doc.lines.get(row_idx) {
        if row_idx > header_idx && !row_line.kind.is_table() {
            break;
        }
        if row_line.kind == LineKind::TableHeader || row_line.kind == LineKind::TableRow {
            let ls = row_line.range.start;
            let le = row_line.range.end;
            let row_str = text.get(ls..le).unwrap_or("");
            if let Some(pipes) = parse_table_row_pipes_into(row_str, scan_pipes) {
                let cs0 = doc.inline_code_spans.partition_point(|(o, _)| o.end <= ls);
                let cs1 = doc.inline_code_spans.partition_point(|(o, _)| o.start < le);
                let line_code_spans = &doc.inline_code_spans[cs0..cs1];

                let dl0 = doc.links.partition_point(|l| l.full_range.end <= ls);
                let dl1 = doc.links.partition_point(|l| l.full_range.start < le);
                let line_doc_links = &doc.links[dl0..dl1];

                let di0 = doc.images.partition_point(|im| im.full_range.end <= ls);
                let di1 = doc.images.partition_point(|im| im.full_range.start < le);
                let line_doc_images = &doc.images[di0..di1];

                let cg0 = doc
                    .conceal_groups
                    .partition_point(|g| g.line_index < row_idx);
                let cg1 = doc
                    .conceal_groups
                    .partition_point(|g| g.line_index <= row_idx);
                let line_cgs = &doc.conceal_groups[cg0..cg1];

                let mut cell_start = ls + pipes.leading_pipe.map_or(0, |p| p + 1);
                let row_end = pipes.trailing_pipe.map_or(le, |p| ls + p);
                let mut col_idx = 0usize;

                for &ip_rel in scan_pipes.iter() {
                    let ip_abs = ls + ip_rel;
                    if table_pipe_overlaps_inline(
                        ip_abs,
                        line_code_spans,
                        line_doc_links,
                        line_doc_images,
                    ) {
                        continue;
                    }
                    let w = measure_table_cell_visible_width(text, cell_start, ip_abs, line_cgs);
                    if col_idx >= col_widths.len() {
                        col_widths.push(w);
                    } else if w > col_widths[col_idx] {
                        col_widths[col_idx] = w;
                    }
                    cell_start = ip_abs + 1;
                    col_idx += 1;
                }
                if cell_start <= row_end {
                    let w = measure_table_cell_visible_width(text, cell_start, row_end, line_cgs);
                    if col_idx >= col_widths.len() {
                        col_widths.push(w);
                    } else if w > col_widths[col_idx] {
                        col_widths[col_idx] = w;
                    }
                }
            }
        }
        row_idx += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn build_note_decorations_cached(
    text: &str,
    settings: &Settings,
    theme: &ThemePalette,
    header: &NoteHeader,
    doc: &ParsedDocument,
    list_lines: &[ParsedListLine],
    precomputed_list_inlines: Option<&[Option<InlineParseResult>]>,
    precomputed_code_tokens: Option<&[Option<Vec<CodeToken>>]>,
    precomputed_table_widths: Option<&HashMap<usize, Vec<usize>>>,
    links: &[DetectedLink],
    caret_selection: (usize, usize),
    expanded_links: &HashSet<String>,
    math_eval: Option<&MathEvaluation>,
    sum_line_calcs: Option<&BTreeMap<usize, MathLineResult>>,
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
    editor_w: f32,
) -> NoteDecorations {
    let mut deco = NoteDecorations {
        spans: Vec::with_capacity(doc.lines.len().saturating_mul(2)),
        concealed: Vec::with_capacity(doc.conceal_groups.len()),
        replacements: Vec::with_capacity(doc.lines.len() / 4),
        ..NoteDecorations::default()
    };

    let base_px = settings.effective_font_px();
    let fg_main = hex_to_color(&theme.type_main);
    let fg_subtle = hex_to_color(&theme.type_subtle);
    let fg_subtle_plus = hex_to_color(&theme.type_subtle_plus);
    let fg_highlight = hex_to_color(&theme.type_highlight);
    let fg_light = hex_to_color(&theme.type_light);
    let fg_superlight = hex_to_color(&theme.type_superlight);
    let link_color = hex_to_color(&theme.accent2_main);
    let accent1 = hex_to_color(&theme.accent1_main);
    let accent3 = hex_to_color(&theme.accent3_main);
    let inline_code_bg = hex_to_color_alpha(&theme.background_fade, 200);
    let (table_header_bg, table_row_alt_bg) = if theme.is_dark_theme {
        (
            hex_to_color_alpha(&theme.type_highlight, 16),
            hex_to_color_alpha(&theme.type_highlight, 9),
        )
    } else {
        (
            hex_to_color_alpha(&theme.type_main, 12),
            hex_to_color_alpha(&theme.type_main, 7),
        )
    };

    const TABLE_DIVIDER_POOL: &str = "────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────";

    let (find_bg, active_find_bg, active_find_fg) = if theme.is_dark_theme {
        (
            Color::srgba_u8(56, 130, 168, 105),
            Color::srgb_u8(245, 176, 42),
            Color::srgb_u8(20, 22, 24),
        )
    } else {
        (
            Color::srgba_u8(140, 198, 232, 115),
            Color::srgb_u8(245, 184, 54),
            Color::srgb_u8(20, 22, 24),
        )
    };

    let token_palette = CodeTokenPalette {
        keyword: link_color,
        type_name: hex_to_color(&theme.accent1_secondary),
        string_lit: hex_to_color(&theme.accent5_main),
        number: Color::srgb_u8(225, 148, 66),
        function: link_color,
        comment: fg_light,
        operator: fg_subtle,
    };

    let is_code_note = header.kind == Some(KeywordKind::Code);

    let answer_map: Option<&BTreeMap<usize, MathLineResult>> = if let Some(m) = math_eval {
        Some(&m.line_results)
    } else {
        sum_line_calcs
    };

    let owned_code_tokens;
    let code_line_tokens: &[Option<Vec<CodeToken>>] = match precomputed_code_tokens {
        Some(cached) => cached,
        None => {
            owned_code_tokens = compute_code_line_tokens(text, header, doc, settings);
            &owned_code_tokens
        }
    };

    let mut inline_span_cursor = 0usize;
    let mut conceal_cursor = 0usize;
    let mut code_span_cursor = 0usize;
    let mut doc_link_cursor = 0usize;
    let mut doc_image_cursor = 0usize;
    let mut table_row_idx = 0usize;
    let mut table_pipe_buf: Vec<usize> = Vec::new();
    let mut table_col_widths: Vec<usize> = Vec::new();
    let mut table_scan_pipes: Vec<usize> = Vec::new();
    let mut fallback_inline_buf = String::new();
    let table_divider_fit_chars = (editor_w.max(60.0) / (base_px * 0.602)).floor() as usize;

    for line in &doc.lines {
        let line_idx = line.line_index;
        let line_start = line.range.start;
        let clean_end = line.range.end;
        let clean_line = text.get(line.range.clone()).unwrap_or("");
        let clean_len = clean_line.len();

        if !line.kind.is_table() {
            table_row_idx = 0;
            table_col_widths.clear();
        }

        // Line 0 keyword header
        if line_idx == 0 && header.kind.is_some() {
            let kw_color = theme.accent_for_keyword(header.kind.unwrap());
            if let Some(colon_pos) = clean_line.find(':') {
                if colon_pos > 0 {
                    deco.spans.push(
                        Span::new(line_start, line_start + colon_pos + 1)
                            .bold()
                            .color(kw_color),
                    );
                }
                if colon_pos + 1 < clean_len {
                    deco.spans.push(
                        Span::new(line_start + colon_pos + 1, clean_end)
                            .bold()
                            .color(fg_highlight),
                    );
                }
            } else if clean_len > 0 {
                deco.spans.push(
                    Span::new(line_start, clean_end)
                        .bold()
                        .color(kw_color),
                );
            }
            continue;
        }

        // Whole-note code mode or fenced code block body
        if is_code_note || line.kind == LineKind::CodeBlockBody {
            if let Some(Some(tokens)) = code_line_tokens.get(line_idx) {
                push_tokens_as_spans(&mut deco.spans, tokens, line_start, token_palette);
            }
            continue;
        }

        // Fenced code delimiter lines (` ``` ` / `~~~`)
        if line.kind == LineKind::CodeFence {
            if clean_len > 0 {
                deco.spans
                    .push(Span::new(line_start, clean_end).color(fg_superlight));
            }
            continue;
        }

        // Comment lines (`// ...`)
        if line.kind == LineKind::Comment {
            if clean_len > 0 {
                deco.spans.push(
                    Span::new(line_start, clean_end)
                        .italic()
                        .color(fg_light),
                );
            }
            continue;
        }

        // Horizontal rules (`---`, `***`, `___`)
        if line.kind == LineKind::HorizontalRule {
            if let Some(hr_range) = &line.prefix_range {
                if !caret_intersects(caret_selection, &line.range) {
                    deco.replacements
                        .push((hr_range.clone(), "────────────────────────".to_owned()));
                    deco.spans
                        .push(Span::new(hr_range.start, hr_range.end).color(fg_superlight));
                } else {
                    deco.spans
                        .push(Span::new(hr_range.start, hr_range.end).color(fg_subtle));
                }
            }
            continue;
        }

        // GFM table delimiter rows (`| --- | ---: |`)
        if line.kind == LineKind::TableDelimiter {
            table_row_idx = 0;
            let lead_ws = clean_len - clean_line.trim_start().len();
            let trimmed = clean_line[lead_ws..].trim_end();
            if !trimmed.is_empty() {
                let delim_range = (line_start + lead_ws)..(line_start + lead_ws + trimmed.len());
                if !caret_intersects(caret_selection, &line.range) {
                    let divider_chars = table_divider_fit_chars.clamp(12, 200);
                    let divider_bytes = divider_chars * '─'.len_utf8();
                    deco.replacements.push((
                        delim_range.clone(),
                        TABLE_DIVIDER_POOL[..divider_bytes].to_owned(),
                    ));
                    deco.spans
                        .push(Span::new(delim_range.start, delim_range.end).color(fg_superlight));
                } else {
                    deco.spans
                        .push(Span::new(delim_range.start, delim_range.end).color(fg_subtle));
                }
            }
            continue;
        }

        let is_table_header = line.kind == LineKind::TableHeader;
        let is_table_row = line.kind == LineKind::TableRow;
        if is_table_header {
            table_row_idx = 0;
            if let Some(cached_w) = precomputed_table_widths.and_then(|m| m.get(&line_idx)) {
                table_col_widths.clear();
                table_col_widths.extend_from_slice(cached_w);
            } else {
                compute_table_col_widths(
                    text,
                    doc,
                    line_idx,
                    &mut table_col_widths,
                    &mut table_scan_pipes,
                );
            }
            if clean_len > 0 {
                deco.line_fills.push(
                    LineFill::new(line_start, clean_end)
                        .bg(table_header_bg)
                        .radius(3.0)
                        .outset(0.0, 1.5),
                );
            }
        } else if is_table_row {
            if table_row_idx % 2 == 1 && clean_len > 0 {
                deco.line_fills.push(
                    LineFill::new(line_start, clean_end)
                        .bg(table_row_alt_bg)
                        .radius(2.0)
                        .outset(0.0, 0.5),
                );
            }
            table_row_idx += 1;
        }

        // Headings (1..=6) and blockquotes: cursor-aware prefix conceal / dim
        let heading_px = match line.kind {
            LineKind::Heading(1) => Some(base_px * 1.40),
            LineKind::Heading(2) => Some(base_px * 1.22),
            LineKind::Heading(3) => Some(base_px * 1.10),
            LineKind::Heading(4) => Some(base_px * 1.04),
            LineKind::Heading(5) => Some(base_px * 1.00),
            LineKind::Heading(6) => Some(base_px * 0.94),
            _ => None,
        };
        let is_blockquote = line.kind == LineKind::BlockQuote;

        if let Some(prefix_range) = &line.prefix_range {
            if heading_px.is_some() || is_blockquote {
                if !caret_intersects(caret_selection, &line.range) {
                    deco.concealed.push(prefix_range.clone());
                } else {
                    let mut prefix_span =
                        Span::new(prefix_range.start, prefix_range.end).color(fg_superlight);
                    if let Some(h_px) = heading_px {
                        prefix_span = prefix_span.size(h_px);
                    }
                    deco.spans.push(prefix_span);
                }
            }
        }

        // List markers (bullets -> concealed prefix with GPU round dot; checkboxes -> `☐`/`☑`;
        // nested numbered lists -> `a.` / `i.` display replacement away from caret)
        let mut is_checked_item = false;
        let mut body_offset_in_line = 0usize;

        if !line.kind.is_table() {
            if let Some(parsed) = list_lines.get(line_idx) {
                match &parsed.marker {
                    Some(LineMarkerKind::Bullet) => {
                        let prefix_len = clean_len.saturating_sub(parsed.text.len());
                        if prefix_len > 0 {
                            deco.concealed.push(line_start..(line_start + prefix_len));
                            body_offset_in_line = prefix_len;
                        }
                    }
                    Some(LineMarkerKind::Checkbox { checked }) => {
                        is_checked_item = *checked;
                        let prefix_len = clean_len.saturating_sub(parsed.text.len());
                        let indent_len = clean_line
                            .bytes()
                            .take_while(|&b| b == b' ' || b == b'\t')
                            .count();
                        if prefix_len > indent_len {
                            let range = (line_start + indent_len)..(line_start + prefix_len);
                            let glyph = if *checked { "☑ " } else { "☐ " };
                            deco.replacements.push((range.clone(), glyph.to_owned()));
                            deco.spans.push(
                                Span::new(range.start, range.end)
                                    .color(if *checked { accent1 } else { fg_subtle }),
                            );
                            deco.checkbox_hits.push((range, line_idx));
                            body_offset_in_line = prefix_len;
                        }
                    }
                    Some(LineMarkerKind::Numbered { display_label, .. }) => {
                        let prefix_len = clean_len.saturating_sub(parsed.text.len());
                        let indent_len = clean_line
                            .bytes()
                            .take_while(|&b| b == b' ' || b == b'\t')
                            .count();
                        if prefix_len > indent_len {
                            let marker_range = (line_start + indent_len)..(line_start + prefix_len);
                            deco.spans.push(
                                Span::new(marker_range.start, marker_range.end).color(fg_subtle),
                            );
                            let raw_trimmed = clean_line[indent_len..prefix_len].trim();
                            if raw_trimmed != display_label.as_str()
                                && !caret_intersects(caret_selection, &marker_range)
                            {
                                deco.replacements
                                    .push((marker_range, format!("{display_label} ")));
                            }
                            body_offset_in_line = prefix_len;
                        }
                    }
                    None => {}
                }
            }
        }

        // Inline markdown & cursor-aware concealing on the visible body portion
        let body_abs_start = if body_offset_in_line > 0 {
            line_start + body_offset_in_line
        } else {
            line.body_start
        };

        // Advance document-order cursors past earlier lines
        while inline_span_cursor < doc.inline_spans.len()
            && doc.inline_spans[inline_span_cursor].range.start < line_start
        {
            inline_span_cursor += 1;
        }
        let doc_span_start = inline_span_cursor;
        while inline_span_cursor < doc.inline_spans.len()
            && doc.inline_spans[inline_span_cursor].range.end <= clean_end
        {
            inline_span_cursor += 1;
        }

        while conceal_cursor < doc.conceal_groups.len()
            && doc.conceal_groups[conceal_cursor].line_index < line_idx
        {
            conceal_cursor += 1;
        }
        let doc_cg_start = conceal_cursor;
        while conceal_cursor < doc.conceal_groups.len()
            && doc.conceal_groups[conceal_cursor].line_index == line_idx
        {
            conceal_cursor += 1;
        }

        let line_has_caret = caret_intersects(caret_selection, &line.range);
        let concealed_start_idx = deco.concealed.len();

        if body_abs_start < clean_end {
            let list_inline_owned;
            let (line_spans, line_conceal_groups): (&[StyledSpan], &[ConcealGroup]) =
                if body_offset_in_line > 0 {
                    if let Some(Some(cached_inline)) =
                        precomputed_list_inlines.and_then(|v| v.get(line_idx))
                    {
                        (&cached_inline.spans, &cached_inline.conceal_groups)
                    } else {
                        list_inline_owned = parse_inline_slice_with_buf(
                            &clean_line[body_offset_in_line..],
                            body_abs_start,
                            line_idx,
                            &mut fallback_inline_buf,
                        );
                        (&list_inline_owned.spans, &list_inline_owned.conceal_groups)
                    }
                } else {
                    (
                        &doc.inline_spans[doc_span_start..inline_span_cursor],
                        &doc.conceal_groups[doc_cg_start..conceal_cursor],
                    )
                };

            for group in line_conceal_groups {
                if !line_has_caret || !caret_intersects(caret_selection, &group.reveal_range) {
                    for r in &group.conceal_ranges {
                        if r.start < r.end && r.end <= text.len() {
                            deco.concealed.push(r.clone());
                        }
                    }
                }
            }
            let line_concealed = &deco.concealed[concealed_start_idx..];
            let is_fully_concealed = |start: usize, end: usize| -> bool {
                !line_concealed.is_empty()
                    && line_concealed
                        .iter()
                        .any(|c| c.start <= start && end <= c.end)
            };

            let mut pos = body_abs_start;
            for sp in line_spans {
                if sp.range.start < body_abs_start || sp.range.end > clean_end {
                    continue;
                }
                if sp.range.start > pos && !is_fully_concealed(pos, sp.range.start) {
                    // Markdown delimiter syntax (`**`, `*`, `~~`, `__`, `` ` ``, `[`, `](url)`)
                    let mut delim = Span::new(pos, sp.range.start).color(fg_superlight);
                    if let Some(h_px) = heading_px {
                        delim = delim.size(h_px);
                    }
                    deco.spans.push(delim);
                }

                let abs_s = sp.range.start;
                let abs_e = sp.range.end;
                let has_custom_style = heading_px.is_some()
                    || is_blockquote
                    || is_table_header
                    || is_checked_item
                    || sp.style.bold
                    || sp.style.italic
                    || sp.style.inline_code
                    || sp.style.underline
                    || sp.style.strikethrough;
                if has_custom_style {
                    let mut span = Span::new(abs_s, abs_e);
                    if let Some(h_px) = heading_px {
                        span = span.size(h_px).bold();
                    }
                    if sp.style.bold || is_table_header {
                        span = span.bold();
                    }
                    if sp.style.italic || is_blockquote {
                        span = span.italic();
                    }
                    if sp.style.inline_code {
                        span = span.color(fg_subtle_plus).bg(inline_code_bg, 2.0);
                    } else if is_checked_item {
                        span = span.color(fg_light);
                    } else if heading_px.is_some() || is_table_header {
                        span = span.color(fg_highlight);
                    } else if is_blockquote {
                        span = span.color(fg_subtle_plus);
                    } else {
                        span = span.color(fg_main);
                    }
                    if sp.style.underline {
                        span = span.underline(if is_blockquote {
                            fg_subtle_plus
                        } else {
                            fg_main
                        });
                    }
                    if sp.style.strikethrough || is_checked_item {
                        deco.strikes.push((abs_s, abs_e, Some(fg_light)));
                        span = span.color(fg_light);
                    }
                    deco.spans.push(span);
                }
                pos = sp.range.end;
            }
            if pos < clean_end && !is_fully_concealed(pos, clean_end) {
                let mut tail = Span::new(pos, clean_end).color(fg_superlight);
                if let Some(h_px) = heading_px {
                    tail = tail.size(h_px);
                }
                deco.spans.push(tail);
            }
        }

        // GFM table pipe decorations (cursor-aware: hide outer pipes + clean `│` inner separators
        // away from caret; reveal raw `|` syntax whenever caret intersects the row)
        if is_table_header || is_table_row {
            while code_span_cursor < doc.inline_code_spans.len()
                && doc.inline_code_spans[code_span_cursor].0.end <= line_start
            {
                code_span_cursor += 1;
            }
            let cs_start = code_span_cursor;
            while code_span_cursor < doc.inline_code_spans.len()
                && doc.inline_code_spans[code_span_cursor].0.start < clean_end
            {
                code_span_cursor += 1;
            }
            let line_code_spans = &doc.inline_code_spans[cs_start..code_span_cursor];

            while doc_link_cursor < doc.links.len()
                && doc.links[doc_link_cursor].full_range.end <= line_start
            {
                doc_link_cursor += 1;
            }
            let dl_start = doc_link_cursor;
            while doc_link_cursor < doc.links.len()
                && doc.links[doc_link_cursor].full_range.start < clean_end
            {
                doc_link_cursor += 1;
            }
            let line_doc_links = &doc.links[dl_start..doc_link_cursor];

            while doc_image_cursor < doc.images.len()
                && doc.images[doc_image_cursor].full_range.end <= line_start
            {
                doc_image_cursor += 1;
            }
            let di_start = doc_image_cursor;
            while doc_image_cursor < doc.images.len()
                && doc.images[doc_image_cursor].full_range.start < clean_end
            {
                doc_image_cursor += 1;
            }
            let line_doc_images = &doc.images[di_start..doc_image_cursor];

            let inline_concealed_end = deco.concealed.len();
            let range_overlaps_inline = |s: usize, e: usize, concealed_slice: &[Range<usize>]| -> bool {
                concealed_slice.iter().any(|r| r.start < e && s < r.end)
                    || line_code_spans.iter().any(|(o, _)| o.start < e && s < o.end)
                    || line_doc_links
                        .iter()
                        .any(|l| l.full_range.start < e && s < l.full_range.end)
                    || line_doc_images
                        .iter()
                        .any(|im| im.full_range.start < e && s < im.full_range.end)
            };

            let push_pipe_span = |spans: &mut Vec<Span>, pipe_abs: usize, color: Color| {
                let mut sp = Span::new(pipe_abs, pipe_abs + 1).color(color);
                if is_table_header {
                    sp = sp.weight(400.0);
                }
                spans.push(sp);
            };

            if let Some(pipes) = parse_table_row_pipes_into(clean_line, &mut table_pipe_buf) {
                let bytes = clean_line.as_bytes();
                let pipe_color = if line_has_caret { fg_subtle } else { fg_superlight };
                let mut lead_conceal_end: Option<usize> = None;

                if let Some(lp_rel) = pipes.leading_pipe {
                    let lp_abs = line_start + lp_rel;
                    if !line_has_caret {
                        let inline_c = &deco.concealed[concealed_start_idx..inline_concealed_end];
                        let want_space = lp_rel + 1 < clean_len
                            && bytes[lp_rel + 1] == b' '
                            && !pipes.trailing_pipe.is_some_and(|tp| tp == lp_rel + 1)
                            && !table_pipe_buf.first().is_some_and(|&ip| ip == lp_rel + 1);
                        let wide_end = if want_space { lp_abs + 2 } else { lp_abs + 1 };
                        if !range_overlaps_inline(lp_abs, wide_end, inline_c) {
                            deco.concealed.push(lp_abs..wide_end);
                            lead_conceal_end = Some(wide_end);
                        } else if !range_overlaps_inline(lp_abs, lp_abs + 1, inline_c) {
                            deco.concealed.push(lp_abs..(lp_abs + 1));
                            lead_conceal_end = Some(lp_abs + 1);
                        }
                    } else {
                        push_pipe_span(&mut deco.spans, lp_abs, pipe_color);
                    }
                }

                let line_cgs = &doc.conceal_groups[doc_cg_start..conceal_cursor];
                let mut cell_start_abs = line_start + pipes.leading_pipe.map_or(0, |p| p + 1);
                let mut col_idx = 0usize;

                for &ip_rel in &table_pipe_buf {
                    let ip_abs = line_start + ip_rel;
                    let inline_c = &deco.concealed[concealed_start_idx..inline_concealed_end];
                    if range_overlaps_inline(ip_abs, ip_abs + 1, inline_c) {
                        continue;
                    }
                    if !line_has_caret {
                        let cell_vis = measure_table_cell_visible_width(
                            text,
                            cell_start_abs,
                            ip_abs,
                            line_cgs,
                        );
                        let target_w = table_col_widths.get(col_idx).copied().unwrap_or(cell_vis);
                        let pad = target_w.saturating_sub(cell_vis);
                        let has_sp_before = ip_rel > 0 && bytes[ip_rel - 1] == b' ';
                        let has_sp_after = ip_rel + 1 < clean_len && bytes[ip_rel + 1] == b' ';
                        let rep = if pad == 0 && has_sp_before && has_sp_after {
                            " │ ".to_owned()
                        } else {
                            let pre_spaces = pad + if has_sp_before { 1 } else { 2 };
                            let post_spaces = if has_sp_after { 1 } else { 2 };
                            let mut s = String::with_capacity(pre_spaces + post_spaces + 3);
                            for _ in 0..pre_spaces {
                                s.push(' ');
                            }
                            s.push('│');
                            for _ in 0..post_spaces {
                                s.push(' ');
                            }
                            s
                        };
                        deco.replacements.push((ip_abs..(ip_abs + 1), rep));
                    }
                    push_pipe_span(&mut deco.spans, ip_abs, pipe_color);
                    cell_start_abs = ip_abs + 1;
                    col_idx += 1;
                }

                if let Some(tp_rel) = pipes.trailing_pipe {
                    let tp_abs = line_start + tp_rel;
                    if !line_has_caret {
                        let inline_c = &deco.concealed[concealed_start_idx..inline_concealed_end];
                        let want_space = tp_rel > 0
                            && bytes[tp_rel - 1] == b' '
                            && lead_conceal_end.is_none_or(|le| tp_abs > le)
                            && !table_pipe_buf.last().is_some_and(|&ip| ip + 1 == tp_rel);
                        let wide_start = if want_space { tp_abs - 1 } else { tp_abs };
                        if !range_overlaps_inline(wide_start, tp_abs + 1, inline_c) {
                            deco.concealed.push(wide_start..(tp_abs + 1));
                        } else if !range_overlaps_inline(tp_abs, tp_abs + 1, inline_c) {
                            deco.concealed.push(tp_abs..(tp_abs + 1));
                        }
                    } else {
                        push_pipe_span(&mut deco.spans, tp_abs, pipe_color);
                    }
                }
            }
        }

        // Inline math answer right after `=`
        if let Some(results) = answer_map {
            if let Some(res) = results.get(&line_idx) {
                let trimmed = clean_line.trim_end();
                if !(res.is_variable_assignment && !trimmed.ends_with('=')) {
                    let raw_val = format_math_pill(res);
                    if let Some(eq_rel) = trimmed.rfind('=') {
                        if eq_rel + 1 == trimmed.len() {
                            let eq_abs = line_start + eq_rel;
                            let eq_range = eq_abs..(eq_abs + 1);
                            deco.replacements
                                .push((eq_range.clone(), format!("= {raw_val}")));
                            deco.spans
                                .push(Span::new(eq_abs, eq_abs + 1).bold().color(accent3));
                            deco.math_hits.push((eq_range, raw_val));
                        } else {
                            deco.non_equals_math.push((line_idx, raw_val));
                        }
                    } else {
                        deco.non_equals_math.push((line_idx, raw_val));
                    }
                }
            }
        }
    }

    let has_bare_links_to_shorten = settings.shorten_long_links
        && links.iter().any(|l| !l.is_markdown_link && l.short_display != l.full_url);
    let need_overlap_index = !doc.images.is_empty() || has_bare_links_to_shorten;
    let merged_concealed = if need_overlap_index {
        merge_sorted_ranges(deco.concealed.clone())
    } else {
        Vec::new()
    };
    let mut merged_replacements = if need_overlap_index {
        merge_sorted_ranges(deco.replacements.iter().map(|(r, _)| r.clone()).collect())
    } else {
        Vec::new()
    };
    let mut image_added_replacement = false;

    // Markdown image syntax concealing (cursor-aware: hide raw markdown syntax away from caret
    // so alt text renders once cleanly in the inline card footer without duplicate caption lines;
    // reveal raw `![alt](url)` syntax whenever the caret enters the range).
    for img in &doc.images {
        if img.full_range.start >= img.full_range.end || img.full_range.end > text.len() {
            continue;
        }
        let overlaps_replacement = overlaps_merged(&merged_replacements, &img.full_range);
        let overlaps_conceal = overlaps_merged(&merged_concealed, &img.full_range);
        if overlaps_replacement || overlaps_conceal {
            continue;
        }
        if !caret_intersects(caret_selection, &img.full_range) {
            deco.concealed.push(img.full_range.clone());
            image_added_replacement = true;
        } else {
            deco.spans.push(
                Span::new(img.full_range.start, img.full_range.end).color(fg_subtle),
            );
        }
    }

    if image_added_replacement && has_bare_links_to_shorten {
        merged_replacements =
            merge_sorted_ranges(deco.replacements.iter().map(|(r, _)| r.clone()).collect());
    }

    // Link styling & bare URL shortening (cursor-aware, never overlapping conceal or math)
    for link in links {
        if link.range.start >= link.range.end || link.range.end > text.len() {
            continue;
        }
        if link.is_markdown_link {
            if link.label_range.start < link.label_range.end && link.label_range.end <= text.len() {
                deco.spans.push(
                    Span::new(link.label_range.start, link.label_range.end)
                        .color(link_color)
                        .underline(link_color),
                );
            }
        } else {
            deco.spans.push(
                Span::new(link.range.start, link.range.end)
                    .color(link_color)
                    .underline(link_color),
            );
            if settings.shorten_long_links
                && link.short_display != link.full_url
                && !caret_intersects(caret_selection, &link.range)
                && !expanded_links.contains(&link.full_url)
                && !overlaps_merged(&merged_replacements, &link.range)
                && !overlaps_merged(&merged_concealed, &link.range)
            {
                deco.replacements
                    .push((link.range.clone(), link.short_display.clone()));
            }
        }
    }

    // Find & Replace highlights
    for r in find_matches {
        if r.start < r.end && r.end <= text.len() {
            let is_active = active_find_match.is_some_and(|a| a == r);
            deco.highlights.push(TextHighlight::new(
                r.clone(),
                if is_active { active_find_bg } else { find_bg },
            ));
            if is_active {
                deco.spans
                    .push(Span::new(r.start, r.end).bold().color(active_find_fg));
            }
        }
    }

    deco
}

fn push_tokens_as_spans(
    spans: &mut Vec<Span>,
    tokens: &[CodeToken],
    line_start: usize,
    palette: CodeTokenPalette,
) {
    let mut pending: Option<(usize, usize, Color, bool)> = None;
    for tok in tokens {
        if tok.range.is_empty() {
            continue;
        }
        if tok.kind == TokenKind::Plain {
            if let Some((ps, pe, color, italic)) = pending.take() {
                let mut s = Span::new(ps, pe).color(color);
                if italic {
                    s = s.italic();
                }
                spans.push(s);
            }
            continue;
        }
        let (color, italic) = match tok.kind {
            TokenKind::Keyword => (palette.keyword, false),
            TokenKind::TypeName => (palette.type_name, false),
            TokenKind::StringLit => (palette.string_lit, false),
            TokenKind::Number => (palette.number, false),
            TokenKind::Function => (palette.function, false),
            TokenKind::Comment => (palette.comment, true),
            TokenKind::Operator | TokenKind::Punctuation => (palette.operator, false),
            TokenKind::Plain => unreachable!(),
        };
        let abs_s = line_start + tok.range.start;
        let abs_e = line_start + tok.range.end;
        if let Some((ps, pe, pcol, pital)) = pending {
            if pe == abs_s && pcol == color && pital == italic {
                pending = Some((ps, abs_e, pcol, pital));
                continue;
            }
            let mut s = Span::new(ps, pe).color(pcol);
            if pital {
                s = s.italic();
            }
            spans.push(s);
        }
        pending = Some((abs_s, abs_e, color, italic));
    }
    if let Some((ps, pe, color, italic)) = pending {
        let mut s = Span::new(ps, pe).color(color);
        if italic {
            s = s.italic();
        }
        spans.push(s);
    }
}

pub fn update_popup_states(
    content: &str,
    settings: &Settings,
    header: &NoteHeader,
    math_eval: Option<&MathEvaluation>,
    state: &mut NotePaneState,
) {
    let cur_byte = clamp_char_boundary(content, state.last_cursor_byte);
    let cur_line_idx = line_index_at_byte(content, cur_byte);
    let (line_start, _line_end) = line_bounds_at_byte(content, cur_byte);
    let before_cursor = &content[line_start..cur_byte];

    let first_line = content.split('\n').next().unwrap_or("");
    state.slash_menu_open = settings.enable_keywords
        && cur_line_idx == 0
        && first_line.trim() == "/"
        && header.kind.is_none();

    if settings.enable_extensions {
        let next_ext =
            parse_extension_trigger(before_cursor).map(|(start, name, _)| (start, name));
        if next_ext != state.ext_menu_query {
            state.selected_popup_idx = 0;
        }
        state.ext_menu_query = next_ext;
    } else {
        state.ext_menu_query = None;
    }

    if header.kind == Some(KeywordKind::Math) {
        if let Some(m) = math_eval {
            let next_var = extract_var_prefix(before_cursor)
                .filter(|(_, prefix)| !autocomplete_variables(prefix, m).is_empty());
            if next_var != state.var_autocomplete_prefix {
                state.selected_popup_idx = 0;
            }
            state.var_autocomplete_prefix = next_var;
        } else {
            state.var_autocomplete_prefix = None;
        }
    } else {
        state.var_autocomplete_prefix = None;
    }
}

fn open_url_with_toast(s: &mut RustNotesApp, url: &str, tx: &mut Tx) {
    if let Err(err) = tx.open_url_then(url, |s: &mut RustNotesApp, result, tx| {
        if let Err(err) = result {
            s.show_toast(format!("Couldn't open link: {err}"), tx.t());
        }
    }) {
        s.show_toast(format!("Couldn't open link: {err}"), tx.t());
    }
}

fn build_link_display_map(
    text_len: usize,
    concealed: &[Range<usize>],
    replacements: &[(Range<usize>, String)],
) -> DisplayMap {
    if concealed.is_empty() && replacements.is_empty() {
        return DisplayMap::identity(text_len);
    }
    let merged_concealed = merge_sorted_ranges(concealed.to_vec());
    let mut entries: Vec<(Range<usize>, usize)> =
        Vec::with_capacity(concealed.len() + replacements.len());
    for r in concealed {
        if r.start < r.end && r.end <= text_len {
            entries.push((r.clone(), 0));
        }
    }
    for (r, rep) in replacements {
        if r.start < r.end && r.end <= text_len && !overlaps_merged(&merged_concealed, r) {
            entries.push((r.clone(), rep.len()));
        }
    }
    DisplayMap::from_replacements(text_len, &entries)
}

fn prepend_link_menu_items(menu: PopupMenu) -> PopupMenu {
    let mut out = PopupMenu::new()
        .item(PopupItem::new("open-link", "Open Link"))
        .item(PopupItem::new("copy-link", "Copy Link"));
    if !menu.entries().is_empty() {
        out = out.separator();
    }
    for entry in menu.entries() {
        out = match entry {
            PopupEntry::Item(item) => out.item(item.clone()),
            PopupEntry::Separator => out.separator(),
            PopupEntry::Submenu {
                title,
                menu: sub,
                enabled,
            } => out.submenu_enabled(title.clone(), sub.clone(), *enabled),
            _ => out,
        };
    }
    if let Some(style) = menu.menu_style() {
        out = out.style(style.clone());
    }
    out
}

/// Build the full Rune note pane element (stationery paper, rich `text_input`, inline image
/// widgets, inline summary, non-equals math results, and interactive popovers).
#[allow(clippy::too_many_arguments)]
pub fn view_note_pane(
    is_secondary: bool,
    note_id: &NoteId,
    content: &str,
    paper_type: PaperType,
    settings: &Settings,
    theme: &ThemePalette,
    currency_rates: &BTreeMap<String, f64>,
    extensions: &ExtensionRegistry,
    data_dir: &Path,
    images: &AppImageCache,
    pane_width: f32,
    pane_height: f32,
    scale: f32,
    bottom_pad: f32,
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
    state: &NotePaneState,
    cmd_held: bool,
    editor_focused: bool,
    compact_inline_images: bool,
) -> El {
    let fp = settings_parse_fingerprint(settings, currency_rates);
    let text_hash = hash_text(content);
    let cache_hit = state.cached_parse.as_ref().filter(|c| {
        &c.note_id == note_id
            && c.text_len == content.len()
            && c.text_hash == text_hash
            && c.settings_fingerprint == fp
    });
    let fallback_parse;
    let parsed = match cache_hit {
        Some(c) => c,
        None => {
            fallback_parse =
                compute_note_parse(note_id, content, text_hash, fp, settings, currency_rates);
            &fallback_parse
        }
    };
    let header = &parsed.header;
    let doc = &parsed.doc;
    let list_lines = &parsed.list_lines;
    let links = &parsed.links;
    let math_eval = parsed.math_eval.as_ref();
    let sum_eval = parsed.sum_eval.as_ref();
    let avg_eval = parsed.avg_eval.as_ref();
    let count_eval = parsed.count_eval.as_ref();

    let pad_x = if pane_width < 260.0 {
        14.0
    } else if pane_width <= 440.0 {
        18.0
    } else {
        34.0
    };
    let pad_top = if pane_height < 360.0 { 8.0 } else { 16.0 };
    let editor_w = (pane_width - pad_x * 2.0).max(1.0);
    let editor_min_h = (pane_height - pad_top - 24.0).clamp(120.0, 260.0);

    let caret_selection = if editor_focused {
        let sel_a = clamp_char_boundary(content, state.edit.anchor);
        let sel_b = clamp_char_boundary(content, state.edit.focus);
        (sel_a.min(sel_b), sel_a.max(sel_b))
    } else {
        (usize::MAX, usize::MAX)
    };

    let deco = build_note_decorations_cached(
        content,
        settings,
        theme,
        header,
        doc,
        list_lines,
        Some(&parsed.list_inline_parses),
        Some(&parsed.code_line_tokens),
        Some(&parsed.table_col_widths),
        links,
        caret_selection,
        &state.expanded_links,
        math_eval,
        sum_eval.map(|s| &s.line_calcs),
        find_matches,
        active_find_match,
        editor_w,
    );

    let bg_alpha = if settings.translucent_mode {
        (settings.translucency_opacity.clamp(0.25, 1.0) * 255.0) as u8
    } else {
        255
    };
    let bg_color = hex_to_color_alpha(&theme.background, bg_alpha);
    let fg_main = hex_to_color(&theme.type_main);
    let fg_subtle_plus = hex_to_color(&theme.type_subtle_plus);
    let fg_superlight = hex_to_color(&theme.type_superlight);
    let accent1 = hex_to_color(&theme.accent1_main);
    let accent2 = hex_to_color(&theme.accent2_main);
    let accent3 = hex_to_color(&theme.accent3_main);
    let inline_code_bg = hex_to_color_alpha(&theme.background_fade, 200);
    let block_fill = hex_to_color(&theme.background_fade);

    let font_px = settings.effective_font_px();
    let line_height = paper_line_height(font_px);
    let text_style = note_text_style(font_px, false, false);

    let rich_style = RichStyle {
        code_fg: Some(fg_main),
        code_bg: inline_code_bg,
        code_block_bg: block_fill,
        link: accent2,
        quote_bar: fg_superlight,
        // Match the round bullet dot color to the primary note text color (user reference image).
        marker: Some(fg_main),
    };

    let checkbox_hits = deco.checkbox_hits;
    let math_hits = deco.math_hits;
    let links_for_press = Arc::clone(links);
    let links_for_menu_build = Arc::clone(links);
    let links_for_menu_pick = Arc::clone(links);
    let link_display_map = if links.is_empty() || state.edit.preedit().is_some() {
        None
    } else {
        Some(build_link_display_map(
            content.len(),
            &deco.concealed,
            &deco.replacements,
        ))
    };
    let note_id_key = note_id.as_str().to_owned();

    let mut editor = text_input(&state.edit, text_style)
        .key(state.editor_key)
        .label(if is_secondary {
            "Slotted note editor"
        } else {
            "Note editor"
        })
        .w(editor_w)
        .min_h(editor_min_h)
        .return_inserts_newline(true)
        .color(fg_main)
        .caret(accent1, accent2.alpha(0.28))
        .rich_style(rich_style)
        .code_block_style(CodeBlockStyle::new().padding(10.0, 4.0).spacing(4.0));
    if !deco.concealed.is_empty() {
        editor = editor.conceal(deco.concealed);
    }
    if !deco.replacements.is_empty() {
        editor = editor.replace_ranges(deco.replacements);
    }
    if !deco.strikes.is_empty() {
        editor = editor.strikes(deco.strikes);
    }
    if !deco.line_fills.is_empty() {
        editor = editor.line_fills(deco.line_fills);
    }
    if !deco.highlights.is_empty() {
        editor = editor.text_highlights(deco.highlights);
    }
    if !deco.spans.is_empty() {
        editor = editor.spans(deco.spans);
    }
    editor = editor
        .on_edit(move |s: &mut RustNotesApp| {
            if is_secondary {
                &mut s.secondary_pane.edit
            } else {
                &mut s.primary_pane.edit
            }
        })
        .on_input_change(move |s: &mut RustNotesApp, tx| {
            s.on_pane_text_changed(is_secondary, tx);
        })
        .on_input_selection(move |s: &mut RustNotesApp, _| {
            s.on_pane_selection_changed(is_secondary);
        })
        .on_input_key(move |s: &mut RustNotesApp, ev, tx| {
            handle_pane_input_key(s, is_secondary, ev, tx)
        })
        .on_input_press(move |s: &mut RustNotesApp, press: &InputPress, tx: &mut Tx| {
            s.active_pane_is_secondary = is_secondary;
            s.hide_chrome_for_editing();
            let Some(off) = press.glyph_offset() else {
                return false;
            };
            // 1. Click strictly on checkbox glyph to toggle checked state
            for (range, line_idx) in &checkbox_hits {
                if off >= range.start && off < range.end {
                    s.toggle_checkbox_in_pane(is_secondary, *line_idx, tx);
                    return true;
                }
            }
            // 2. Click strictly on inline math answer glyph to copy value
            for (range, val) in &math_hits {
                if off >= range.start && off < range.end {
                    tx.copy(val.clone());
                    s.show_toast(format!("Copied {val}"), tx.t());
                    return true;
                }
            }
            // 3. Links: Cmd/Ctrl+Click opens URL; plain click on shortened bare URL toggles expansion
            if let Some(link) = link_at_offset(&links_for_press, off) {
                if press.mods().cmd {
                    open_url_with_toast(s, &link.full_url, tx);
                    return true;
                } else if !link.is_markdown_link && link.short_display != link.full_url {
                    let pane = if is_secondary {
                        &mut s.secondary_pane
                    } else {
                        &mut s.primary_pane
                    };
                    if !pane.expanded_links.remove(&link.full_url) {
                        pane.expanded_links.insert(link.full_url.clone());
                    }
                }
            }
            false
        })
        .field_menu(
            move |_s: &mut RustNotesApp, ctx: &FieldMenuContext, menu: PopupMenu| {
                if ctx
                    .hit_offset()
                    .and_then(|off| link_at_offset(&links_for_menu_build, off))
                    .is_some()
                {
                    prepend_link_menu_items(menu)
                } else {
                    menu
                }
            },
            move |s: &mut RustNotesApp, id: &str, ctx: &FieldMenuContext, tx: &mut Tx| {
                let Some(link) = ctx
                    .hit_offset()
                    .and_then(|off| link_at_offset(&links_for_menu_pick, off))
                else {
                    return;
                };
                match id {
                    "open-link" => open_url_with_toast(s, &link.full_url, tx),
                    "copy-link" => {
                        tx.copy(link.full_url.clone());
                        s.show_toast("Copied link", tx.t());
                    }
                    _ => {}
                }
            },
        )
        .on_input_copy(move |s: &mut RustNotesApp, cut, _tx| {
            handle_pane_copy(s, is_secondary, cut)
        })
        .on_input_paste(move |s: &mut RustNotesApp, content, tx| {
            handle_pane_paste(s, is_secondary, content, tx)
        });

    if let Some(dmap) = &link_display_map {
        let open_hint = if cfg!(target_os = "macos") {
            "⌘+Click to open"
        } else {
            "Ctrl+Click to open"
        };
        let mut attached_any_link = false;
        for link in links.iter() {
            if link.range.start >= link.range.end || link.range.end > content.len() {
                continue;
            }
            let disp_start = dmap.model_to_display(link.range.start);
            let disp_end = dmap.model_to_display(link.range.end);
            if disp_start >= disp_end {
                continue;
            }
            let mut rune_link = Link::new(disp_start..disp_end, link.full_url.clone())
                .href(link.full_url.clone())
                .help(format!("{open_hint} {}", link.full_url));
            if cmd_held {
                rune_link =
                    rune_link.hover(LinkPaint::new().bg(accent2.alpha(0.14)).underline(accent2));
            }
            editor = editor.link(rune_link);
            attached_any_link = true;
        }
        if attached_any_link && cmd_held {
            editor = editor.on_link(|s: &mut RustNotesApp, url, tx| {
                open_url_with_toast(s, url, tx);
            });
        }
    }

    // Inline Markdown image previews attached directly below their Markdown lines
    if !doc.images.is_empty() {
        let content_w = (pane_width - pad_x * 2.0).max(180.0);
        let max_img_h = if pane_height < 300.0 {
            72.0
        } else if pane_height < 360.0 {
            130.0
        } else {
            INLINE_IMAGE_MAX_H
        };
        for (idx, img) in doc.images.iter().enumerate() {
            if let Some((widget_h, widget_el)) = build_inline_image_widget(
                is_secondary,
                state.pane_id,
                idx,
                img,
                data_dir,
                images,
                content_w,
                max_img_h,
                scale,
                theme,
                compact_inline_images,
            ) {
                editor = editor.line_widget(img.full_range.start, widget_h, widget_el);
            }
        }
    }

    let mut content_col = col()
        .key(format!("pane-content-{}-{note_id_key}", state.pane_id))
        .w(pane_width)
        .pt(pad_top)
        .pb(bottom_pad.max(16.0))
        .pl(pad_x)
        .pr(pad_x)
        .gap(12.0)
        .child(editor);

    // Clickable answers for math expressions without trailing `=`
    if !deco.non_equals_math.is_empty() {
        let mut pills = row().gap(8.0).flex_wrap().items_center();
        for (line_idx, val) in deco.non_equals_math {
            let val_copy = val.clone();
            pills = pills.child(
                el()
                    .key(format!("math-chip-{}-{line_idx}", state.pane_id))
                    .role("button")
                    .label(format!("Copy {val}"))
                    .px(8.0)
                    .py(3.0)
                    .radius(6.0)
                    .fill(block_fill)
                    .border(1.0, accent3.alpha(0.45))
                    .hover(accent3.alpha(0.18))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        tx.copy(val_copy.clone());
                        s.show_toast(format!("Copied {val_copy}"), tx.t());
                    })
                    .child(
                        text(format!("= {val}"))
                            .font(ui_text_style(font_px * 0.85, true).mono())
                            .color(accent3),
                    ),
            );
        }
        content_col = content_col.child(pills);
    }

    // Inline Sum / Average / Count summary block below note body
    if let Some(sum) = sum_eval {
        let total = sum.formatted_total.clone();
        let total_copy = total.clone();
        content_col = content_col.child(
            el()
                .key(format!("sum-summary-{}", state.pane_id))
                .role("button")
                .label(format!("Copy total {total}"))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    tx.copy(total_copy.clone());
                    s.show_toast(format!("Copied {total_copy}"), tx.t());
                })
                .child(
                    text(format!("Total: {total}"))
                        .font(note_text_style(font_px, false, false))
                        .color(fg_subtle_plus),
                ),
        );
    } else if let Some(avg) = avg_eval {
        let formatted = avg.formatted_average.clone();
        let count = avg.count;
        let avg_copy = formatted.clone();
        content_col = content_col.child(
            el()
                .key(format!("avg-summary-{}", state.pane_id))
                .role("button")
                .label(format!("Copy average {formatted}"))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    tx.copy(avg_copy.clone());
                    s.show_toast(format!("Copied {avg_copy}"), tx.t());
                })
                .child(
                    text(format!("Average: {formatted} ({count} items)"))
                        .font(note_text_style(font_px, false, false))
                        .color(fg_subtle_plus),
                ),
        );
    } else if let Some(c) = count_eval {
        let lines = [
            format!("Items: {}", c.items),
            format!("Words: {}", c.words),
            format!("Characters: {}", c.characters),
            format!("Lines: {}", c.lines),
            format!("Flesch Reading Ease Score: {:.2}", c.reading_ease),
            format!("Flesch-Kincaid Grade Level: {:.2}", c.grade_level),
        ];
        let full_copy = lines.join("\n");
        let mut count_col = col()
            .key(format!("count-summary-{}", state.pane_id))
            .role("button")
            .label("Copy counts")
            .gap(3.0)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                tx.copy(full_copy.clone());
                s.show_toast("Copied counts", tx.t());
            });
        for line in lines {
            count_col = count_col.child(
                text(line)
                    .font(note_text_style(font_px, false, false))
                    .color(fg_subtle_plus),
            );
        }
        content_col = content_col.child(count_col);
    }

    let (sb_thumb, sb_track) = scrollbar_colors_for_theme(theme);
    let scroll_key = format!("pane-scroll-{}", state.pane_id);
    let scroll = with_vertical_scrollbar(
        &scroll_key,
        col()
            .key(scroll_key.clone())
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(content_col),
        sb_thumb,
        sb_track,
        0.0,
    );

    let paper = paper_canvas(
        &format!("pane-paper-{}", state.pane_id),
        paper_type,
        settings.paper_opacity,
        theme,
        line_height,
        state.scroll_offset_y,
    )
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));

    let mut root = col()
        .key(format!("pane-root-{}", state.pane_id))
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(bg_color)
        .child(paper)
        .child(scroll);

    // Popovers (Slash keyword menu, :: Extensions, Math variable autocomplete)
    if let Some(pop) = view_popovers(
        is_secondary,
        settings,
        theme,
        math_eval,
        extensions,
        state,
    ) {
        root = root.child(pop);
    }

    root
}

const INLINE_IMAGE_MAX_H: f32 = 320.0;
const INLINE_IMAGE_MIN_H: f32 = 48.0;
const INLINE_IMAGE_MIN_CARD_W: f32 = 220.0;

/// Compute `(card_w, img_box_h)` for an inline image preview card from its intrinsic dimensions
/// and available width. Shared by both the loading placeholder and loaded image card so card
/// geometry is pixel-identical before and after async decode completes.
#[cfg(test)]
pub(crate) fn compute_inline_image_card_layout(iw: f32, ih: f32, max_img_w: f32) -> (f32, f32) {
    compute_inline_image_card_layout_with_max_h(iw, ih, max_img_w, INLINE_IMAGE_MAX_H)
}

fn compute_inline_image_display_size(
    iw: f32,
    ih: f32,
    max_img_w: f32,
    max_img_h: f32,
) -> (f32, f32) {
    let cap_h = max_img_h.max(INLINE_IMAGE_MIN_H);
    let mut disp_w = iw.min(max_img_w);
    let mut disp_h = ih * (disp_w / iw);
    if disp_h > cap_h {
        let ratio = cap_h / disp_h;
        disp_h = cap_h;
        disp_w *= ratio;
    }
    (disp_w.round().max(1.0), disp_h.clamp(INLINE_IMAGE_MIN_H, cap_h).round())
}

pub(crate) fn compute_inline_image_card_layout_with_max_h(
    iw: f32,
    ih: f32,
    max_img_w: f32,
    max_img_h: f32,
) -> (f32, f32) {
    let (disp_w, img_box_h) = compute_inline_image_display_size(iw, ih, max_img_w, max_img_h);
    let card_w = if inline_image_uses_horizontal_card(disp_w, img_box_h, max_img_w) {
        let side_w = (max_img_w - disp_w - 1.0).clamp(160.0, 224.0).round();
        (disp_w + 1.0 + side_w).min(max_img_w).round()
    } else {
        disp_w.max(INLINE_IMAGE_MIN_CARD_W).min(max_img_w).round()
    };
    (card_w, img_box_h)
}

fn inline_image_uses_horizontal_card(disp_w: f32, img_box_h: f32, max_img_w: f32) -> bool {
    disp_w + 16.0 < INLINE_IMAGE_MIN_CARD_W
        && img_box_h <= 140.0
        && max_img_w >= disp_w + 160.0
}

/// Mirror `rune::ImageCache::file_scaled` downscaling for large raster images so the loading
/// placeholder uses the exact same aspect-rounded dimensions that `decoded.intrinsic_size()`
/// will report once decode completes.
fn simulate_file_scaled_dims(w: u32, h: u32, max_px: u32) -> (f32, f32) {
    let longest = w.max(h);
    if max_px == 0 || longest <= max_px {
        return (w as f32, h as f32);
    }
    if w >= h {
        let nh = ((f64::from(h) * f64::from(max_px)) / f64::from(w))
            .round()
            .clamp(1.0, f64::from(max_px)) as u32;
        (max_px as f32, nh as f32)
    } else {
        let nw = ((f64::from(w) * f64::from(max_px)) / f64::from(h))
            .round()
            .clamp(1.0, f64::from(max_px)) as u32;
        (nw as f32, max_px as f32)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_inline_image_widget(
    is_secondary: bool,
    pane_id: &'static str,
    idx: usize,
    img: &MarkdownImage,
    data_dir: &Path,
    images: &AppImageCache,
    content_w: f32,
    max_img_h: f32,
    scale: f32,
    theme: &ThemePalette,
    compact_inline_images: bool,
) -> Option<(f32, El)> {
    let path = resolve_image_path(data_dir, &img.url)?;
    let alt_label = if img.alt.trim().is_empty() {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image")
            .to_owned()
    } else {
        img.alt.trim().to_owned()
    };

    let card_bg = if theme.is_dark_theme {
        Color::srgba_u8(28, 31, 33, 238)
    } else {
        hex_to_color(&theme.background_fade)
    };
    let well_bg = if theme.is_dark_theme {
        Color::srgba_u8(24, 27, 29, 242)
    } else {
        Color::srgba_u8(0, 0, 0, 10)
    };
    let card_border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 42)
    } else {
        Color::srgba_u8(0, 0, 0, 30)
    };
    let pill_bg = if theme.is_dark_theme {
        Color::srgb_u8(44, 48, 52)
    } else {
        hex_to_color(&theme.background)
    };
    let pill_border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 48)
    } else {
        Color::srgba_u8(0, 0, 0, 42)
    };
    let fg = hex_to_color(&theme.type_main);
    let secondary_fg = if theme.is_dark_theme {
        Color::srgb_u8(180, 190, 194)
    } else {
        hex_to_color(&theme.type_subtle_plus)
    };
    let accent = if theme.is_dark_theme {
        Color::srgb_u8(122, 208, 255)
    } else {
        Color::srgb_u8(22, 92, 132)
    };
    let warn = if theme.is_dark_theme {
        Color::srgb_u8(245, 183, 89)
    } else {
        Color::srgb_u8(154, 82, 0)
    };
    let danger = if theme.is_dark_theme {
        Color::srgb_u8(255, 158, 153)
    } else {
        Color::srgb_u8(153, 20, 20)
    };

    let max_img_w = content_w.min(540.0);
    let outer_pad_top = 4.0_f32;
    let outer_pad_bot = 12.0_f32;
    let outer_pad_v = outer_pad_top + outer_pad_bot;
    let footer_h = 30.0_f32;
    let md_range = img.full_range.clone();

    let status_pill_btn = |key: String,
                           label: &str,
                           a11y: &str,
                           tint: Color,
                           bg_fill: Color,
                           border_c: Color,
                           hover_bg: Color| {
        el()
            .key(key)
            .role("button")
            .label(a11y.to_owned())
            .shrink_by(0.0)
            .h(24.0)
            .px(8.0)
            .center()
            .radius(6.0)
            .fill(bg_fill)
            .border(1.0, border_c)
            .hover(hover_bg)
            .cursor(Cursor::Pointer)
            .child(text(label.to_owned()).font(ui_text_style(11.0, true)).color(tint))
    };

    if !path.exists() {
        let rel_path = img.url.clone();
        let copy_path_val = rel_path.clone();
        let detail_text = if img.alt.trim().is_empty() {
            rel_path.clone()
        } else {
            format!("{} · {rel_path}", img.alt.trim())
        };
        let relocate_range = md_range.clone();
        let relocate_alt = img.alt.trim().to_owned();
        let remove_range = md_range.clone();
        let path_for_retry = path.clone();
        let card_w = content_w.min(720.0);
        let stacked = card_w < 540.0;
        let card_h = if stacked { 84.0 } else { 54.0 };

        let info_block = row()
            .grow(1.0)
            .min_w(0.0)
            .gap(10.0)
            .items_center()
            .child(
                el()
                    .size(22.0, 22.0)
                    .shrink_by(0.0)
                    .radius(11.0)
                    .center()
                    .fill(warn.alpha(0.18))
                    .border(1.0, warn.alpha(0.65))
                    .child(text("!").font(ui_text_style(12.0, true)).color(warn)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("Missing image — file not found")
                            .font(ui_text_style(11.5, true))
                            .color(fg)
                            .truncate(),
                    )
                    .child(
                        text(detail_text)
                            .font(ui_text_style(10.5, false).mono())
                            .color(secondary_fg)
                            .truncate(),
                    ),
            );

        let actions_row = row()
            .gap(6.0)
            .shrink_by(0.0)
            .items_center()
            .child(
                status_pill_btn(
                    format!("img-missing-relocate-{pane_id}-{idx}"),
                    "Relocate",
                    "Relocate missing image file",
                    accent,
                    pill_bg,
                    accent.alpha(0.55),
                    accent.alpha(0.2),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.open_relocate_image_picker(
                        is_secondary,
                        relocate_range.clone(),
                        relocate_alt.clone(),
                        tx,
                    );
                }),
            )
            .child(
                status_pill_btn(
                    format!("img-missing-retry-{pane_id}-{idx}"),
                    "Retry",
                    "Retry missing image",
                    fg,
                    pill_bg,
                    pill_border,
                    accent.alpha(0.16),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.images.invalidate(&path_for_retry);
                    if path_for_retry.exists() {
                        s.show_toast("Retrying image…", tx.t());
                    } else {
                        s.show_toast("Image still missing", tx.t());
                    }
                }),
            )
            .child(
                status_pill_btn(
                    format!("img-missing-copy-path-{pane_id}-{idx}"),
                    "Copy Path",
                    "Copy image path",
                    fg,
                    pill_bg,
                    pill_border,
                    accent.alpha(0.16),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    tx.copy(copy_path_val.clone());
                    s.show_toast("Copied image path", tx.t());
                }),
            )
            .child(
                status_pill_btn(
                    format!("img-missing-del-{pane_id}-{idx}"),
                    "Remove",
                    "Remove missing image",
                    danger,
                    danger.alpha(0.14),
                    danger.alpha(0.52),
                    danger.alpha(0.24),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.remove_image_in_pane(is_secondary, remove_range.clone(), tx.t());
                }),
            );

        let bar = if stacked {
            col()
                .key(format!("img-missing-card-{pane_id}-{idx}"))
                .w(card_w)
                .h(card_h)
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .justify_center()
                .radius(9.0)
                .fill(card_bg)
                .border(1.0, warn.alpha(0.55))
                .child(info_block)
                .child(actions_row)
        } else {
            row()
                .key(format!("img-missing-card-{pane_id}-{idx}"))
                .w(card_w)
                .h(card_h)
                .px(12.0)
                .gap(10.0)
                .items_center()
                .justify_between()
                .radius(9.0)
                .fill(card_bg)
                .border(1.0, warn.alpha(0.55))
                .child(info_block)
                .child(actions_row)
        };

        let wrap = el()
            .key(format!("img-widget-{pane_id}-{idx}"))
            .w_full()
            .pt(outer_pad_top)
            .pb(outer_pad_bot)
            .child(bar);
        return Some((card_h + outer_pad_v, wrap));
    }

    let decoded = images.get_or_load(&path, scale);

    if let Some(err) = decoded.error() {
        let rel_path = img.url.clone();
        let copy_path_val = rel_path.clone();
        let detail_line = format!("{rel_path} · {err}");
        let remove_range = md_range.clone();
        let path_for_retry = path.clone();
        let card_w = content_w.min(720.0);
        let stacked = card_w < 460.0;
        let card_h = if stacked { 80.0 } else { 54.0 };

        let info_block = row()
            .grow(1.0)
            .min_w(0.0)
            .gap(10.0)
            .items_center()
            .child(
                el()
                    .size(22.0, 22.0)
                    .shrink_by(0.0)
                    .radius(11.0)
                    .center()
                    .fill(danger.alpha(0.18))
                    .border(1.0, danger.alpha(0.65))
                    .child(text("!").font(ui_text_style(12.0, true)).color(danger)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("Could not decode image")
                            .font(ui_text_style(11.5, true))
                            .color(fg)
                            .truncate(),
                    )
                    .child(
                        text(detail_line)
                            .font(ui_text_style(10.5, false).mono())
                            .color(secondary_fg)
                            .truncate(),
                    ),
            );

        let actions_row = row()
            .gap(6.0)
            .shrink_by(0.0)
            .items_center()
            .child(
                status_pill_btn(
                    format!("img-retry-{pane_id}-{idx}"),
                    "Retry",
                    "Retry decoding image",
                    accent,
                    pill_bg,
                    accent.alpha(0.5),
                    accent.alpha(0.18),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.images.invalidate(&path_for_retry);
                    if path_for_retry.exists() {
                        s.show_toast("Retrying image…", tx.t());
                    } else {
                        s.show_toast("Image still missing", tx.t());
                    }
                }),
            )
            .child(
                status_pill_btn(
                    format!("img-copy-path-{pane_id}-{idx}"),
                    "Copy Path",
                    "Copy image path",
                    fg,
                    pill_bg,
                    pill_border,
                    accent.alpha(0.16),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    tx.copy(copy_path_val.clone());
                    s.show_toast("Copied image path", tx.t());
                }),
            )
            .child(
                status_pill_btn(
                    format!("img-del-{pane_id}-{idx}"),
                    "Remove",
                    "Remove broken image",
                    danger,
                    danger.alpha(0.14),
                    danger.alpha(0.52),
                    danger.alpha(0.24),
                )
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.remove_image_in_pane(is_secondary, remove_range.clone(), tx.t());
                }),
            );

        let bar = if stacked {
            col()
                .key(format!("img-err-card-{pane_id}-{idx}"))
                .w(card_w)
                .h(card_h)
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .justify_center()
                .radius(9.0)
                .fill(card_bg)
                .border(1.0, danger.alpha(0.55))
                .child(info_block)
                .child(actions_row)
        } else {
            row()
                .key(format!("img-err-card-{pane_id}-{idx}"))
                .w(card_w)
                .h(card_h)
                .px(12.0)
                .gap(10.0)
                .items_center()
                .justify_between()
                .radius(9.0)
                .fill(card_bg)
                .border(1.0, danger.alpha(0.55))
                .child(info_block)
                .child(actions_row)
        };

        let wrap = el()
            .key(format!("img-widget-{pane_id}-{idx}"))
            .w_full()
            .pt(outer_pad_top)
            .pb(outer_pad_bot)
            .child(bar);
        return Some((card_h + outer_pad_v, wrap));
    }

    let action_btn = |key: String,
                      label: &str,
                      a11y: &str,
                      tint: Color,
                      btn_fill: Color,
                      btn_border: Color,
                      hover_bg: Color,
                      min_w: f32,
                      px_pad: f32,
                      compact_btn: bool| {
        el()
            .key(key)
            .role("button")
            .label(a11y.to_owned())
            .shrink_by(0.0)
            .h(24.0)
            .min_w(min_w.max(24.0))
            .px(px_pad)
            .center()
            .radius(5.0)
            .fill(btn_fill)
            .border(1.0, btn_border)
            .hover(hover_bg)
            .cursor(Cursor::Pointer)
            .child(
                text(label.to_owned())
                    .font(ui_text_style(if compact_btn { 9.5 } else { 10.5 }, true))
                    .color(tint),
            )
    };

    if compact_inline_images {
        let strip_h = 46.0_f32;
        let strip_pad_bot = 6.0_f32;
        let strip_w = max_img_w.min(540.0);
        let range_for_remove = md_range.clone();
        let path_for_lightbox = path.clone();
        let alt_for_lightbox = alt_label.clone();
        let range_for_lightbox = md_range.clone();
        let path_for_expand = path.clone();
        let alt_for_expand = alt_label.clone();
        let range_for_expand = md_range.clone();
        let path_for_ocr = path.clone();
        let ocr_after_byte = md_range.end;

        let thumb = if decoded.intrinsic_size().is_some() {
            el()
                .key(format!("img-surface-{pane_id}-{idx}"))
                .role("button")
                .label(format!("Inspect image {alt_label}"))
                .size(50.0, 34.0)
                .shrink_by(0.0)
                .radius(5.0)
                .border(1.0, card_border)
                .clip_rounded(5.0)
                .fill(well_bg)
                .pixels_fit(decoded.pixels(), SurfaceFit::Fit)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp| {
                    s.open_image_lightbox(LightboxImage {
                        path: path_for_lightbox.clone(),
                        alt: alt_for_lightbox.clone(),
                        is_secondary,
                        markdown_range: range_for_lightbox.clone(),
                    });
                })
        } else {
            el()
                .key(format!("img-loading-surface-{pane_id}-{idx}"))
                .size(50.0, 34.0)
                .shrink_by(0.0)
                .radius(5.0)
                .fill(well_bg)
                .center()
                .child(text("…").font(ui_text_style(11.0, false)).color(secondary_fg))
        };

        let meta_caption = match decoded.intrinsic_size() {
            Some([iw, ih]) => format!("{alt_label} · {}×{}", iw.round() as u32, ih.round() as u32),
            None => format!("Loading {alt_label}…"),
        };

        let mut actions = row()
            .key(format!("img-actions-{pane_id}-{idx}"))
            .gap(4.0)
            .shrink_by(0.0)
            .items_center()
            .child(
                action_btn(
                    format!("img-expand-{pane_id}-{idx}"),
                    "Expand",
                    "Expand image in lightbox",
                    accent,
                    pill_bg,
                    accent.alpha(0.45),
                    accent.alpha(0.18),
                    24.0,
                    6.0,
                    true,
                )
                .on_press(move |s: &mut RustNotesApp| {
                    s.open_image_lightbox(LightboxImage {
                        path: path_for_expand.clone(),
                        alt: alt_for_expand.clone(),
                        is_secondary,
                        markdown_range: range_for_expand.clone(),
                    });
                }),
            );
        if decoded.intrinsic_size().is_some() {
            let img_for_copy = decoded.clone();
            actions = actions
                .child(
                    action_btn(
                        format!("img-copy-{pane_id}-{idx}"),
                        "Copy",
                        "Copy image to clipboard",
                        fg,
                        pill_bg,
                        pill_border,
                        accent.alpha(0.16),
                        24.0,
                        6.0,
                        true,
                    )
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        tx.copy_image(&img_for_copy);
                        s.show_toast("Copied image", tx.t());
                    }),
                )
                .child(
                    action_btn(
                        format!("img-ocr-{pane_id}-{idx}"),
                        "OCR",
                        "Extract text from image with OCR",
                        fg,
                        pill_bg,
                        pill_border,
                        accent.alpha(0.16),
                        24.0,
                        6.0,
                        true,
                    )
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.ocr_image_at_path(&path_for_ocr, is_secondary, ocr_after_byte, tx.t());
                    }),
                );
        }
        actions = actions.child(
            action_btn(
                format!("img-del-{pane_id}-{idx}"),
                "×",
                "Remove image from note",
                danger,
                danger.alpha(0.14),
                danger.alpha(0.5),
                danger.alpha(0.24),
                24.0,
                5.0,
                true,
            )
            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                s.remove_image_in_pane(is_secondary, range_for_remove.clone(), tx.t());
            }),
        );

        let card = row()
            .key(format!("img-card-{pane_id}-{idx}"))
            .w(strip_w)
            .h(strip_h)
            .px(8.0)
            .gap(8.0)
            .items_center()
            .justify_between()
            .radius(8.0)
            .fill(card_bg)
            .border(1.0, card_border)
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(8.0)
                    .items_center()
                    .child(thumb)
                    .child(
                        text(meta_caption)
                            .font(ui_text_style(11.0, false))
                            .color(fg)
                            .truncate()
                            .shrink(),
                    ),
            )
            .child(actions);

        let wrap = el()
            .key(format!("img-widget-{pane_id}-{idx}"))
            .w_full()
            .pt(outer_pad_top)
            .pb(strip_pad_bot)
            .child(card);
        return Some((strip_h + outer_pad_top + strip_pad_bot, wrap));
    }

    let Some([iw, ih]) = decoded.intrinsic_size() else {
        let probed = images.probe_dimensions(&path);
        let (disp_w, card_w, img_box_h, dim_hint) = match probed {
            Some((pw, ph)) if pw > 0 && ph > 0 => {
                let is_svg = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
                let (ew, eh) = if is_svg {
                    (pw as f32, ph as f32)
                } else {
                    let max_px = (800.0 * scale.max(1.0)).round().clamp(1.0, 8192.0) as u32;
                    simulate_file_scaled_dims(pw, ph, max_px)
                };
                let (dw, _) = compute_inline_image_display_size(ew, eh, max_img_w, max_img_h);
                let (cw, bh) =
                    compute_inline_image_card_layout_with_max_h(ew, eh, max_img_w, max_img_h);
                (dw, cw, bh, Some((pw, ph)))
            }
            _ => {
                let cw = max_img_w.min(280.0).round();
                (cw, cw, 92.0_f32.min(max_img_h), None)
            }
        };
        let range_for_remove = md_range.clone();
        let footer_label = match dim_hint {
            Some((w, h)) if card_w >= 430.0 => format!("Loading {alt_label}… · {w}×{h}"),
            _ => format!("Loading {alt_label}…"),
        };

        let del_btn = action_btn(
            format!("img-del-{pane_id}-{idx}"),
            "×",
            "Remove image from note",
            danger,
            danger.alpha(0.14),
            danger.alpha(0.5),
            danger.alpha(0.24),
            24.0,
            5.0,
            card_w < 275.0,
        )
        .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
            s.remove_image_in_pane(is_secondary, range_for_remove.clone(), tx.t());
        });

        let horizontal = inline_image_uses_horizontal_card(disp_w, img_box_h, max_img_w);
        let (widget_h, card) = if horizontal {
            let card_h = img_box_h + 2.0;
            let h_card = row()
                .key(format!("img-card-{pane_id}-{idx}"))
                .w(card_w)
                .h(card_h)
                .radius(9.0)
                .fill(card_bg)
                .border(1.0, card_border)
                .clip_rounded(9.0)
                .child(
                    el()
                        .key(format!("img-loading-surface-{pane_id}-{idx}"))
                        .w(disp_w)
                        .h(img_box_h)
                        .shrink_by(0.0)
                        .fill(well_bg)
                        .center()
                        .child(
                            text("Loading…")
                                .font(ui_text_style(11.0, false))
                                .color(secondary_fg),
                        ),
                )
                .child(el().w(1.0).h_full().fill(card_border))
                .child(
                    col()
                        .key(format!("img-footer-{pane_id}-{idx}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .px(8.0)
                        .py(6.0)
                        .justify_between()
                        .fill(card_bg)
                        .child(
                            text(footer_label)
                                .font(ui_text_style(10.5, false))
                                .color(secondary_fg)
                                .truncate(),
                        )
                        .child(
                            row()
                                .key(format!("img-actions-{pane_id}-{idx}"))
                                .gap(4.0)
                                .items_center()
                                .child(del_btn),
                        ),
                );
            (card_h + outer_pad_v, h_card)
        } else {
            let loading_footer = row()
                .key(format!("img-footer-{pane_id}-{idx}"))
                .w_full()
                .h(footer_h)
                .px(8.0)
                .gap(6.0)
                .items_center()
                .justify_between()
                .fill(card_bg)
                .child(
                    text(footer_label)
                        .font(ui_text_style(10.5, false))
                        .color(secondary_fg)
                        .truncate()
                        .shrink(),
                )
                .child(
                    row()
                        .key(format!("img-actions-{pane_id}-{idx}"))
                        .gap(4.0)
                        .shrink_by(0.0)
                        .items_center()
                        .child(del_btn),
                );
            let v_card = col()
                .key(format!("img-card-{pane_id}-{idx}"))
                .w(card_w)
                .radius(9.0)
                .fill(card_bg)
                .border(1.0, card_border)
                .clip_rounded(9.0)
                .child(
                    el()
                        .key(format!("img-loading-surface-{pane_id}-{idx}"))
                        .w_full()
                        .h(img_box_h)
                        .fill(well_bg)
                        .center()
                        .child(
                            text("Loading…")
                                .font(ui_text_style(11.5, false))
                                .color(secondary_fg),
                        ),
                )
                .child(el().w_full().h(1.0).fill(card_border))
                .child(loading_footer);
            (img_box_h + footer_h + outer_pad_v + 2.0, v_card)
        };

        let wrap = el()
            .key(format!("img-widget-{pane_id}-{idx}"))
            .w_full()
            .pt(outer_pad_top)
            .pb(outer_pad_bot)
            .child(card);
        return Some((widget_h, wrap));
    };

    if iw <= 0.0 || ih <= 0.0 {
        return None;
    }

    let (disp_w, _) = compute_inline_image_display_size(iw, ih, max_img_w, max_img_h);
    let (card_w, img_box_h) =
        compute_inline_image_card_layout_with_max_h(iw, ih, max_img_w, max_img_h);
    let horizontal = inline_image_uses_horizontal_card(disp_w, img_box_h, max_img_w);

    let path_for_lightbox = path.clone();
    let alt_for_lightbox = alt_label.clone();
    let range_for_lightbox = md_range.clone();
    let path_for_expand = path.clone();
    let alt_for_expand = alt_label.clone();
    let range_for_expand = md_range.clone();

    let img_for_copy = decoded.clone();
    let path_for_ocr = path.clone();
    let ocr_after_byte = md_range.end;
    let range_for_remove = md_range.clone();

    let compact_footer = horizontal || card_w < 275.0;
    let btn_px = if compact_footer { 4.5 } else { 7.0 };
    let footer_caption = if !horizontal && card_w >= 430.0 {
        format!(
            "{alt_label} · {}×{}",
            iw.round() as u32,
            ih.round() as u32
        )
    } else {
        alt_label.clone()
    };

    let actions_bar = row()
        .key(format!("img-actions-{pane_id}-{idx}"))
        .gap(if compact_footer { 3.0 } else { 4.0 })
        .shrink_by(0.0)
        .items_center()
        .child(
            action_btn(
                format!("img-expand-{pane_id}-{idx}"),
                "Expand",
                "Expand image in lightbox",
                accent,
                pill_bg,
                accent.alpha(0.45),
                accent.alpha(0.18),
                24.0,
                btn_px,
                compact_footer,
            )
            .on_press(move |s: &mut RustNotesApp| {
                s.open_image_lightbox(LightboxImage {
                    path: path_for_expand.clone(),
                    alt: alt_for_expand.clone(),
                    is_secondary,
                    markdown_range: range_for_expand.clone(),
                });
            }),
        )
        .child(
            action_btn(
                format!("img-copy-{pane_id}-{idx}"),
                "Copy",
                "Copy image to clipboard",
                fg,
                pill_bg,
                pill_border,
                accent.alpha(0.16),
                24.0,
                btn_px,
                compact_footer,
            )
            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                tx.copy_image(&img_for_copy);
                s.show_toast("Copied image", tx.t());
            }),
        )
        .child(
            action_btn(
                format!("img-ocr-{pane_id}-{idx}"),
                "OCR",
                "Extract text from image with OCR",
                fg,
                pill_bg,
                pill_border,
                accent.alpha(0.16),
                24.0,
                btn_px,
                compact_footer,
            )
            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                s.ocr_image_at_path(&path_for_ocr, is_secondary, ocr_after_byte, tx.t());
            }),
        )
        .child(
            action_btn(
                format!("img-del-{pane_id}-{idx}"),
                "×",
                "Remove image from note",
                danger,
                danger.alpha(0.14),
                danger.alpha(0.5),
                danger.alpha(0.24),
                24.0,
                if compact_footer { 4.5 } else { 6.0 },
                compact_footer,
            )
            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                s.remove_image_in_pane(is_secondary, range_for_remove.clone(), tx.t());
            }),
        );

    let (widget_h, card) = if horizontal {
        let card_h = img_box_h + 2.0;
        let dims_line = format!("{} × {}", iw.round() as u32, ih.round() as u32);
        let h_card = row()
            .key(format!("img-card-{pane_id}-{idx}"))
            .w(card_w)
            .h(card_h)
            .radius(9.0)
            .fill(card_bg)
            .border(1.0, card_border)
            .clip_rounded(9.0)
            .child(
                el()
                    .key(format!("img-surface-{pane_id}-{idx}"))
                    .role("button")
                    .label(format!("Inspect image {alt_label}"))
                    .w(disp_w)
                    .h(img_box_h)
                    .shrink_by(0.0)
                    .fill(well_bg)
                    .pixels_fit(decoded.pixels(), SurfaceFit::Fit)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut RustNotesApp| {
                        s.open_image_lightbox(LightboxImage {
                            path: path_for_lightbox.clone(),
                            alt: alt_for_lightbox.clone(),
                            is_secondary,
                            markdown_range: range_for_lightbox.clone(),
                        });
                    }),
            )
            .child(el().w(1.0).h_full().fill(card_border))
            .child(
                col()
                    .key(format!("img-footer-{pane_id}-{idx}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(4.0)
                    .justify_between()
                    .fill(card_bg)
                    .child(
                        col()
                            .w_full()
                            .gap(1.0)
                            .child(
                                text(footer_caption)
                                    .font(ui_text_style(11.0, true))
                                    .color(fg)
                                    .truncate(),
                            )
                            .child(
                                text(dims_line)
                                    .font(ui_text_style(10.0, false).mono())
                                    .color(secondary_fg)
                                    .truncate(),
                            ),
                    )
                    .child(actions_bar),
            );
        (card_h + outer_pad_v, h_card)
    } else {
        let footer = row()
            .key(format!("img-footer-{pane_id}-{idx}"))
            .w_full()
            .h(footer_h)
            .px(if compact_footer { 6.0 } else { 8.0 })
            .gap(if compact_footer { 4.0 } else { 6.0 })
            .items_center()
            .justify_between()
            .fill(card_bg)
            .child(
                text(footer_caption)
                    .font(ui_text_style(if compact_footer { 10.5 } else { 11.0 }, false))
                    .color(secondary_fg)
                    .truncate()
                    .shrink(),
            )
            .child(actions_bar);

        let img_surface = if disp_w + 2.0 < card_w {
            el()
                .key(format!("img-surface-wrap-{pane_id}-{idx}"))
                .w_full()
                .h(img_box_h)
                .fill(card_bg)
                .center()
                .child(
                    el()
                        .key(format!("img-surface-{pane_id}-{idx}"))
                        .role("button")
                        .label(format!("Inspect image {alt_label}"))
                        .w(disp_w)
                        .h(img_box_h)
                        .border(1.0, card_border)
                        .pixels_fit(decoded.pixels(), SurfaceFit::Fit)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp| {
                            s.open_image_lightbox(LightboxImage {
                                path: path_for_lightbox.clone(),
                                alt: alt_for_lightbox.clone(),
                                is_secondary,
                                markdown_range: range_for_lightbox.clone(),
                            });
                        }),
                )
        } else {
            el()
                .key(format!("img-surface-{pane_id}-{idx}"))
                .role("button")
                .label(format!("Inspect image {alt_label}"))
                .w_full()
                .h(img_box_h)
                .fill(well_bg)
                .pixels_fit(decoded.pixels(), SurfaceFit::Fit)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp| {
                    s.open_image_lightbox(LightboxImage {
                        path: path_for_lightbox.clone(),
                        alt: alt_for_lightbox.clone(),
                        is_secondary,
                        markdown_range: range_for_lightbox.clone(),
                    });
                })
        };

        let v_card = col()
            .key(format!("img-card-{pane_id}-{idx}"))
            .w(card_w)
            .radius(9.0)
            .fill(card_bg)
            .border(1.0, card_border)
            .clip_rounded(9.0)
            .child(img_surface)
            .child(el().w_full().h(1.0).fill(card_border))
            .child(footer);
        (img_box_h + footer_h + outer_pad_v + 2.0, v_card)
    };

    let wrap = el()
        .key(format!("img-widget-{pane_id}-{idx}"))
        .w_full()
        .pt(outer_pad_top)
        .pb(outer_pad_bot)
        .child(card);

    Some((widget_h, wrap))
}

fn view_popovers(
    is_secondary: bool,
    settings: &Settings,
    theme: &ThemePalette,
    math_eval: Option<&MathEvaluation>,
    extensions: &ExtensionRegistry,
    state: &NotePaneState,
) -> Option<El> {
    let menu = view_popover_menu(is_secondary, settings, theme, math_eval, extensions, state)?;
    let pane_id = state.pane_id;
    let dismiss = move |s: &mut RustNotesApp| {
        if is_secondary {
            s.secondary_pane.dismiss_popovers();
        } else {
            s.primary_pane.dismiss_popovers();
        }
    };
    Some(
        el()
            .key(format!("editor-popover-layer-{pane_id}"))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(
                el()
                    .key(format!("editor-popover-backdrop-{pane_id}"))
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .on_background_press(dismiss)
                    .on_secondary_press(move |s: &mut RustNotesApp, _, _| {
                        dismiss(s);
                    }),
            )
            .child(menu.no_window_drag()),
    )
}

fn view_popover_menu(
    is_secondary: bool,
    settings: &Settings,
    theme: &ThemePalette,
    math_eval: Option<&MathEvaluation>,
    extensions: &ExtensionRegistry,
    state: &NotePaneState,
) -> Option<El> {
    let bg = hex_to_color(&theme.background_fade);
    let border = hex_to_color(&theme.type_hyper_light);
    let fg = hex_to_color(&theme.type_main);
    let subtle = hex_to_color(&theme.type_subtle);
    let accent = hex_to_color(&theme.accent2_main);

    if state.slash_menu_open {
        let items = slash_command_items(settings);
        let mut menu = col()
            .key(format!("slash-pop-{}", state.pane_id))
            .pin(Some(34.0), Some(72.0), None, None)
            .w(230.0)
            .padding(6.0)
            .gap(2.0)
            .radius(9.0)
            .fill(bg)
            .border(1.0, border)
            .shadow(6.0, 18.0, Color::srgba_u8(0, 0, 0, 85));

        for (idx, item) in items.into_iter().enumerate() {
            let kind = item.kind;
            let k_color = theme.accent_for_keyword(kind);
            menu = menu.child(
                row()
                    .key(format!("slash-opt-{idx}"))
                    .role("button")
                    .label(item.main_keyword.clone())
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .gap(8.0)
                    .items_center()
                    .justify_between()
                    .radius(6.0)
                    .hover(accent.alpha(0.16))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.apply_slash_keyword_in_pane(is_secondary, kind, tx);
                    })
                    .child(
                        row()
                            .gap(8.0)
                            .items_center()
                            .child(
                                text(format!("{}", idx + 1))
                                    .font(ui_text_style(11.0, true).mono())
                                    .color(subtle),
                            )
                            .child(
                                text(item.main_keyword)
                                    .font(ui_text_style(12.0, true).mono())
                                    .color(k_color),
                            ),
                    )
                    .child(
                        text(item.description)
                            .font(ui_text_style(10.5, false))
                            .color(subtle),
                    ),
            );
        }
        return Some(menu);
    }

    if let Some((trigger_rel, query)) = &state.ext_menu_query {
        let matches = extensions.autocomplete(query);
        if !matches.is_empty() {
            let trigger_rel = *trigger_rel;
            let mut menu = col()
                .key(format!("ext-pop-{}", state.pane_id))
                .pin(Some(34.0), Some(78.0), None, None)
                .w(280.0)
                .padding(6.0)
                .gap(2.0)
                .radius(9.0)
                .fill(bg)
                .border(1.0, border)
                .shadow(6.0, 18.0, Color::srgba_u8(0, 0, 0, 85));

            for (idx, cmd) in matches.into_iter().take(8).enumerate() {
                let sel = idx == state.selected_popup_idx;
                let name = cmd.name.clone();
                menu = menu.child(
                    row()
                        .key(format!("ext-opt-{idx}"))
                        .role("button")
                        .label(format!("::{name}"))
                        .w_full()
                        .px(8.0)
                        .py(5.0)
                        .gap(8.0)
                        .items_center()
                        .justify_between()
                        .radius(6.0)
                        .fill(if sel { accent.alpha(0.18) } else { Color::TRANSPARENT })
                        .hover(accent.alpha(0.16))
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                            s.execute_extension_in_pane(is_secondary, trigger_rel, &name, tx);
                        })
                        .child(
                            text(format!("::{}", cmd.name))
                                .font(ui_text_style(11.5, true).mono())
                                .color(fg),
                        )
                        .child(
                            text(cmd.description.clone())
                                .font(ui_text_style(10.5, false))
                                .color(subtle)
                                .truncate(),
                        ),
                );
            }
            return Some(menu);
        }
    }

    if let Some((rel_start, prefix)) = &state.var_autocomplete_prefix {
        if let Some(m) = math_eval {
            let matches = autocomplete_variables(prefix, m);
            if !matches.is_empty() {
                let rel_start = *rel_start;
                let mut menu = col()
                    .key(format!("var-pop-{}", state.pane_id))
                    .pin(Some(34.0), Some(78.0), None, None)
                    .w(220.0)
                    .padding(6.0)
                    .gap(2.0)
                    .radius(9.0)
                    .fill(bg)
                    .border(1.0, border)
                    .shadow(6.0, 18.0, Color::srgba_u8(0, 0, 0, 85));

                for (idx, (var_name, _val)) in matches.into_iter().take(6).enumerate() {
                    let sel = idx == state.selected_popup_idx;
                    let name_clone = var_name.clone();
                    menu = menu.child(
                        row()
                            .key(format!("var-opt-{idx}"))
                            .role("button")
                            .label(var_name.clone())
                            .w_full()
                            .px(8.0)
                            .py(5.0)
                            .radius(6.0)
                            .fill(if sel { accent.alpha(0.18) } else { Color::TRANSPARENT })
                            .hover(accent.alpha(0.16))
                            .cursor(Cursor::Pointer)
                            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                                s.complete_math_var_in_pane(
                                    is_secondary,
                                    rel_start,
                                    &name_clone,
                                    tx,
                                );
                            })
                            .child(
                                text(var_name)
                                    .font(ui_text_style(11.5, true).mono())
                                    .color(fg),
                            ),
                    );
                }
                return Some(menu);
            }
        }
    }

    None
}

fn handle_pane_copy(s: &mut RustNotesApp, is_secondary: bool, cut: bool) -> Option<ClipboardContent> {
    let content = s.pane_note_content(is_secondary).to_owned();
    let pane = if is_secondary {
        &s.secondary_pane
    } else {
        &s.primary_pane
    };
    let header = parse_header(&content, &s.settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let selection = pane.last_selection;
    let cursor = pane.last_cursor_byte;

    if cut && selection.is_none() {
        let (cut_text, new_content, new_cursor) = cut_current_line(&content, cursor);
        s.apply_pane_content_edit(is_secondary, new_content, new_cursor);
        return Some(ClipboardContent::new(cut_text));
    }

    let is_list_note = header.kind == Some(KeywordKind::List);
    let prepared = prepare_copy(&content, selection, cursor, is_code_note, is_list_note, &s.settings);
    Some(ClipboardContent::new(prepared))
}

fn handle_pane_paste(
    s: &mut RustNotesApp,
    is_secondary: bool,
    clip: &ClipboardContent,
    tx: &mut Tx,
) -> bool {
    let raw = clip.text();
    if raw.trim().is_empty() {
        if let Some(img) = clip.image() {
            if s.insert_image_bytes_in_pane(is_secondary, img.png(), "png", "screenshot", tx.t()) {
                return true;
            }
        }
        let image_files: Vec<PathBuf> = clip
            .files()
            .iter()
            .filter(|p| is_supported_image_file(p))
            .cloned()
            .collect();
        if !image_files.is_empty()
            && s.insert_image_files_in_pane(is_secondary, &image_files, tx.t()) > 0
        {
            return true;
        }
    } else if !clip.files().is_empty()
        && clip.files().iter().all(|p| is_supported_image_file(p))
    {
        let image_files: Vec<PathBuf> = clip.files().to_vec();
        if s.insert_image_files_in_pane(is_secondary, &image_files, tx.t()) > 0 {
            return true;
        }
    }

    let content = s.pane_note_content(is_secondary).to_owned();
    let header = parse_header(&content, &s.settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let transformed = transform_paste(raw, is_code_note, false, &s.settings);
    if transformed == raw {
        return false;
    }
    let pane = if is_secondary {
        &mut s.secondary_pane
    } else {
        &mut s.primary_pane
    };
    pane.edit.insert(&transformed);
    let updated = pane.edit.text.clone();
    let cursor = pane.edit.focus;
    s.apply_pane_content_edit(is_secondary, updated, cursor);
    true
}

fn selected_line_range(
    content: &str,
    cursor_byte: usize,
    selection: Option<(usize, usize)>,
) -> (usize, usize) {
    if let Some((a, b)) = selection {
        let start = clamp_char_boundary(content, a.min(b));
        let end = clamp_char_boundary(content, a.max(b));
        let start_line = line_index_at_byte(content, start);
        let effective_end = if end > start && content.as_bytes().get(end - 1) == Some(&b'\n') {
            end - 1
        } else {
            end
        };
        let end_line = line_index_at_byte(content, effective_end);
        (start_line, end_line.max(start_line))
    } else {
        let line = line_index_at_byte(content, cursor_byte);
        (line, line)
    }
}

fn shifted_column_cursor_to_line(
    old_content: &str,
    old_line_idx: usize,
    old_cursor: usize,
    new_content: &str,
    new_line_idx: usize,
) -> usize {
    let old_clamped = clamp_char_boundary(old_content, old_cursor);
    let (old_start, old_end) =
        line_bounds_at_byte(old_content, line_start_byte(old_content, old_line_idx));
    let clamped_in_old = old_clamped.clamp(old_start, old_end);
    let dist_from_end = old_end.saturating_sub(clamped_in_old);

    let new_line_start = line_start_byte(new_content, new_line_idx);
    let (new_start, new_end) = line_bounds_at_byte(new_content, new_line_start);
    let target = new_end.saturating_sub(dist_from_end).max(new_start);
    clamp_char_boundary(new_content, target)
}

fn shifted_column_cursor(
    old_content: &str,
    new_content: &str,
    line_idx: usize,
    old_cursor: usize,
) -> usize {
    shifted_column_cursor_to_line(old_content, line_idx, old_cursor, new_content, line_idx)
}

fn line_range_selection(content: &str, start_line: usize, end_line: usize) -> (usize, usize) {
    let sel_start = line_start_byte(content, start_line);
    let end_line_start = line_start_byte(content, end_line);
    let (_, sel_end) = line_bounds_at_byte(content, end_line_start);
    (sel_start, sel_end.max(sel_start))
}

fn selection_after_line_edit(
    old_content: &str,
    new_content: &str,
    start_line: usize,
    end_line: usize,
    cursor_byte: usize,
    selection: Option<(usize, usize)>,
) -> (usize, usize) {
    if let Some((a, b)) = selection {
        if start_line < end_line {
            line_range_selection(new_content, start_line, end_line)
        } else {
            let new_a = shifted_column_cursor(old_content, new_content, start_line, a);
            let new_b = shifted_column_cursor(old_content, new_content, start_line, b);
            (new_a, new_b)
        }
    } else {
        let cur = shifted_column_cursor(old_content, new_content, start_line, cursor_byte);
        (cur, cur)
    }
}

/// Focused editor key interception (popovers, list Enter/Tab/Backspace, markdown formatting,
/// line movement, timer/autopaste commands).
pub fn handle_pane_input_key(
    s: &mut RustNotesApp,
    is_secondary: bool,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    let was_autopaste_active = s.autopaste.active;
    let handled = handle_pane_input_key_inner(s, is_secondary, ev, tx);
    if handled {
        let is_non_editing_nav = ev.key == Key::Escape
            || (matches!(ev.key, Key::Up | Key::Down) && ev.mods.is_empty());
        let toggled_autopaste = s.autopaste.active != was_autopaste_active;
        if !is_non_editing_nav && !toggled_autopaste {
            s.hide_chrome_for_editing();
        }
    }
    handled
}

fn handle_pane_input_key_inner(
    s: &mut RustNotesApp,
    is_secondary: bool,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    {
        let pane = if is_secondary {
            &mut s.secondary_pane
        } else {
            &mut s.primary_pane
        };
        pane.sync_cursor_tracking();
        // Fast path: plain typing with no slash popover open never intercepts keys.
        if matches!(ev.key, Key::Text(_)) && ev.mods.is_empty() && !pane.slash_menu_open {
            return false;
        }
    }

    let content = s.pane_note_content(is_secondary).to_owned();
    let header = parse_header(&content, &s.settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);

    let (cursor_byte, selection, slash_open, ext_query, var_prefix, popup_idx) = {
        let pane = if is_secondary {
            &mut s.secondary_pane
        } else {
            &mut s.primary_pane
        };
        (
            pane.last_cursor_byte,
            pane.last_selection,
            pane.slash_menu_open,
            pane.ext_menu_query.clone(),
            pane.var_autocomplete_prefix.clone(),
            pane.selected_popup_idx,
        )
    };

    // 1. Slash keyword menu quick keys 1..6 and Esc
    if slash_open {
        if ev.key == Key::Escape {
            let p = if is_secondary {
                &mut s.secondary_pane
            } else {
                &mut s.primary_pane
            };
            p.slash_menu_open = false;
            return true;
        }
        if let Key::Text(t) = &ev.key {
            if let Some(ch) = t.chars().next() {
                if ('1'..='6').contains(&ch) && ev.mods.is_empty() {
                    let idx = (ch as usize) - ('1' as usize);
                    let items = slash_command_items(&s.settings);
                    if let Some(item) = items.get(idx) {
                        s.apply_slash_keyword_in_pane(is_secondary, item.kind, tx);
                        return true;
                    }
                }
            }
        }
    }

    // 2. Extension autocomplete menu keys
    if let Some((trigger_rel, query)) = ext_query {
        let matches = s.extensions.autocomplete(&query);
        if ev.key == Key::Escape {
            let p = if is_secondary {
                &mut s.secondary_pane
            } else {
                &mut s.primary_pane
            };
            p.ext_menu_query = None;
            return true;
        }
        if !matches.is_empty() {
            let cap = matches.len().min(8);
            match ev.key {
                Key::Down if ev.mods.is_empty() => {
                    let p = if is_secondary {
                        &mut s.secondary_pane
                    } else {
                        &mut s.primary_pane
                    };
                    p.selected_popup_idx = (popup_idx + 1) % cap;
                    return true;
                }
                Key::Up if ev.mods.is_empty() => {
                    let p = if is_secondary {
                        &mut s.secondary_pane
                    } else {
                        &mut s.primary_pane
                    };
                    p.selected_popup_idx = (popup_idx + cap - 1) % cap;
                    return true;
                }
                Key::Tab | Key::Enter if ev.mods.is_empty() => {
                    if let Some(cmd) = matches.get(popup_idx.min(matches.len() - 1)) {
                        let name = cmd.name.clone();
                        s.execute_extension_in_pane(is_secondary, trigger_rel, &name, tx);
                        return true;
                    }
                }
                _ => {}
            }
        }
    }

    // 3. Math variable autocomplete menu keys
    if let Some((rel_start, prefix)) = var_prefix {
        if ev.key == Key::Escape {
            let p = if is_secondary {
                &mut s.secondary_pane
            } else {
                &mut s.primary_pane
            };
            p.var_autocomplete_prefix = None;
            return true;
        }
        if matches!(ev.key, Key::Down | Key::Up | Key::Tab | Key::Enter) && ev.mods.is_empty() {
            let cached_eval = {
                let p = if is_secondary {
                    &s.secondary_pane
                } else {
                    &s.primary_pane
                };
                p.cached_parse.as_ref().and_then(|c| c.math_eval.as_ref())
            };
            let owned_eval;
            let math_eval = match cached_eval {
                Some(m) => m,
                None => {
                    let math_ctx = MathContext::from_settings(&s.settings, &s.currency_rates);
                    owned_eval =
                        evaluate_math_note_with_start(&content, header.body_start_line, &math_ctx);
                    &owned_eval
                }
            };
            let matches = autocomplete_variables(&prefix, math_eval);
            if !matches.is_empty() {
                let cap = matches.len().min(6);
                match ev.key {
                    Key::Down => {
                        let p = if is_secondary {
                            &mut s.secondary_pane
                        } else {
                            &mut s.primary_pane
                        };
                        p.selected_popup_idx = (popup_idx + 1) % cap;
                        return true;
                    }
                    Key::Up => {
                        let p = if is_secondary {
                            &mut s.secondary_pane
                        } else {
                            &mut s.primary_pane
                        };
                        p.selected_popup_idx = (popup_idx + cap - 1) % cap;
                        return true;
                    }
                    Key::Tab | Key::Enter => {
                        if let Some((var_name, _)) = matches.get(popup_idx.min(matches.len() - 1)) {
                            s.complete_math_var_in_pane(is_secondary, rel_start, var_name, tx);
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 4. Clean Backspace at the start of a concealed bullet line (`- ` -> plain line)
    if ev.key == Key::Backspace && ev.mods.is_empty() && selection.is_none() && !is_code_note {
        if let Some((next, next_cursor)) =
            strip_bullet_prefix_on_backspace(&content, cursor_byte, is_list_note, &s.settings)
        {
            s.apply_pane_content_edit(is_secondary, next, next_cursor);
            return true;
        }
    }

    // 5. Enter: timer / autopaste / code block indent / list & blockquote continuation
    if ev.key == Key::Enter && ev.mods.is_empty() && selection.is_none() {
        let (line_start, line_end) = line_bounds_at_byte(&content, cursor_byte);
        let current_line = &content[line_start..line_end];

        if !is_code_note {
            let cur_line = line_index_at_byte(&content, cursor_byte);
            let fences = find_code_fence_blocks_detailed(&content);
            if is_line_in_code_fence_body(&fences, cur_line) {
                if let Some((next, next_cursor)) =
                    indent_on_enter_in_code_line(&content, cursor_byte)
                {
                    s.apply_pane_content_edit(is_secondary, next, next_cursor);
                    return true;
                }
                return false;
            }
            if is_line_in_any_code_fence(&fences, cur_line) {
                return false;
            }
            if let Some(cmd) = parse_timer_command(current_line) {
                let (next, next_cursor) = remove_line_at_byte(&content, cursor_byte);
                s.apply_pane_content_edit(is_secondary, next, next_cursor);
                s.start_timer_command(cmd, tx.t());
                return true;
            }
            if let Some(delim) = parse_autopaste_command(current_line) {
                let (next, next_cursor) = remove_line_at_byte(&content, cursor_byte);
                s.apply_pane_content_edit(is_secondary, next, next_cursor);
                s.toggle_autopaste(delim, tx.t());
                return true;
            }
            if cursor_byte == line_end {
                if let Some(next) =
                    handle_enter_in_list(&content, cur_line, is_list_note, &s.settings)
                {
                    let old_newlines = content.bytes().filter(|&b| b == b'\n').count();
                    let new_newlines = next.bytes().filter(|&b| b == b'\n').count();
                    let target_line = if new_newlines > old_newlines {
                        cur_line + 1
                    } else {
                        cur_line
                    };
                    let next_cursor =
                        line_bounds_at_byte(&next, line_start_byte(&next, target_line)).1;
                    s.apply_pane_content_edit(is_secondary, next, next_cursor);
                    return true;
                }
            } else if let Some((next, next_cursor)) =
                split_bullet_line_on_enter(&content, cursor_byte, is_list_note, &s.settings)
            {
                s.apply_pane_content_edit(is_secondary, next, next_cursor);
                return true;
            }
            if let Some((next, next_cursor)) = handle_enter_in_blockquote(&content, cursor_byte) {
                s.apply_pane_content_edit(is_secondary, next, next_cursor);
                return true;
            }
        }
    }

    // 6. Tab / Shift+Tab: indent/outdent single or selected lines
    if ev.key == Key::Tab && !ev.mods.cmd && !ev.mods.alt && !is_code_note {
        let (start_line, end_line) = selected_line_range(&content, cursor_byte, selection);
        let should_renumber = (s.settings.auto_numbered_lists || is_list_note) && {
            let fences = find_code_fence_blocks_detailed(&content);
            (start_line..=end_line).any(|l| !is_line_in_any_code_fence(&fences, l))
        };
        if selection.is_some() {
            let mut next = if ev.mods.shift {
                outdent_lines(&content, start_line, end_line)
            } else {
                indent_lines(&content, start_line, end_line)
            };
            if next != content {
                if should_renumber {
                    next = renumber_lists(&next);
                }
                let new_sel = line_range_selection(&next, start_line, end_line);
                s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
                return true;
            }
        } else {
            let mut next = if ev.mods.shift {
                outdent_line(&content, start_line)
            } else {
                indent_line(&content, start_line)
            };
            if next != content {
                if should_renumber {
                    next = renumber_lists(&next);
                }
                let new_cursor = shifted_column_cursor(&content, &next, start_line, cursor_byte);
                s.apply_pane_content_edit(is_secondary, next, new_cursor);
                return true;
            }
        }
    }

    // 7. Alt+Up / Alt+Down: move single line, selected lines, or fenced code block
    if ev.mods.alt && !ev.mods.cmd && !ev.mods.shift {
        let (start_line, end_line) = selected_line_range(&content, cursor_byte, selection);
        let up = match ev.key {
            Key::Up => Some(true),
            Key::Down => Some(false),
            _ => None,
        };
        if let Some(up) = up {
            let (next, new_start, new_end) = move_lines(&content, start_line, end_line, up);
            if next != content {
                let new_sel = if let Some((a, b)) = selection {
                    if start_line < end_line || new_start < new_end {
                        line_range_selection(&next, new_start, new_end)
                    } else {
                        let new_a = shifted_column_cursor_to_line(
                            &content, start_line, a, &next, new_start,
                        );
                        let new_b = shifted_column_cursor_to_line(
                            &content, start_line, b, &next, new_start,
                        );
                        (new_a, new_b)
                    }
                } else if new_start == new_end {
                    let pos = shifted_column_cursor_to_line(
                        &content,
                        start_line,
                        cursor_byte,
                        &next,
                        new_start,
                    );
                    (pos, pos)
                } else {
                    let pos = line_start_byte(&next, new_start);
                    (pos, pos)
                };
                s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            }
            return true;
        }
    }

    // 8. Cmd+Shift+V raw paste (bypassing smart-paste stripping)
    if ev.is_command('v') && ev.mods.shift && !ev.mods.alt {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if let Ok(raw) = cb.get_text() {
                let pane = if is_secondary {
                    &mut s.secondary_pane
                } else {
                    &mut s.primary_pane
                };
                pane.edit.insert(&raw);
                let updated = pane.edit.text.clone();
                let cur = pane.edit.focus;
                s.apply_pane_content_edit(is_secondary, updated, cur);
                return true;
            }
        }
    }

    // 9. Formatting & list shortcuts (Cmd+B/I/U/E/K/Slash, Cmd+Shift+X/H/K/M)
    if !is_code_note && !ev.mods.alt {
        let sel_pair = selection.unwrap_or((cursor_byte, cursor_byte));
        let (start_line, end_line) = selected_line_range(&content, cursor_byte, selection);
        if ev.is_command('b') && !ev.mods.shift {
            let (next, new_sel) = toggle_wrap_markdown(&content, sel_pair, "**");
            s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            return true;
        }
        if ev.is_command('i') && !ev.mods.shift {
            let (next, new_sel) = toggle_wrap_markdown(&content, sel_pair, "*");
            s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            return true;
        }
        if ev.is_command('u') && !ev.mods.shift {
            let (next, new_sel) = toggle_wrap_markdown(&content, sel_pair, "__");
            s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            return true;
        }
        if ev.is_command('e') && !ev.mods.shift {
            let (next, new_sel) = toggle_wrap_markdown(&content, sel_pair, "`");
            s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            return true;
        }
        if ev.is_command('k') && !ev.mods.shift {
            let (next, new_sel) = insert_markdown_link(&content, sel_pair);
            s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            return true;
        }
        if ev.is_command('/') && !ev.mods.shift {
            let next = toggle_comment_lines(&content, start_line, end_line);
            let new_sel = selection_after_line_edit(
                &content,
                &next,
                start_line,
                end_line,
                cursor_byte,
                selection,
            );
            s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
            return true;
        }
        if ev.mods.shift {
            if ev.is_command('x') {
                let (next, new_sel) = toggle_wrap_markdown(&content, sel_pair, "~~");
                s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
                return true;
            }
            if ev.is_command('h') {
                let next = cycle_heading_lines(&content, start_line, end_line);
                let new_sel = selection_after_line_edit(
                    &content,
                    &next,
                    start_line,
                    end_line,
                    cursor_byte,
                    selection,
                );
                s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
                return true;
            }
            if ev.is_command('k') {
                let next = toggle_check_lines(
                    &content,
                    start_line,
                    end_line,
                    is_list_note,
                    &s.settings,
                );
                let new_sel = selection_after_line_edit(
                    &content,
                    &next,
                    start_line,
                    end_line,
                    cursor_byte,
                    selection,
                );
                s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
                return true;
            }
            if ev.is_command('m') {
                let next = cycle_list_marker(&content, start_line, end_line);
                let new_sel = selection_after_line_edit(
                    &content,
                    &next,
                    start_line,
                    end_line,
                    cursor_byte,
                    selection,
                );
                s.apply_pane_content_edit_with_selection(is_secondary, next, new_sel);
                return true;
            }
        }
    }

    false
}

fn is_line_in_code_fence_body(fences: &[CodeFenceBlock], line_idx: usize) -> bool {
    fences.iter().any(|b| {
        line_idx > b.start_line
            && if b.closed {
                line_idx < b.end_line
            } else {
                line_idx <= b.end_line
            }
    })
}

fn is_line_in_any_code_fence(fences: &[CodeFenceBlock], line_idx: usize) -> bool {
    fences
        .iter()
        .any(|b| line_idx >= b.start_line && line_idx <= b.end_line)
}

fn indent_on_enter_in_code_line(content: &str, cursor_byte: usize) -> Option<(String, usize)> {
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let raw_line = &content[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let indent_len = clean_line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let effective_len = indent_len.min(cursor_byte.saturating_sub(line_start));
    if effective_len == 0 {
        return None;
    }
    let indent = &clean_line[..effective_len];
    let mut out = String::with_capacity(content.len() + 1 + indent.len());
    out.push_str(&content[..cursor_byte]);
    out.push('\n');
    out.push_str(indent);
    out.push_str(&content[cursor_byte..]);
    Some((out, cursor_byte + 1 + indent.len()))
}

fn strip_one_blockquote_level(prefix: &str) -> String {
    let Some(last_gt) = prefix.rfind('>') else {
        return String::new();
    };
    let mut reduced = prefix[..last_gt].to_string();
    if reduced.ends_with('>') {
        reduced.push(' ');
    }
    reduced
}

fn handle_enter_in_blockquote(content: &str, cursor_byte: usize) -> Option<(String, usize)> {
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let raw_line = &content[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let prefix_len = blockquote_prefix_len(clean_line)?;
    let prefix = &clean_line[..prefix_len];
    let body = &clean_line[prefix_len..];

    if body.trim().is_empty() && cursor_byte >= line_start + prefix_len {
        let gt_count = prefix.bytes().filter(|&b| b == b'>').count();
        let replacement = if gt_count > 1 {
            strip_one_blockquote_level(prefix)
        } else {
            String::new()
        };
        let mut out = String::with_capacity(
            content.len().saturating_sub(line_end - line_start) + replacement.len(),
        );
        out.push_str(&content[..line_start]);
        out.push_str(&replacement);
        out.push_str(&content[line_end..]);
        return Some((out, line_start + replacement.len()));
    }

    if cursor_byte < line_start + prefix_len {
        return None;
    }

    let mut cont_prefix = prefix.to_string();
    if !cont_prefix.ends_with(' ') && !cont_prefix.ends_with('\t') {
        cont_prefix.push(' ');
    }
    let mut out = String::with_capacity(content.len() + 1 + cont_prefix.len());
    out.push_str(&content[..cursor_byte]);
    out.push('\n');
    out.push_str(&cont_prefix);
    out.push_str(&content[cursor_byte..]);
    Some((out, cursor_byte + 1 + cont_prefix.len()))
}

/// If the caret sits immediately after a list marker (bullet, checkbox, or numbered) or a
/// blockquote prefix, outdent one level for nested lists, strip one `> ` level for blockquotes,
/// or remove the marker on top-level list items.
pub fn strip_bullet_prefix_on_backspace(
    content: &str,
    cursor_byte: usize,
    is_list_note: bool,
    settings: &Settings,
) -> Option<(String, usize)> {
    let cur_line = line_index_at_byte(content, cursor_byte);
    if is_list_note && cur_line == 0 {
        return None;
    }
    let fences = find_code_fence_blocks_detailed(content);
    if is_line_in_any_code_fence(&fences, cur_line) {
        return None;
    }
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let raw_line = &content[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let parsed = parse_list_lines_with_fences(content, is_list_note, false, settings, &fences);

    if let Some(item) = parsed.get(cur_line) {
        if let Some(marker) = &item.marker {
            let prefix_len = clean_line.len().saturating_sub(item.text.len());
            let indent_len = clean_line
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            if prefix_len > indent_len && cursor_byte == line_start + prefix_len {
                let is_numbered = matches!(marker, LineMarkerKind::Numbered { .. });
                if indent_len > 0 {
                    let mut out = outdent_line(content, cur_line);
                    if is_numbered {
                        out = renumber_lists(&out);
                    }
                    let next_cursor = shifted_column_cursor(content, &out, cur_line, cursor_byte);
                    return Some((out, next_cursor));
                }
                let mut out = String::with_capacity(content.len() - prefix_len);
                out.push_str(&content[..line_start]);
                out.push_str(&content[line_start + prefix_len..]);
                if is_numbered {
                    out = renumber_lists(&out);
                }
                let next_cursor = line_start_byte(&out, cur_line);
                return Some((out, next_cursor));
            }
        }
    }

    if let Some(prefix_len) = blockquote_prefix_len(clean_line) {
        if cursor_byte == line_start + prefix_len {
            let prefix = &clean_line[..prefix_len];
            let replacement = strip_one_blockquote_level(prefix);
            let mut out = String::with_capacity(content.len() - prefix_len + replacement.len());
            out.push_str(&content[..line_start]);
            out.push_str(&replacement);
            out.push_str(&content[line_start + prefix_len..]);
            return Some((out, line_start + replacement.len()));
        }
    }

    None
}

/// Pressing Enter in the middle of a list line (bullet, checkbox, or numbered) splits it into
/// two list items at the same indent and renumbers numbered lists.
pub fn split_bullet_line_on_enter(
    content: &str,
    cursor_byte: usize,
    is_list_note: bool,
    settings: &Settings,
) -> Option<(String, usize)> {
    let cur_line = line_index_at_byte(content, cursor_byte);
    if is_list_note && cur_line == 0 {
        return None;
    }
    let fences = find_code_fence_blocks_detailed(content);
    if is_line_in_any_code_fence(&fences, cur_line) {
        return None;
    }
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let raw_line = &content[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let parsed = parse_list_lines_with_fences(content, is_list_note, false, settings, &fences);
    let item = parsed.get(cur_line)?;
    let marker = item.marker.as_ref()?;
    let prefix_len = clean_line.len().saturating_sub(item.text.len());
    let indent_len = clean_line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    if prefix_len <= indent_len || cursor_byte < line_start + prefix_len {
        return None;
    }
    let indent = &clean_line[..indent_len];
    let raw_marker = &clean_line[indent_len..prefix_len];
    let (next_prefix, is_numbered) = match marker {
        LineMarkerKind::Bullet => (clean_line[..prefix_len].to_string(), false),
        LineMarkerKind::Checkbox { .. } => {
            let cont = if raw_marker.starts_with("- [") {
                format!("{indent}- [ ] ")
            } else if raw_marker.starts_with("[ ]") {
                format!("{indent}[ ] ")
            } else {
                format!("{indent}[] ")
            };
            (cont, false)
        }
        LineMarkerKind::Numbered { number, .. } => (format!("{indent}{}. ", number + 1), true),
    };

    let mut out = String::with_capacity(content.len() + 1 + next_prefix.len());
    out.push_str(&content[..cursor_byte]);
    out.push('\n');
    out.push_str(&next_prefix);
    out.push_str(&content[cursor_byte..]);

    if is_numbered {
        let renumbered = renumber_lists(&out);
        let next_line_start = line_start_byte(&renumbered, cur_line + 1);
        let (_, next_line_end) = line_bounds_at_byte(&renumbered, next_line_start);
        let next_line = &renumbered[next_line_start..next_line_end];
        let next_indent_len = next_line
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let after_indent = &next_line[next_indent_len..];
        let digits = after_indent
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let marker_len = if digits > 0 && after_indent[digits..].starts_with(". ") {
            next_indent_len + digits + 2
        } else {
            next_prefix.len()
        };
        return Some((renumbered, next_line_start + marker_len));
    }

    Some((out, cursor_byte + 1 + next_prefix.len()))
}

pub fn apply_slash_keyword_result(content: &str, kind: KeywordKind, settings: &Settings) -> (String, usize) {
    let next = apply_slash_keyword(content, kind, settings);
    let end_first = next.find('\n').unwrap_or(next.len());
    (next, end_first)
}

pub fn apply_extension_result(
    content: &str,
    cursor_byte: usize,
    trigger_rel_start: usize,
    cmd_type: CommandType,
    payload: &str,
) -> (String, usize) {
    apply_extension_execution(content, cursor_byte, trigger_rel_start, cmd_type, payload)
}

pub fn apply_list_check_trigger(
    content: &str,
    cursor_byte: usize,
    settings: &Settings,
) -> Option<(String, usize)> {
    let header = parse_header(content, settings);
    if header.kind != Some(KeywordKind::List) {
        return None;
    }
    let cur_line = line_index_at_byte(content, cursor_byte);
    let updated = apply_check_trigger_if_typed(content, cur_line, true, settings)?;
    let next_b = line_start_byte(&updated, cur_line);
    Some((updated, next_b))
}

pub fn start_timer_from_cmd(cmd: TimerCommand, state: &mut crate::engine::timer::TimerState) {
    state.execute(cmd, chrono::Local::now());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::checklist::parse_list_lines;
    use crate::ui::theme::ThemeRegistry;

    #[test]
    fn byte_and_char_conversions_handle_multibyte_utf8() {
        let s = "héllo 🌍 world";
        let world_byte = s.find("world").unwrap();
        let ch_idx = byte_to_char_idx(s, world_byte);
        assert_eq!(char_to_byte_idx(s, ch_idx), world_byte);
    }

    #[test]
    fn format_math_pill_does_not_duplicate_unit_or_currency() {
        let currency = MathLineResult {
            line_index: 1,
            value: 42.5,
            formatted: "$42.50".into(),
            unit_or_currency: Some("USD".into()),
            is_variable_assignment: false,
            variable_name: None,
            is_total: false,
        };
        assert_eq!(format_math_pill(&currency), "$42.50 USD");

        let measurement = MathLineResult {
            line_index: 2,
            value: 16.09,
            formatted: "16.09 km".into(),
            unit_or_currency: Some("km".into()),
            is_variable_assignment: false,
            variable_name: None,
            is_total: false,
        };
        assert_eq!(format_math_pill(&measurement), "16.09 km");
    }

    #[test]
    fn bullet_lines_use_round_bullet_blocks_and_conceal_dash_prefix() {
        let settings = Settings::default();
        let themes = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-ed-test-themes"));
        let theme = themes.resolve("Shadow Moss");
        let text = "Lesly\n- I would consider\n- A little power play\n  - Nested bullet";

        let blocks = compute_blocks_for_text(text, false, false, &settings);
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph,
                Block::Bullet(0),
                Block::Bullet(0),
                Block::Bullet(1),
            ]
        );

        let header = parse_header(text, &settings);
        let doc = parse_document(text, header.kind.is_some(), false);
        let list_lines = parse_list_lines(text, false, false, &settings);
        let expanded = HashSet::new();
        let deco = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &[],
            (0, 0),
            &expanded,
            None,
            None,
            &[],
            None,
        );

        assert_eq!(deco.concealed.len(), 3);
        assert_eq!(&text[deco.concealed[0].clone()], "- ");
        assert_eq!(&text[deco.concealed[1].clone()], "- ");
        assert_eq!(&text[deco.concealed[2].clone()], "  - ");
    }

    #[test]
    fn compute_blocks_maps_quotes_fences_and_bullets_without_fenced_bullets() {
        let settings = Settings::default();
        let text = concat!(
            "> Quoted line\n",
            "- Dash bullet\n",
            "* Star bullet\n",
            "  + Plus nested\n",
            "```rs\n",
            "- not a bullet inside code\n",
            "```\n",
            "Plain paragraph"
        );
        let blocks = compute_blocks_for_text(text, false, false, &settings);
        assert_eq!(
            blocks,
            vec![
                Block::Quote,
                Block::Bullet(0),
                Block::Bullet(0),
                Block::Bullet(1),
                Block::Code,
                Block::Code,
                Block::Code,
                Block::Paragraph,
            ]
        );
    }

    #[test]
    fn cursor_aware_live_preview_conceals_away_from_caret_and_reveals_under_caret() {
        let settings = Settings::default();
        let themes = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-ed-test-themes"));
        let theme = themes.resolve("Shadow Moss");
        let fg_superlight = hex_to_color(&theme.type_superlight);
        let text = concat!(
            "# Heading\n",
            "> Quote\n",
            "See **bold** and [Docs](https://example.com)\n",
            "---\n",
            "Visit https://antinote.io/user-manual/guide\n",
            "Tail line"
        );
        let header = parse_header(text, &settings);
        let doc = parse_document(text, false, false);
        let list_lines = parse_list_lines(text, false, false, &settings);
        let links = detect_links_from_doc(text, &doc, false);
        let expanded = HashSet::new();

        // Caret on the final "Tail line" (away from all markdown constructs)
        let tail_pos = text.find("Tail line").unwrap();
        let away = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (tail_pos, tail_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        let concealed_strs: Vec<&str> = away.concealed.iter().map(|r| &text[r.clone()]).collect();
        assert!(concealed_strs.contains(&"# "), "heading prefix concealed: {concealed_strs:?}");
        assert!(concealed_strs.contains(&"> "), "quote prefix concealed: {concealed_strs:?}");
        assert!(concealed_strs.contains(&"**"), "bold delimiters concealed: {concealed_strs:?}");
        assert!(concealed_strs.contains(&"["), "link '[' concealed: {concealed_strs:?}");
        assert!(
            concealed_strs.contains(&"](https://example.com)"),
            "link target concealed: {concealed_strs:?}"
        );
        assert!(
            away.replacements
                .iter()
                .any(|(r, rep)| &text[r.clone()] == "---" && rep.contains('─')),
            "HR replaced with divider away from caret: {:?}",
            away.replacements
        );
        assert!(
            away.replacements.iter().any(|(r, rep)| {
                &text[r.clone()] == "https://antinote.io/user-manual/guide"
                    && rep == "antinote.io/.../guide"
            }),
            "bare URL shortened away from caret: {:?}",
            away.replacements
        );

        // Caret inside "# Heading" reveals `# ` and dims it in fg_superlight
        let h_pos = text.find("Heading").unwrap();
        let on_heading = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (h_pos, h_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        assert!(
            !on_heading.concealed.iter().any(|r| r.start == 0 && &text[r.clone()] == "# "),
            "heading prefix must reveal when caret is on heading line"
        );
        assert!(
            on_heading
                .spans
                .iter()
                .any(|s| s.start == 0 && s.end == 2 && s.color == Some(fg_superlight)),
            "revealed heading prefix must be dimmed in fg_superlight"
        );

        // Caret inside **bold** reveals bold markers
        let bold_pos = text.find("bold").unwrap();
        let on_bold = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (bold_pos, bold_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        let bold_concealed: Vec<&str> =
            on_bold.concealed.iter().map(|r| &text[r.clone()]).collect();
        assert!(!bold_concealed.contains(&"**"), "bold markers must reveal under caret");

        // Caret inside [Docs](https://example.com) reveals link syntax
        let link_pos = text.find("Docs").unwrap();
        let on_link = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (link_pos, link_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        let link_concealed: Vec<&str> =
            on_link.concealed.iter().map(|r| &text[r.clone()]).collect();
        assert!(!link_concealed.contains(&"["), "link '[' must reveal under caret");
        assert!(
            !link_concealed.contains(&"](https://example.com)"),
            "link target must reveal under caret"
        );

        // Caret on "---" reveals raw dashes (no divider replacement)
        let hr_pos = text.find("---").unwrap();
        let on_hr = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (hr_pos, hr_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        assert!(
            !on_hr.replacements.iter().any(|(r, _)| &text[r.clone()] == "---"),
            "HR must reveal raw '---' under caret"
        );

        // Caret inside bare URL reveals full URL (no shortening replacement)
        let url_pos = text.find("antinote.io").unwrap();
        let on_url = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (url_pos, url_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        assert!(
            !on_url
                .replacements
                .iter()
                .any(|(r, _)| &text[r.clone()] == "https://antinote.io/user-manual/guide"),
            "bare URL must reveal full URL under caret"
        );
    }

    #[test]
    fn nested_numbered_lists_render_alpha_and_roman_and_math_stars_stay_plain() {
        let settings = Settings::default();
        let themes = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-ed-test-themes"));
        let theme = themes.resolve("Shadow Moss");
        let text = "1. Top\n  1. Sub\n    1. Leaf\n2 * 3 * 4";
        let header = parse_header(text, &settings);
        let doc = parse_document(text, false, false);
        let list_lines = parse_list_lines(text, false, false, &settings);
        let expanded = HashSet::new();

        // Caret at end of text (away from list markers)
        let deco = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &[],
            (text.len(), text.len()),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        assert!(
            deco.replacements.iter().any(|(_, rep)| rep == "a. "),
            "level-1 numbered item must display 'a. ': {:?}",
            deco.replacements
        );
        assert!(
            deco.replacements.iter().any(|(_, rep)| rep == "i. "),
            "level-2 numbered item must display 'i. ': {:?}",
            deco.replacements
        );

        let math_start = text.find("2 * 3 * 4").unwrap();
        let math_end = text.len();
        assert!(
            !deco.spans.iter().any(|s| (s.start as usize) >= math_start
                && (s.end as usize) <= math_end
                && s.italic),
            "arithmetic '2 * 3 * 4' must produce zero italic spans"
        );
    }

    #[test]
    fn multiline_code_fence_highlights_continuation_line_as_comment() {
        let settings = Settings::default();
        let themes = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-ed-test-themes"));
        let theme = themes.resolve("Shadow Moss");
        let fg_light = hex_to_color(&theme.type_light);
        let text = "```rs\n/* start\nend */\n```";
        let header = parse_header(text, &settings);
        let doc = parse_document(text, false, false);
        let list_lines = parse_list_lines(text, false, false, &settings);
        let expanded = HashSet::new();

        let deco = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &[],
            (0, 0),
            &expanded,
            None,
            None,
            &[],
            None,
        );

        let line2_start = text.find("end */").unwrap();
        let line2_end = line2_start + "end */".len();
        assert!(
            deco.spans.iter().any(|s| (s.start as usize) == line2_start
                && (s.end as usize) == line2_end
                && s.italic
                && s.color == Some(fg_light)),
            "line 2 inside multiline block comment must be styled as Comment (italic + fg_light): {:?}",
            deco.spans
        );
        assert!(
            deco.line_fills.is_empty(),
            "fenced code blocks use Block::Code background and must not add redundant LineFill"
        );
    }

    #[test]
    fn backspace_at_start_of_bullet_line_strips_dash_prefix() {
        let settings = Settings::default();
        let text = "Lesly\n- I would consider";
        let bullet_body_start = text.find("I would").unwrap();
        let (next, cur) =
            strip_bullet_prefix_on_backspace(text, bullet_body_start, false, &settings).unwrap();
        assert_eq!(next, "Lesly\nI would consider");
        assert_eq!(cur, 6);

        // Nested bullet outdents one level instead of stripping all indent + dash at once
        let nested = "Lesly\n  - Nested";
        let nested_start = nested.find("Nested").unwrap();
        let (outdented, out_cur) =
            strip_bullet_prefix_on_backspace(nested, nested_start, false, &settings).unwrap();
        assert_eq!(outdented, "Lesly\n- Nested");
        assert_eq!(out_cur, outdented.find("Nested").unwrap());
    }

    #[test]
    fn enter_mid_bullet_line_preserves_bullet_on_split_line() {
        let settings = Settings::default();
        let text = "  - hello world";
        let split_at = text.find(" world").unwrap();
        let (next, cur) =
            split_bullet_line_on_enter(text, split_at, false, &settings).unwrap();
        assert_eq!(next, "  - hello\n  -  world");
        assert_eq!(cur, next.find(" world").unwrap());
    }

    #[test]
    fn incremental_single_line_edit_matches_full_parse() {
        let settings = Settings::default();
        let rates = BTreeMap::new();
        let note_id = NoteId::new();
        let initial = concat!(
            "math: Budget Scratchpad\n",
            "rate: 100\n",
            "total: rate * 4 =\n",
            "Review **bold** with `code` and https://example.com/a\n",
            "- [ ] Task one with *italic*\n",
            "```rust\n",
            "let x = 42;\n",
            "```\n",
            "Docs at [Spec](https://example.com/spec)\n",
        );

        let mut pane = NotePaneState::new("primary");
        pane.bind_note(&note_id, initial, &settings, &rates);

        let edits = [
            // 1. Plain prose edit on a markdown + link line
            initial.replace("Review **bold**", "Review **bold** now"),
            // 2. Checklist line edit
            initial.replace("Task one with *italic*", "Task one updated with *italic*"),
            // 3. Math expression line edit (falls back to full re-eval / keeps math accurate)
            initial.replace("rate: 100", "rate: 250"),
            // 4. Adding a bare URL on a prose line
            initial.replace("Review **bold**", "Review https://rust-lang.org **bold**"),
            // 5. Editing inside a fenced code block
            initial.replace("let x = 42;", "let x = 99;"),
        ];

        for next_text in edits {
            // Reset to initial cached state before applying each edit
            pane.cached_parse = None;
            pane.edit.text = initial.to_owned();
            pane.ensure_parse_cache(&note_id, &settings, &rates);

            pane.edit.text = next_text.clone();
            pane.update_parse_cache_for_edit(&note_id, initial, &settings, &rates);
            let inc = pane.cached_parse.as_ref().expect("incremental cache").clone();

            let full = compute_note_parse(
                &note_id,
                &next_text,
                hash_text(&next_text),
                settings_parse_fingerprint(&settings, &rates),
                &settings,
                &rates,
            );
            assert_eq!(inc.header.kind, full.header.kind);
            assert_eq!(inc.doc.lines, full.doc.lines);
            assert_eq!(inc.doc.inline_spans, full.doc.inline_spans);
            assert_eq!(inc.doc.fences, full.doc.fences);
            assert_eq!(inc.list_lines, full.list_lines);
            assert_eq!(inc.links.as_ref(), full.links.as_ref());
            assert_eq!(inc.code_line_tokens, full.code_line_tokens);
            assert_eq!(
                inc.math_eval.as_ref().map(|m| &m.line_results),
                full.math_eval.as_ref().map(|m| &m.line_results),
            );
        }
    }

    #[test]
    fn gfm_table_live_preview_decorates_and_reveals_under_caret_without_overlap() {
        let settings = Settings::default();
        let themes = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-ed-test-themes"));
        let theme = themes.resolve("Shadow Moss");
        let text = concat!(
            "Intro line\n",
            "| 項目 | Status | Link |\n",
            "| :--- | :---: | ---: |\n",
            "| **Bold** | `a | b` | [Docs](https://example.com) |\n",
            "| *Ital* | a \\| b | https://rust-lang.org/learn/guide |\n",
            "Tail line"
        );
        let header = parse_header(text, &settings);
        let doc = parse_document(text, false, false);
        let list_lines = parse_list_lines_with_doc(text, false, false, &settings, &doc);
        let links = detect_links_from_doc(text, &doc, false);
        let expanded = HashSet::new();
        let find_bold_range = {
            let s = text.find("Bold").unwrap();
            s..(s + 4)
        };

        let assert_ranges_valid_and_disjoint = |deco: &NoteDecorations| {
            let mut combined: Vec<Range<usize>> = Vec::new();
            for r in &deco.concealed {
                assert!(
                    r.start < r.end
                        && r.end <= text.len()
                        && text.is_char_boundary(r.start)
                        && text.is_char_boundary(r.end),
                    "invalid concealed range {r:?}"
                );
                combined.push(r.clone());
            }
            for (r, _) in &deco.replacements {
                assert!(
                    r.start < r.end
                        && r.end <= text.len()
                        && text.is_char_boundary(r.start)
                        && text.is_char_boundary(r.end),
                    "invalid replacement range {r:?}"
                );
                combined.push(r.clone());
            }
            combined.sort_by_key(|r| (r.start, r.end));
            for w in combined.windows(2) {
                assert!(
                    w[0].end <= w[1].start,
                    "overlapping conceal/replacement ranges: {:?} and {:?}",
                    w[0],
                    w[1]
                );
            }
        };

        // 1. Caret away from table (on "Intro line")
        let away = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (0, 0),
            &expanded,
            None,
            None,
            std::slice::from_ref(&find_bold_range),
            Some(&find_bold_range),
        );
        assert_ranges_valid_and_disjoint(&away);

        // Header + odd row (row index 1) get LineFills
        assert_eq!(
            away.line_fills.len(),
            2,
            "expected header + odd body row line_fills, got {:?}",
            away.line_fills
        );
        // Delimiter replaced by box-drawing hairline
        assert!(
            away.replacements
                .iter()
                .any(|(r, rep)| r == &doc.lines[2].range && rep.chars().all(|c| c == '─')),
            "delimiter row must be replaced with hairline divider: {:?}",
            away.replacements
        );
        // Inner pipes replaced with `│` (and pipe inside inline code `` `a | b` `` NOT replaced!)
        let code_pipe_pos = text.find("`a | b`").unwrap() + 3;
        assert!(
            !away
                .replacements
                .iter()
                .any(|(r, _)| r.start == code_pipe_pos),
            "pipe inside inline code span must not be replaced"
        );
        assert!(
            away.replacements.iter().any(|(_, rep)| rep == " │ "),
            "inner pipes must render as balanced-padded ' │ ', got {:?}",
            away.replacements
        );
        assert!(
            away.line_fills
                .iter()
                .all(|lf| format!("{lf:?}").contains("outset_x: 0.0")),
            "table line fills must align flush with editor width (outset_x == 0.0): {:?}",
            away.line_fills
        );
        // Divider hairline fits full default editor_w (420px / (16 * 0.602) == 43 chars)
        let delim_rep = away
            .replacements
            .iter()
            .find(|(r, _)| r == &doc.lines[2].range)
            .map(|(_, rep)| rep.chars().count())
            .unwrap_or(0);
        assert!(
            (42..=45).contains(&delim_rep),
            "expected full-width divider hairline (~43 chars at 420px), got {delim_rep}"
        );
        // Find highlight preserved inside table cell
        assert_eq!(away.highlights.len(), 1);
        // Links detected inside table cells (markdown link + bare URL)
        assert_eq!(links.len(), 2);

        // 2. Caret on delimiter line reveals raw `| :--- | :---: | ---: |`
        let delim_pos = doc.lines[2].range.start + 2;
        let on_delim = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (delim_pos, delim_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        assert_ranges_valid_and_disjoint(&on_delim);
        assert!(
            !on_delim
                .replacements
                .iter()
                .any(|(r, _)| r == &doc.lines[2].range),
            "delimiter row must reveal raw syntax under caret"
        );

        // 3. Caret on header line reveals raw outer and inner `|` pipes
        let hdr_pos = doc.lines[1].range.start + 4;
        let on_hdr = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (hdr_pos, hdr_pos),
            &expanded,
            None,
            None,
            &[],
            None,
        );
        assert_ranges_valid_and_disjoint(&on_hdr);
        assert!(
            !on_hdr
                .replacements
                .iter()
                .any(|(r, _)| r.start >= doc.lines[1].range.start && r.end <= doc.lines[1].range.end),
            "header pipes must reveal raw '|' under caret"
        );
        assert!(
            !on_hdr
                .concealed
                .iter()
                .any(|r| r.start >= doc.lines[1].range.start && r.end <= doc.lines[1].range.end),
            "header outer pipes must reveal under caret"
        );
    }

    #[test]
    fn incremental_edit_falls_back_cleanly_for_table_edits() {
        let settings = Settings::default();
        let rates = BTreeMap::new();
        let note_id = NoteId::new();
        let initial = concat!(
            "Notes\n",
            "| Key | Val |\n",
            "| --- | --- |\n",
            "| one | 1 |\n",
            "After table\n",
        );

        let mut pane = NotePaneState::new("primary");
        let edits = [
            // Break delimiter row so table dissolves back to Normal
            initial.replace("| --- | --- |", "| --- | foo |"),
            // Edit a table body row
            initial.replace("| one | 1 |", "| **one** | `1` |"),
            // Turn line after table into a new TableRow
            initial.replace("After table", "| two | 2 |"),
            // Change column count of header so table dissolves
            initial.replace("| Key | Val |", "| Key | Val | Extra |"),
        ];

        for next_text in edits {
            pane.cached_parse = None;
            pane.edit.text = initial.to_owned();
            pane.ensure_parse_cache(&note_id, &settings, &rates);

            pane.edit.text = next_text.clone();
            pane.update_parse_cache_for_edit(&note_id, initial, &settings, &rates);
            let inc = pane.cached_parse.as_ref().expect("updated cache").clone();
            let full = compute_note_parse(
                &note_id,
                &next_text,
                hash_text(&next_text),
                settings_parse_fingerprint(&settings, &rates),
                &settings,
                &rates,
            );
            assert_eq!(inc.doc.lines, full.doc.lines);
            assert_eq!(inc.doc.inline_spans, full.doc.inline_spans);
            assert_eq!(inc.list_lines, full.list_lines);
            assert_eq!(inc.links.as_ref(), full.links.as_ref());
        }
    }

    #[test]
    fn split_list_line_on_enter_supports_checkbox_and_numbered_with_renumbering() {
        let settings = Settings::default();

        let cb = "- [ ] hello world";
        let (next, cur) = split_bullet_line_on_enter(cb, 11, false, &settings).unwrap();
        assert_eq!(next, "- [ ] hello\n- [ ]  world");
        assert_eq!(cur, next.find(" world").unwrap());

        let checked_cb = "  - [x] done part";
        let (next, cur) = split_bullet_line_on_enter(checked_cb, 12, false, &settings).unwrap();
        assert_eq!(next, "  - [x] done\n  - [ ]  part");
        assert_eq!(cur, next.find(" part").unwrap());

        let num = "1. hello world\n2. second";
        let (next, cur) = split_bullet_line_on_enter(num, 8, false, &settings).unwrap();
        assert_eq!(next, "1. hello\n2.  world\n3. second");
        assert_eq!(cur, next.find(" world").unwrap());

        let nested_num = "1. top\n  1. hello world\n  2. next";
        let split_at = nested_num.find(" world").unwrap();
        let (next, cur) =
            split_bullet_line_on_enter(nested_num, split_at, false, &settings).unwrap();
        assert_eq!(next, "1. top\n  1. hello\n  2.  world\n  3. next");
        assert_eq!(cur, next.find(" world").unwrap());
    }

    #[test]
    fn enter_in_blockquote_continues_and_exits_single_and_nested() {
        assert_eq!(
            handle_enter_in_blockquote("> quoted", 8),
            Some(("> quoted\n> ".to_string(), 11))
        );
        assert_eq!(
            handle_enter_in_blockquote("> hello world", 7),
            Some(("> hello\n>  world".to_string(), 10))
        );
        assert_eq!(handle_enter_in_blockquote("> ", 2), Some((String::new(), 0)));
        assert_eq!(handle_enter_in_blockquote(">", 1), Some((String::new(), 0)));
        assert_eq!(
            handle_enter_in_blockquote("> a\n> \nAfter", 6),
            Some(("> a\n\nAfter".to_string(), 4))
        );
        assert_eq!(
            handle_enter_in_blockquote("> > nested", 10),
            Some(("> > nested\n> > ".to_string(), 15))
        );
        assert_eq!(
            handle_enter_in_blockquote("> > ", 4),
            Some(("> ".to_string(), 2))
        );
    }

    #[test]
    fn enter_in_fenced_code_preserves_indent_without_list_continuation() {
        let code = "```rust\n    - not a bullet\n```";
        let eol = code.find("\n```").unwrap();
        let (next, cur) = indent_on_enter_in_code_line(code, eol).unwrap();
        assert_eq!(next, "```rust\n    - not a bullet\n    \n```");
        assert_eq!(cur, eol + 5);

        let no_indent = "```rust\n- plain\n```";
        let eol2 = no_indent.find("\n```").unwrap();
        assert_eq!(indent_on_enter_in_code_line(no_indent, eol2), None);
    }

    #[test]
    fn backspace_strips_checkbox_numbered_and_blockquote_prefixes() {
        let settings = Settings::default();

        assert_eq!(
            strip_bullet_prefix_on_backspace("- [ ] item", 6, false, &settings),
            Some(("item".to_string(), 0))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("- [x] item", 6, false, &settings),
            Some(("item".to_string(), 0))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("[ ] item", 4, false, &settings),
            Some(("item".to_string(), 0))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("  - [ ] item", 8, false, &settings),
            Some(("- [ ] item".to_string(), 6))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("1. item", 3, false, &settings),
            Some(("item".to_string(), 0))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("1. A\n  1. B\n2. C", 10, false, &settings),
            Some(("1. A\n2. B\n3. C".to_string(), 8))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("> quote", 2, false, &settings),
            Some(("quote".to_string(), 0))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("> > nested", 4, false, &settings),
            Some(("> nested".to_string(), 2))
        );
        assert_eq!(
            strip_bullet_prefix_on_backspace("```\n- inside\n```", 6, false, &settings),
            None
        );
    }

    #[test]
    fn handle_pane_input_key_editing_ergonomics_end_to_end() {
        use crate::ui::app::{on_key_capture, on_modifiers, poll, view, AppLaunchConfig};
        use rune::{App, AppSpec, Env, Mods};

        let run_key = |initial: &str, cursor: usize, key: Key, shift: bool| -> (String, usize) {
            let dir = std::env::temp_dir().join(format!(
                "rustnotes-ergo-test-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let mut app = RustNotesApp::new(AppLaunchConfig {
                data_dir: dir.clone(),
                custom_data_dir: Some(dir.clone()),
                demo: false,
                debug: false,
                auto_update_check: false,
                exit_after_ms: None,
                ipc_rx: None,
            })
            .unwrap();
            let id = app.ephemeral[0].id.clone();
            app.persist_note_by_id(&id, initial);
            app.sync_panes_to_notes();

            let spec = AppSpec {
                fonts: crate::ui::fonts::APP_FONTS,
                families: crate::ui::fonts::APP_FAMILIES,
                poll: Some(poll),
                ..AppSpec::without_init("RustNotes", (640.0, 480.0), view)
            };
            let mut rt = App::new(spec)
                .with_state(app)
                .on_key_capture(on_key_capture)
                .on_modifiers(on_modifiers)
                .headless_runtime((640.0, 480.0), Env { system_dark: true, scale: 2.0 });
            rt.frame(0.0);
            rt.click(PRIMARY_EDITOR_KEY);
            rt.frame(0.02);
            rt.state.primary_pane.edit.anchor = cursor;
            rt.state.primary_pane.edit.focus = cursor;
            rt.state.primary_pane.sync_cursor_tracking();

            let ev = KeyEvent {
                key,
                mods: Mods {
                    shift,
                    ..Mods::default()
                },
            };
            let mut handled = false;
            rt.update(|s, tx| {
                handled = handle_pane_input_key(s, false, &ev, tx);
            });
            if !handled {
                rt.key(ev);
            }
            rt.frame(0.04);
            let out = (
                rt.state.primary_pane.edit.text.clone(),
                rt.state.primary_pane.edit.focus,
            );
            let _ = std::fs::remove_dir_all(&dir);
            out
        };

        assert_eq!(
            run_key("- a\n- \nNext", 6, Key::Enter, false),
            ("- a\n\nNext".to_string(), 4)
        );
        assert_eq!(
            run_key("- parent\n  - ", 13, Key::Enter, false),
            ("- parent\n- ".to_string(), 11)
        );
        assert_eq!(
            run_key("- [ ] hello world", 11, Key::Enter, false),
            ("- [ ] hello\n- [ ]  world".to_string(), 18)
        );
        assert_eq!(
            run_key("1. hello world", 8, Key::Enter, false),
            ("1. hello\n2.  world".to_string(), 12)
        );
        assert_eq!(
            run_key("> quoted", 8, Key::Enter, false),
            ("> quoted\n> ".to_string(), 11)
        );
        assert_eq!(run_key("> ", 2, Key::Enter, false), (String::new(), 0));
        assert_eq!(
            run_key("1. A\n2. B\n3. C", 7, Key::Tab, false),
            ("1. A\n  1. B\n2. C".to_string(), 9)
        );
        assert_eq!(
            run_key("1. A\n  1. B\n2. C", 9, Key::Tab, true),
            ("1. A\n2. B\n3. C".to_string(), 7)
        );
        assert_eq!(
            run_key("- item", 2, Key::Backspace, false),
            ("item".to_string(), 0)
        );
        assert_eq!(
            run_key("- [ ] item", 6, Key::Backspace, false),
            ("item".to_string(), 0)
        );
        assert_eq!(
            run_key("1. item", 3, Key::Backspace, false),
            ("item".to_string(), 0)
        );
        assert_eq!(
            run_key("> quote", 2, Key::Backspace, false),
            ("quote".to_string(), 0)
        );
        assert_eq!(
            run_key("```rust\n    - not a bullet\n```", 26, Key::Enter, false),
            ("```rust\n    - not a bullet\n    \n```".to_string(), 31)
        );
    }

    #[test]
    fn incremental_parse_handles_numbered_list_and_code_block_body_edits() {
        let settings = Settings::default();
        let rates = BTreeMap::new();
        let fp = settings_parse_fingerprint(&settings, &rates);
        let note_id = NoteId::new();
        let initial = concat!(
            "# Heading\n",
            "1. First item\n",
            "  1. Nested **item**\n",
            "```rust\n",
            "let x = 1;\n",
            "```\n",
            "Tail with [Doc](https://example.com)"
        );
        let mut cached = compute_note_parse(&note_id, initial, hash_text(initial), fp, &settings, &rates);

        // 1. Edit body of nested numbered list item (after prefix) -> incremental fast path
        let edit1 = initial.replace("Nested **item**", "Nested **item** ok");
        assert!(try_update_note_parse_incremental(
            &mut cached,
            &note_id,
            initial,
            &edit1,
            hash_text(&edit1),
            fp,
            &settings,
            &rates
        ));
        let full1 = compute_note_parse(&note_id, &edit1, hash_text(&edit1), fp, &settings, &rates);
        assert_eq!(cached.doc, full1.doc);
        assert_eq!(cached.list_lines, full1.list_lines);
        assert_eq!(cached.links, full1.links);
        assert_eq!(cached.code_line_tokens, full1.code_line_tokens);

        // 2. Edit body inside fenced code block -> incremental fast path
        let edit2 = edit1.replace("let x = 1;", "let x = 42; // updated");
        assert!(try_update_note_parse_incremental(
            &mut cached,
            &note_id,
            &edit1,
            &edit2,
            hash_text(&edit2),
            fp,
            &settings,
            &rates
        ));
        let full2 = compute_note_parse(&note_id, &edit2, hash_text(&edit2), fp, &settings, &rates);
        assert_eq!(cached.doc, full2.doc);
        assert_eq!(cached.list_lines, full2.list_lines);
        assert_eq!(cached.links, full2.links);
        assert_eq!(cached.code_line_tokens, full2.code_line_tokens);
    }

    #[test]
    fn gfm_table_aligns_columns_and_spans_header_width() {
        let settings = Settings::default();
        let themes = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-ed-tbl-align"));
        let theme = themes.resolve("Shadow Moss");
        let text = concat!(
            "# Release Notes\n",
            "| Metric | Value |\n",
            "| --- | ---: |\n",
            "| Latency | 2.1ms |"
        );
        let header = parse_header(text, &settings);
        let doc = parse_document(text, false, false);
        let list_lines = parse_list_lines_with_doc(text, false, false, &settings, &doc);
        let links = detect_links_from_doc(text, &doc, false);
        let expanded = HashSet::new();

        let deco = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &doc,
            &list_lines,
            &links,
            (usize::MAX, usize::MAX),
            &expanded,
            None,
            None,
            &[],
            None,
        );

        let header_pipe = text.find("| Value").unwrap();
        let row_pipe = text.find("| 2.1ms").unwrap();
        let header_rep = deco
            .replacements
            .iter()
            .find(|(r, _)| r.start == header_pipe)
            .map(|(_, s)| s.as_str());
        let row_rep = deco
            .replacements
            .iter()
            .find(|(r, _)| r.start == row_pipe)
            .map(|(_, s)| s.as_str());
        // "Metric" (6) is 1 char shorter than "Latency" (7), so header pipe pads 1 extra space
        // before `│` on top of balanced 2-space horizontal padding around `│`.
        assert_eq!(header_rep, Some("  │ "));
        assert_eq!(row_rep, Some(" │ "));
    }
}
