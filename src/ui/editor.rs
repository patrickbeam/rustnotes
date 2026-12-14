use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use rune::{
    col, el, row, text, text_input, Block, ClipboardContent, Color, Cursor, El, InputPress, Key,
    KeyEvent, LineFill, RichStyle, ScrollSpec, Span, TextEdit, TextHighlight, Tx, MAX_LIST_LEVEL,
};

use crate::domain::{KeywordKind, NoteId, PaperType, Settings};
use crate::engine::aggregate::{
    evaluate_avg_note, evaluate_count_note, evaluate_sum_note, CountResult,
};
use crate::engine::autopaste::parse_autopaste_command;
use crate::engine::checklist::{
    apply_check_trigger_if_typed, cycle_list_marker, handle_enter_in_list, indent_line,
    outdent_line, parse_list_lines, toggle_check_line, LineMarkerKind, ParsedListLine,
};
use crate::engine::clipboard::{cut_current_line, prepare_copy, transform_paste};
use crate::engine::code::{tokenize_line, TokenKind};
use crate::engine::keyword::{apply_slash_keyword, parse_header, slash_command_items, NoteHeader};
use crate::engine::links::{detect_links, link_at_offset, DetectedLink};
use crate::engine::markdown::{
    classify_line, cycle_heading_level, move_lines, parse_inline_markdown, toggle_comment_lines,
    toggle_wrap_markdown, LineKind,
};
use crate::engine::math::{
    autocomplete_variables, evaluate_math_note_with_start, MathContext, MathEvaluation,
    MathLineResult,
};
use crate::engine::timer::{parse_timer_command, TimerCommand};
use crate::extensions::{parse_extension_trigger, CommandType, ExtensionRegistry};
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::{note_text_style, ui_text_style};
use crate::ui::paper::{paper_canvas, paper_line_height};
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
pub struct NotePaneState {
    pub pane_id: &'static str,
    pub editor_key: &'static str,
    pub note_id: Option<NoteId>,
    pub edit: TextEdit,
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

    pub fn dismiss_popovers(&mut self) {
        self.slash_menu_open = false;
        self.ext_menu_query = None;
        self.var_autocomplete_prefix = None;
        self.selected_popup_idx = 0;
    }

    pub fn bind_note(&mut self, id: &NoteId, content: &str, settings: &Settings) {
        let note_changed = self.note_id.as_ref() != Some(id);
        if note_changed {
            self.note_id = Some(id.clone());
            self.expanded_links.clear();
            self.dismiss_popovers();
            self.scroll_offset_y = 0.0;
            self.edit.replace_text(content);
            let placement = self.pending_cursor_placement.take().unwrap_or(CursorPlacement::End);
            apply_cursor_placement(&mut self.edit, placement);
        } else if self.edit.text != content {
            self.edit.replace_text(content);
            if let Some(placement) = self.pending_cursor_placement.take() {
                apply_cursor_placement(&mut self.edit, placement);
            }
        } else if let Some(placement) = self.pending_cursor_placement.take() {
            apply_cursor_placement(&mut self.edit, placement);
        }

        sync_editor_blocks(&mut self.edit, settings);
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

/// Synchronize Rune paragraph `Block` attributes onto `edit` so every bullet list line
/// renders as a crisp round bullet dot (`•`) with a hanging indent matching wrapped lines.
pub fn sync_editor_blocks(edit: &mut TextEdit, settings: &Settings) {
    let header = parse_header(&edit.text, settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
    let blocks = compute_blocks_for_text(&edit.text, is_list_note, is_code_note, settings);
    if edit.blocks() != blocks.as_slice() {
        edit.set_blocks(blocks);
    }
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
    let parsed = parse_list_lines(text, is_list_note, is_code_note, settings);
    let mut blocks = vec![Block::Paragraph; line_count];
    for item in parsed {
        if item.line_index < blocks.len() && item.marker == Some(LineMarkerKind::Bullet) {
            let lvl = item.indent_level.min(MAX_LIST_LEVEL as usize) as u8;
            blocks[item.line_index] = Block::Bullet(lvl);
        }
    }
    blocks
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

/// Compute all visual spans, concealed bullet prefixes (`- ` -> round `Block::Bullet` dot),
/// checkbox glyph replacements, inline math `=` answers, fenced code fills, and Find highlights.
#[allow(clippy::too_many_arguments)]
pub fn build_note_decorations(
    text: &str,
    settings: &Settings,
    theme: &ThemePalette,
    header: &NoteHeader,
    list_lines: &[ParsedListLine],
    links: &[DetectedLink],
    math_eval: Option<&MathEvaluation>,
    sum_line_calcs: Option<&BTreeMap<usize, MathLineResult>>,
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
) -> NoteDecorations {
    let mut deco = NoteDecorations::default();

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
    let fence_fill = hex_to_color(&theme.background_fade);

    let find_bg = hex_to_color_alpha(&theme.accent1_main, 72);
    let active_find_bg = hex_to_color_alpha(&theme.accent5_main, 145);

    let is_code_note = header.kind == Some(KeywordKind::Code);
    let code_lang = header
        .code_language
        .as_deref()
        .unwrap_or(&settings.default_code_language);

    let answer_map: Option<&BTreeMap<usize, MathLineResult>> = if let Some(m) = math_eval {
        Some(&m.line_results)
    } else {
        sum_line_calcs
    };

    let mut in_fence = false;
    let mut fence_lang = String::new();
    let mut fence_start_byte: Option<usize> = None;

    let lines: Vec<&str> = text.split('\n').collect();
    let mut offset = 0usize;

    for (line_idx, raw_line) in lines.iter().enumerate() {
        let line_len = raw_line.len();
        let line_start = offset;
        let line_end = offset + line_len;
        let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let clean_len = clean_line.len();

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
                        Span::new(line_start + colon_pos + 1, line_start + clean_len)
                            .bold()
                            .color(fg_highlight),
                    );
                }
            } else if clean_len > 0 {
                deco.spans.push(
                    Span::new(line_start, line_start + clean_len)
                        .bold()
                        .color(kw_color),
                );
            }
            offset = line_end + 1;
            continue;
        }

        // Whole-note code mode
        if is_code_note {
            push_tokenized_spans(
                &mut deco.spans,
                clean_line,
                line_start,
                code_lang,
                theme,
                fg_main,
                fg_subtle,
                fg_light,
            );
            offset = line_end + 1;
            continue;
        }

        // Fenced code blocks inside normal notes
        let kind = classify_line(clean_line);
        if kind == LineKind::CodeFence {
            if in_fence {
                if let Some(fs) = fence_start_byte.take() {
                    deco.line_fills.push(LineFill::new(fs, line_end).bg(fence_fill));
                }
                in_fence = false;
                fence_lang.clear();
            } else {
                in_fence = true;
                fence_start_byte = Some(line_start);
                fence_lang = clean_line
                    .trim_start()
                    .trim_start_matches('`')
                    .trim()
                    .to_owned();
            }
            if clean_len > 0 {
                deco.spans.push(
                    Span::new(line_start, line_start + clean_len).color(fg_superlight),
                );
            }
            offset = line_end + 1;
            continue;
        }

        if in_fence {
            let lang = if fence_lang.is_empty() {
                code_lang
            } else {
                fence_lang.as_str()
            };
            push_tokenized_spans(
                &mut deco.spans,
                clean_line,
                line_start,
                lang,
                theme,
                fg_main,
                fg_subtle,
                fg_light,
            );
            offset = line_end + 1;
            continue;
        }

        // List markers (bullets -> concealed `- ` with GPU round dot; checkboxes -> `☐`/`☑`)
        let mut is_checked_item = false;
        let mut body_offset_in_line = 0usize;

        if let Some(parsed) = list_lines.get(line_idx) {
            match &parsed.marker {
                Some(LineMarkerKind::Bullet) => {
                    let prefix_len = clean_len.saturating_sub(parsed.text.len());
                    if prefix_len > 0 {
                        // Conceal raw `indent + "- "` so Rune's `Block::Bullet(lvl)` draws the
                        // round circular dot in the hanging-indent gutter.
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
                Some(LineMarkerKind::Numbered { .. }) | None => {}
            }
        }

        // Comment lines
        if kind == LineKind::Comment {
            if clean_len > 0 {
                deco.spans.push(
                    Span::new(line_start, line_start + clean_len)
                        .italic()
                        .color(fg_light),
                );
            }
            offset = line_end + 1;
            continue;
        }

        // Headings + inline markdown on the visible body portion
        let heading_px = match kind {
            LineKind::Heading(1) => Some(base_px * 1.40),
            LineKind::Heading(2) => Some(base_px * 1.22),
            LineKind::Heading(3) => Some(base_px * 1.10),
            _ => None,
        };

        let body_slice = &clean_line[body_offset_in_line..];
        let body_abs_start = line_start + body_offset_in_line;
        if !body_slice.is_empty() {
            let inline_spans = parse_inline_markdown(body_slice);
            let mut pos = 0usize;
            for sp in inline_spans {
                if sp.range.start > pos {
                    // Markdown delimiter syntax (`**`, `*`, `~~`, `__`, `` ` ``, `# `)
                    let mut delim = Span::new(body_abs_start + pos, body_abs_start + sp.range.start)
                        .color(fg_superlight);
                    if let Some(h_px) = heading_px {
                        delim = delim.size(h_px);
                    }
                    deco.spans.push(delim);
                }

                let abs_s = body_abs_start + sp.range.start;
                let abs_e = body_abs_start + sp.range.end;
                let mut span = Span::new(abs_s, abs_e);
                if let Some(h_px) = heading_px {
                    span = span.size(h_px).bold();
                }
                if sp.style.bold {
                    span = span.bold();
                }
                if sp.style.italic {
                    span = span.italic();
                }
                if sp.style.inline_code {
                    span = span.color(fg_subtle_plus).bg(inline_code_bg, 2.0);
                } else if is_checked_item {
                    span = span.color(fg_light);
                } else if heading_px.is_some() {
                    span = span.color(fg_highlight);
                } else {
                    span = span.color(fg_main);
                }
                if sp.style.underline {
                    span = span.underline(fg_main);
                }
                if sp.style.strikethrough || is_checked_item {
                    deco.strikes.push((abs_s, abs_e, Some(fg_light)));
                    span = span.color(fg_light);
                }
                deco.spans.push(span);
                pos = sp.range.end;
            }
            if pos < body_slice.len() {
                let mut tail = Span::new(body_abs_start + pos, line_start + clean_len)
                    .color(fg_superlight);
                if let Some(h_px) = heading_px {
                    tail = tail.size(h_px);
                }
                deco.spans.push(tail);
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

        offset = line_end + 1;
    }

    // Close unclosed fence background
    if let Some(fs) = fence_start_byte {
        if fs < text.len() {
            deco.line_fills.push(LineFill::new(fs, text.len()).bg(fence_fill));
        }
    }

    // Link styling
    for link in links {
        if link.range.start < link.range.end && link.range.end <= text.len() {
            deco.spans.push(
                Span::new(link.range.start, link.range.end)
                    .color(link_color)
                    .underline(link_color),
            );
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
        }
    }

    deco
}

#[allow(clippy::too_many_arguments)]
fn push_tokenized_spans(
    spans: &mut Vec<Span>,
    clean_line: &str,
    line_start: usize,
    lang: &str,
    theme: &ThemePalette,
    fg_main: Color,
    fg_subtle: Color,
    fg_light: Color,
) {
    let tokens = tokenize_line(clean_line, lang);
    for tok in tokens {
        if tok.range.is_empty() {
            continue;
        }
        let (color, italic) = match tok.kind {
            TokenKind::Keyword => (hex_to_color(&theme.accent2_main), false),
            TokenKind::TypeName => (hex_to_color(&theme.accent1_secondary), false),
            TokenKind::StringLit => (hex_to_color(&theme.accent5_main), false),
            TokenKind::Number => (Color::srgb_u8(225, 148, 66), false),
            TokenKind::Function => (hex_to_color(&theme.accent2_main), false),
            TokenKind::Comment => (fg_light, true),
            TokenKind::Operator | TokenKind::Punctuation => (fg_subtle, false),
            TokenKind::Plain => (fg_main, false),
        };
        let mut s = Span::new(line_start + tok.range.start, line_start + tok.range.end).color(color);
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

/// Build the full Rune note pane element (stationery paper, rich `text_input`, inline summary,
/// non-equals math results, and interactive popovers).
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
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
    state: &NotePaneState,
) -> El {
    let header = parse_header(content, settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
    let math_ctx = MathContext::from_settings(settings, currency_rates);

    let math_eval = if header.kind == Some(KeywordKind::Math) {
        Some(evaluate_math_note_with_start(
            content,
            header.body_start_line,
            &math_ctx,
        ))
    } else {
        None
    };

    let sum_eval = if header.kind == Some(KeywordKind::Sum) {
        Some(evaluate_sum_note(content, header.body_start_line, &math_ctx))
    } else {
        None
    };

    let avg_eval = if header.kind == Some(KeywordKind::Average) {
        Some(evaluate_avg_note(content, header.body_start_line, &math_ctx))
    } else {
        None
    };

    let count_eval = if header.kind == Some(KeywordKind::Count) {
        Some(evaluate_count_note(content, header.body_start_line))
    } else {
        None
    };

    let list_lines = parse_list_lines(content, is_list_note, is_code_note, settings);
    let links = detect_links(
        content,
        is_code_note || !settings.detect_and_highlight_links,
    );

    let deco = build_note_decorations(
        content,
        settings,
        theme,
        &header,
        &list_lines,
        &links,
        math_eval.as_ref(),
        sum_eval.as_ref().map(|s| &s.line_calcs),
        find_matches,
        active_find_match,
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
        code_fg: Some(fg_subtle_plus),
        code_bg: inline_code_bg,
        code_block_bg: block_fill,
        link: accent2,
        quote_bar: fg_superlight,
        // Match the round bullet dot color to the primary note text color (user reference image).
        marker: Some(fg_main),
    };

    let checkbox_hits = deco.checkbox_hits.clone();
    let math_hits = deco.math_hits.clone();
    let links_for_press = links.clone();
    let note_id_key = note_id.as_str().to_owned();

    let editor = text_input(&state.edit, text_style)
        .key(state.editor_key)
        .label(if is_secondary {
            "Slotted note editor"
        } else {
            "Note editor"
        })
        .w_full()
        .min_h(260.0)
        .return_inserts_newline(true)
        .color(fg_main)
        .caret(accent1, accent2.alpha(0.28))
        .rich_style(rich_style)
        .spans(deco.spans)
        .strikes(deco.strikes)
        .line_fills(deco.line_fills)
        .text_highlights(deco.highlights)
        .conceal(deco.concealed)
        .replace_ranges(deco.replacements)
        .on_edit(move |s: &mut RustNotesApp| {
            s.active_pane_is_secondary = is_secondary;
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
            // 3. Cmd/Ctrl+Click link glyph to open URL
            if press.mods().cmd {
                if let Some(link) = link_at_offset(&links_for_press, off) {
                    let _ = tx.open_url(&link.full_url);
                    return true;
                }
            }
            false
        })
        .on_input_copy(move |s: &mut RustNotesApp, cut, _tx| {
            handle_pane_copy(s, is_secondary, cut)
        })
        .on_input_paste(move |s: &mut RustNotesApp, content, tx| {
            handle_pane_paste(s, is_secondary, content, tx)
        });

    let mut content_col = col()
        .key(format!("pane-content-{}-{note_id_key}", state.pane_id))
        .w_full()
        .pt(44.0)
        .pb(64.0)
        .pl(34.0)
        .pr(34.0)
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
    if let Some(sum) = &sum_eval {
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
    } else if let Some(avg) = &avg_eval {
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
    } else if let Some(c) = &count_eval {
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

    let scroll = col()
        .key(format!("pane-scroll-{}", state.pane_id))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(content_col);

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
        math_eval.as_ref(),
        extensions,
        state,
    ) {
        root = root.child(pop);
    }

    root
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
    _tx: &mut Tx,
) -> bool {
    let raw = clip.text();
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

/// Focused editor key interception (popovers, list Enter/Tab/Backspace, markdown formatting,
/// line movement, timer/autopaste commands).
pub fn handle_pane_input_key(
    s: &mut RustNotesApp,
    is_secondary: bool,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    let content = s.pane_note_content(is_secondary).to_owned();
    let header = parse_header(&content, &s.settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);

    let pane = if is_secondary {
        &mut s.secondary_pane
    } else {
        &mut s.primary_pane
    };
    pane.sync_cursor_tracking();
    let cursor_byte = pane.last_cursor_byte;
    let selection = pane.last_selection;
    let slash_open = pane.slash_menu_open;
    let ext_query = pane.ext_menu_query.clone();
    let var_prefix = pane.var_autocomplete_prefix.clone();
    let popup_idx = pane.selected_popup_idx;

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
        let math_ctx = MathContext::from_settings(&s.settings, &s.currency_rates);
        let math_eval = evaluate_math_note_with_start(&content, header.body_start_line, &math_ctx);
        let matches = autocomplete_variables(&prefix, &math_eval);
        if ev.key == Key::Escape {
            let p = if is_secondary {
                &mut s.secondary_pane
            } else {
                &mut s.primary_pane
            };
            p.var_autocomplete_prefix = None;
            return true;
        }
        if !matches.is_empty() {
            let cap = matches.len().min(6);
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
                    if let Some((var_name, _)) = matches.get(popup_idx.min(matches.len() - 1)) {
                        s.complete_math_var_in_pane(is_secondary, rel_start, var_name, tx);
                        return true;
                    }
                }
                _ => {}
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

    // 5. Enter: timer / autopaste / list continuation
    if ev.key == Key::Enter && ev.mods.is_empty() && selection.is_none() {
        let (line_start, line_end) = line_bounds_at_byte(&content, cursor_byte);
        let current_line = &content[line_start..line_end];

        if !is_code_note {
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
            let cur_line = line_index_at_byte(&content, cursor_byte);
            if cursor_byte == line_end {
                if let Some(next) =
                    handle_enter_in_list(&content, cur_line, is_list_note, &s.settings)
                {
                    let next_line = cur_line + 1;
                    let next_cursor = line_bounds_at_byte(&next, line_start_byte(&next, next_line)).1;
                    s.apply_pane_content_edit(is_secondary, next, next_cursor);
                    return true;
                }
            } else if let Some((next, next_cursor)) =
                split_bullet_line_on_enter(&content, cursor_byte, is_list_note, &s.settings)
            {
                s.apply_pane_content_edit(is_secondary, next, next_cursor);
                return true;
            }
        }
    }

    // 6. Tab / Shift+Tab: indent/outdent list items
    if ev.key == Key::Tab && !ev.mods.cmd && !ev.mods.alt && !is_code_note {
        let cur_line = line_index_at_byte(&content, cursor_byte);
        let (line_start, _) = line_bounds_at_byte(&content, cursor_byte);
        let next = if ev.mods.shift {
            outdent_line(&content, cur_line)
        } else {
            indent_line(&content, cur_line)
        };
        if next != content {
            let delta = next.len() as isize - content.len() as isize;
            let shifted = (cursor_byte as isize + delta).max(line_start as isize) as usize;
            let new_cursor = shifted.min(next.len());
            s.apply_pane_content_edit(is_secondary, next, new_cursor);
            return true;
        }
    }

    // 7. Alt+Up / Alt+Down: move line or fenced code block
    if ev.mods.alt && !ev.mods.cmd && !ev.mods.shift {
        let cur_line = line_index_at_byte(&content, cursor_byte);
        match ev.key {
            Key::Up => {
                let (next, new_line, _) = move_lines(&content, cur_line, cur_line, true);
                if next != content {
                    let pos = line_start_byte(&next, new_line);
                    s.apply_pane_content_edit(is_secondary, next, pos);
                }
                return true;
            }
            Key::Down => {
                let (next, new_line, _) = move_lines(&content, cur_line, cur_line, false);
                if next != content {
                    let pos = line_start_byte(&next, new_line);
                    s.apply_pane_content_edit(is_secondary, next, pos);
                }
                return true;
            }
            _ => {}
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

    // 9. Formatting & list shortcuts (Cmd+B/I/U/Slash, Cmd+Shift+X/H/K/M)
    if !is_code_note && !ev.mods.alt {
        let sel_pair = selection.unwrap_or((cursor_byte, cursor_byte));
        if ev.is_command('b') && !ev.mods.shift {
            let (next, (_, cur)) = toggle_wrap_markdown(&content, sel_pair, "**");
            s.apply_pane_content_edit(is_secondary, next, cur);
            return true;
        }
        if ev.is_command('i') && !ev.mods.shift {
            let (next, (_, cur)) = toggle_wrap_markdown(&content, sel_pair, "*");
            s.apply_pane_content_edit(is_secondary, next, cur);
            return true;
        }
        if ev.is_command('u') && !ev.mods.shift {
            let (next, (_, cur)) = toggle_wrap_markdown(&content, sel_pair, "__");
            s.apply_pane_content_edit(is_secondary, next, cur);
            return true;
        }
        if ev.is_command('/') && !ev.mods.shift {
            let cur_line = line_index_at_byte(&content, cursor_byte);
            let next = toggle_comment_lines(&content, cur_line, cur_line);
            let pos = line_start_byte(&next, cur_line);
            s.apply_pane_content_edit(is_secondary, next, pos);
            return true;
        }
        if ev.mods.shift {
            if ev.is_command('x') {
                let (next, (_, cur)) = toggle_wrap_markdown(&content, sel_pair, "~~");
                s.apply_pane_content_edit(is_secondary, next, cur);
                return true;
            }
            if ev.is_command('h') {
                let cur_line = line_index_at_byte(&content, cursor_byte);
                let next = cycle_heading_level(&content, cur_line);
                let pos = line_start_byte(&next, cur_line);
                s.apply_pane_content_edit(is_secondary, next, pos);
                return true;
            }
            if ev.is_command('k') {
                let cur_line = line_index_at_byte(&content, cursor_byte);
                let next = toggle_check_line(&content, cur_line, is_list_note, &s.settings);
                let pos = line_start_byte(&next, cur_line);
                s.apply_pane_content_edit(is_secondary, next, pos);
                return true;
            }
            if ev.is_command('m') {
                let cur_line = line_index_at_byte(&content, cursor_byte);
                let next = cycle_list_marker(&content, cur_line, cur_line);
                let pos = line_start_byte(&next, cur_line);
                s.apply_pane_content_edit(is_secondary, next, pos);
                return true;
            }
        }
    }

    false
}

/// If the caret sits immediately after a concealed bullet marker (`indent + "- "`), outdent one
/// level for nested bullets (`"  - item"` -> `"- item"`) or strip `"- "` on top-level bullets.
pub fn strip_bullet_prefix_on_backspace(
    content: &str,
    cursor_byte: usize,
    is_list_note: bool,
    settings: &Settings,
) -> Option<(String, usize)> {
    let cur_line = line_index_at_byte(content, cursor_byte);
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let raw_line = &content[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let parsed = parse_list_lines(content, is_list_note, false, settings);
    let item = parsed.get(cur_line)?;
    if item.marker != Some(LineMarkerKind::Bullet) {
        return None;
    }
    let prefix_len = clean_line.len().saturating_sub(item.text.len());
    if prefix_len == 0 || cursor_byte != line_start + prefix_len {
        return None;
    }
    let indent_len = clean_line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    if indent_len > 0 {
        let out = outdent_line(content, cur_line);
        let removed = content.len().saturating_sub(out.len());
        return Some((out, cursor_byte.saturating_sub(removed)));
    }
    let mut out = String::with_capacity(content.len() - prefix_len);
    out.push_str(&content[..line_start]);
    out.push_str(&content[line_start + prefix_len..]);
    Some((out, line_start))
}

/// Pressing Enter in the middle of a bullet line splits it into two bullet lines at the same indent.
pub fn split_bullet_line_on_enter(
    content: &str,
    cursor_byte: usize,
    is_list_note: bool,
    settings: &Settings,
) -> Option<(String, usize)> {
    let cur_line = line_index_at_byte(content, cursor_byte);
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let raw_line = &content[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let parsed = parse_list_lines(content, is_list_note, false, settings);
    let item = parsed.get(cur_line)?;
    if item.marker != Some(LineMarkerKind::Bullet) {
        return None;
    }
    let prefix_len = clean_line.len().saturating_sub(item.text.len());
    if prefix_len == 0 || cursor_byte < line_start + prefix_len {
        return None;
    }
    let prefix = &clean_line[..prefix_len];
    let mut out = String::with_capacity(content.len() + 1 + prefix.len());
    out.push_str(&content[..cursor_byte]);
    out.push('\n');
    out.push_str(prefix);
    out.push_str(&content[cursor_byte..]);
    Some((out, cursor_byte + 1 + prefix.len()))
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
        let list_lines = parse_list_lines(text, false, false, &settings);
        let deco = build_note_decorations(
            text,
            &settings,
            theme,
            &header,
            &list_lines,
            &[],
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
}
