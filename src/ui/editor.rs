use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use eframe::egui::{
    self,
    text::{CCursor, CCursorRange, LayoutJob},
    Color32, CornerRadius, Event, FontId, Frame, Key, Margin, Order, Pos2, Rect,
    RichText, Sense, Stroke, TextFormat, Vec2,
};

use crate::domain::{KeywordKind, NoteId, PaperType, Settings};
use crate::engine::aggregate::{evaluate_avg_note, evaluate_count_note, evaluate_sum_note, CountResult};
use crate::engine::autopaste::parse_autopaste_command;
use crate::engine::checklist::{
    apply_check_trigger_if_typed, cycle_list_marker, handle_enter_in_list, indent_line,
    outdent_line, parse_list_lines, toggle_check_line, LineMarkerKind,
};
use crate::engine::clipboard::{cut_current_line, prepare_copy, transform_paste};
use crate::engine::code::{tokenize_line, TokenKind};
use crate::engine::keyword::{apply_slash_keyword, parse_header, slash_command_items};
use crate::engine::links::{detect_links, link_at_offset, DetectedLink};
use crate::engine::markdown::{
    classify_line, cycle_heading_level, move_lines, parse_inline_markdown, toggle_comment_lines,
    toggle_wrap_markdown, LineKind,
};
use crate::engine::math::{
    autocomplete_variables, evaluate_math_note_with_start, MathContext, MathLineResult,
};
use crate::engine::timer::{parse_timer_command, TimerCommand};
use crate::extensions::{parse_extension_trigger, CommandType, ExtensionRegistry};
use crate::ui::fonts::note_font_id;
use crate::ui::paper::{paint_paper_background, paper_line_height};
use crate::ui::pointer_pressed_outside;
use crate::ui::theme::{hex_to_color32, hex_to_color32_alpha, ThemePalette};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorPopover {
    Slash,
    Extension {
        trigger_rel: usize,
        query: String,
    },
    MathVar {
        var_rel_start: usize,
        prefix: String,
    },
}

#[derive(Clone, Debug)]
pub struct NotePaneState {
    pub pane_id: &'static str,
    pub note_id: Option<NoteId>,
    pub scroll_offset_y: f32,
    pub expanded_links: HashSet<String>,
    pub last_cursor_byte: usize,
    pub last_selection: Option<(usize, usize)>,
    pub pending_cursor_placement: Option<CursorPlacement>,
    pub active_popover: Option<EditorPopover>,
    pub dismissed_popover: Option<EditorPopover>,
    pub selected_popup_idx: usize,
    pub request_focus: bool,
    pub summary_info: PaneSummaryInfo,
}

impl NotePaneState {
    pub fn new(pane_id: &'static str) -> Self {
        Self {
            pane_id,
            note_id: None,
            scroll_offset_y: 0.0,
            expanded_links: HashSet::new(),
            last_cursor_byte: 0,
            last_selection: None,
            pending_cursor_placement: None,
            active_popover: None,
            dismissed_popover: None,
            selected_popup_idx: 0,
            request_focus: false,
            summary_info: PaneSummaryInfo::None,
        }
    }

    pub fn bind_note(&mut self, id: &NoteId) {
        if self.note_id.as_ref() != Some(id) {
            self.note_id = Some(id.clone());
            self.expanded_links.clear();
            self.active_popover = None;
            self.dismissed_popover = None;
            self.selected_popup_idx = 0;
            self.scroll_offset_y = 0.0;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NotePaneOutput {
    pub content_changed: bool,
    pub copy_and_toast: Option<(String, String)>,
    pub open_url: Option<String>,
    pub timer_command: Option<TimerCommand>,
    pub autopaste_toggle: Option<String>,
    pub open_find_bar: bool,
    pub focused: bool,
    pub toast: Option<String>,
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

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn line_index_at_byte(content: &str, byte_idx: usize) -> usize {
    let clamped = clamp_char_boundary(content, byte_idx);
    content[..clamped].bytes().filter(|&b| b == b'\n').count()
}

fn line_bounds_at_byte(content: &str, byte_idx: usize) -> (usize, usize) {
    let clamped = clamp_char_boundary(content, byte_idx);
    let start = content[..clamped].rfind('\n').map_or(0, |i| i + 1);
    let end = content[clamped..]
        .find('\n')
        .map_or(content.len(), |rel| clamped + rel);
    (start, end)
}

fn line_start_byte(content: &str, line_idx: usize) -> usize {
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

fn line_start_char_indices(content: &str) -> Vec<usize> {
    let mut out = vec![0usize];
    let mut char_pos = 0usize;
    for ch in content.chars() {
        char_pos += 1;
        if ch == '\n' {
            out.push(char_pos);
        }
    }
    out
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

fn format_math_pill(res: &MathLineResult) -> String {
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

fn editor_text_format(size: f32, bold: bool, italic: bool, color: Color32) -> TextFormat {
    TextFormat::simple(note_font_id(size, bold, italic), color)
}

#[allow(clippy::too_many_arguments)]
fn build_note_layout_job(
    text: &str,
    wrap_width: f32,
    settings: &Settings,
    theme: &ThemePalette,
    header: &crate::engine::keyword::NoteHeader,
    links: &[DetectedLink],
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width.max(60.0);

    let base_px = settings.effective_font_px();
    let fg_main = hex_to_color32(&theme.type_main);
    let fg_subtle = hex_to_color32(&theme.type_subtle);
    let fg_subtle_plus = hex_to_color32(&theme.type_subtle_plus);
    let fg_light = hex_to_color32(&theme.type_light);
    let fg_superlight = hex_to_color32(&theme.type_superlight);
    let link_color = hex_to_color32(&theme.accent2_main);
    let inline_code_bg = hex_to_color32_alpha(&theme.background_fade, 225);
    let find_bg = hex_to_color32_alpha(&theme.accent2_main, 70);
    let active_find_bg = hex_to_color32_alpha(&theme.accent4_main, 140);

    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
    let code_lang = header
        .code_language
        .as_deref()
        .unwrap_or(&settings.default_code_language);
    let list_lines = parse_list_lines(text, is_list_note, is_code_note, settings);

    let mut in_fence = false;
    let mut fence_lang = code_lang.to_owned();
    let mut offset = 0usize;

    let raw_lines: Vec<&str> = text.split('\n').collect();
    let line_count = raw_lines.len();

    for (line_idx, raw_line) in raw_lines.into_iter().enumerate() {
        let line_start = offset;
        let line_len = raw_line.len();
        let line_end = line_start + line_len;
        let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        // Compute per-byte format segments for this line while keeping 1:1 exact bytes.
        let mut segments: Vec<(Range<usize>, TextFormat)> = Vec::new();

        if line_idx == 0 && header.kind.is_some() {
            let kind = header.kind.unwrap();
            let kw_color = theme.accent_for_keyword(kind);
            if let Some(colon_pos) = raw_line.find(':') {
                let kw_fmt = editor_text_format(base_px, false, false, kw_color);
                segments.push((line_start..(line_start + colon_pos), kw_fmt));

                let colon_fmt = editor_text_format(base_px, false, false, fg_subtle);
                segments.push(((line_start + colon_pos)..(line_start + colon_pos + 1), colon_fmt));

                let title_fmt = editor_text_format(base_px, false, false, fg_main);
                segments.push(((line_start + colon_pos + 1)..line_end, title_fmt));
            } else {
                let kw_fmt = editor_text_format(base_px, false, false, kw_color);
                segments.push((line_start..line_end, kw_fmt));
            }
        } else if is_code_note {
            push_tokenized_segments(
                &mut segments,
                clean_line,
                line_start,
                line_len,
                code_lang,
                base_px,
                theme,
                fg_main,
                fg_subtle,
                fg_light,
            );
        } else {
            let kind = classify_line(clean_line);
            if kind == LineKind::CodeFence {
                if !in_fence {
                    let info = clean_line.trim().trim_start_matches('`').trim();
                    fence_lang = if info.is_empty() {
                        "sh".to_owned()
                    } else {
                        info.to_owned()
                    };
                }
                in_fence = !in_fence;
                segments.push((
                    line_start..line_end,
                    editor_text_format(base_px, false, false, fg_superlight),
                ));
            } else if in_fence {
                push_tokenized_segments(
                    &mut segments,
                    clean_line,
                    line_start,
                    line_len,
                    &fence_lang,
                    base_px,
                    theme,
                    fg_main,
                    fg_subtle,
                    fg_light,
                );
            } else if kind == LineKind::Comment {
                let fmt = editor_text_format(base_px, false, true, fg_light);
                segments.push((line_start..line_end, fmt));
            } else {
                let is_checked_item = list_lines.get(line_idx).is_some_and(|l| {
                    matches!(l.marker, Some(LineMarkerKind::Checkbox { checked: true }))
                });
                let heading_scale = match kind {
                    LineKind::Heading(1) => 1.06,
                    LineKind::Heading(2) => 1.03,
                    LineKind::Heading(3) => 1.01,
                    _ => 1.0,
                };
                let font_px = base_px * heading_scale;
                let spans = parse_inline_markdown(clean_line);

                let mut pos = 0usize;
                for span in spans {
                    // Any delimiter bytes skipped before this span stay 1:1, dimmed.
                    if span.range.start > pos {
                        let delim_color = if matches!(kind, LineKind::Heading(_)) {
                            hex_to_color32(&theme.type_highlight)
                        } else {
                            fg_superlight
                        };
                        let delim_fmt = editor_text_format(
                            font_px,
                            matches!(kind, LineKind::Heading(_)),
                            false,
                            delim_color,
                        );
                        segments.push(((line_start + pos)..(line_start + span.range.start), delim_fmt));
                    }

                    let mut fmt = if span.style.inline_code {
                        let mut f = editor_text_format(
                            base_px,
                            span.style.bold,
                            span.style.italic,
                            fg_subtle_plus,
                        );
                        f.background = inline_code_bg;
                        f
                    } else {
                        let is_bold = span.style.bold || matches!(kind, LineKind::Heading(_));
                        let color = if is_checked_item {
                            fg_light
                        } else if matches!(kind, LineKind::Heading(_)) {
                            hex_to_color32(&theme.type_highlight)
                        } else if is_bold {
                            fg_main
                        } else {
                            fg_main
                        };
                        editor_text_format(font_px, is_bold, span.style.italic, color)
                    };
                    if span.style.underline {
                        fmt.underline = Stroke::new(1.0_f32, fg_main);
                    }
                    if span.style.strikethrough || is_checked_item {
                        fmt.strikethrough = Stroke::new(1.0_f32, fg_light);
                        fmt.color = fg_light;
                    }
                    segments.push(((line_start + span.range.start)..(line_start + span.range.end), fmt));
                    pos = span.range.end;
                }
                if pos < line_len {
                    let tail_fmt = editor_text_format(font_px, false, false, fg_superlight);
                    segments.push(((line_start + pos)..line_end, tail_fmt));
                }
            }
        }

        if segments.is_empty() && line_len > 0 {
            segments.push((
                line_start..line_end,
                editor_text_format(base_px, false, false, fg_main),
            ));
        }

        // Overlay link styling and Find match highlights by splitting segment boundaries cleanly.
        let line_links: Vec<&DetectedLink> = links
            .iter()
            .filter(|l| l.range.start < line_end && l.range.end > line_start)
            .collect();
        let line_finds: Vec<(&Range<usize>, bool)> = find_matches
            .iter()
            .filter(|r| r.start < line_end && r.end > line_start)
            .map(|r| (r, active_find_match.is_some_and(|a| a == r)))
            .collect();

        for (seg_range, base_fmt) in segments {
            if seg_range.is_empty() {
                continue;
            }
            if line_links.is_empty() && line_finds.is_empty() {
                job.append(&text[seg_range], 0.0, base_fmt);
                continue;
            }

            let mut cuts = vec![seg_range.start, seg_range.end];
            for link in &line_links {
                if link.range.start > seg_range.start && link.range.start < seg_range.end {
                    cuts.push(link.range.start);
                }
                if link.range.end > seg_range.start && link.range.end < seg_range.end {
                    cuts.push(link.range.end);
                }
            }
            for (fr, _) in &line_finds {
                if fr.start > seg_range.start && fr.start < seg_range.end {
                    cuts.push(fr.start);
                }
                if fr.end > seg_range.start && fr.end < seg_range.end {
                    cuts.push(fr.end);
                }
            }
            cuts.sort_unstable();
            cuts.dedup();

            for win in cuts.windows(2) {
                let s = win[0];
                let e = win[1];
                if s >= e {
                    continue;
                }
                let mut fmt = base_fmt.clone();
                if line_links
                    .iter()
                    .any(|l| s >= l.range.start && e <= l.range.end)
                {
                    fmt.color = link_color;
                    fmt.underline = Stroke::new(1.0_f32, link_color);
                }
                if let Some(&(_, is_active)) = line_finds
                    .iter()
                    .find(|(fr, _)| s >= fr.start && e <= fr.end)
                {
                    fmt.background = if is_active { active_find_bg } else { find_bg };
                }
                job.append(&text[s..e], 0.0, fmt);
            }
        }

        if line_idx + 1 < line_count {
            job.append("\n", 0.0, editor_text_format(base_px, false, false, fg_main));
        }

        offset = line_end + 1;
    }

    job
}

#[allow(clippy::too_many_arguments)]
fn push_tokenized_segments(
    segments: &mut Vec<(Range<usize>, TextFormat)>,
    clean_line: &str,
    line_start: usize,
    line_len: usize,
    lang: &str,
    base_px: f32,
    theme: &ThemePalette,
    fg_main: Color32,
    fg_subtle: Color32,
    fg_light: Color32,
) {
    let tokens = tokenize_line(clean_line, lang);
    let mut covered = 0usize;
    for tok in tokens {
        if tok.range.start > covered {
            segments.push((
                (line_start + covered)..(line_start + tok.range.start),
                editor_text_format(base_px, false, false, fg_main),
            ));
        }
        let (color, italics) = match tok.kind {
            TokenKind::Keyword => (hex_to_color32(&theme.accent2_main), false),
            TokenKind::TypeName => (hex_to_color32(&theme.accent1_secondary), false),
            TokenKind::StringLit => (hex_to_color32(&theme.accent5_main), false),
            TokenKind::Number => (Color32::from_rgb(225, 148, 66), false),
            TokenKind::Function => (hex_to_color32(&theme.accent2_main), false),
            TokenKind::Comment => (fg_light, true),
            TokenKind::Operator | TokenKind::Punctuation => (fg_subtle, false),
            TokenKind::Plain => (fg_main, false),
        };
        let fmt = editor_text_format(base_px, false, italics, color);
        segments.push(((line_start + tok.range.start)..(line_start + tok.range.end), fmt));
        covered = tok.range.end;
    }
    if covered < line_len {
        segments.push((
            (line_start + covered)..(line_start + line_len),
            editor_text_format(base_px, false, false, fg_main),
        ));
    }
}

fn fenced_code_block_line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut open_start: Option<usize> = None;
    let lines: Vec<&str> = text.split('\n').collect();
    for (idx, raw) in lines.iter().enumerate() {
        let clean = raw.strip_suffix('\r').unwrap_or(raw);
        if classify_line(clean) == LineKind::CodeFence {
            if let Some(start) = open_start.take() {
                ranges.push((start, idx));
            } else {
                open_start = Some(idx);
            }
        }
    }
    if let Some(start) = open_start {
        if !lines.is_empty() {
            ranges.push((start, lines.len() - 1));
        }
    }
    ranges
}

#[allow(clippy::too_many_arguments)]
pub fn render_note_pane(
    ui: &mut egui::Ui,
    note_id: &NoteId,
    content: &mut String,
    paper_type: PaperType,
    settings: &Settings,
    theme: &ThemePalette,
    currency_rates: &BTreeMap<String, f64>,
    extensions: &ExtensionRegistry,
    find_matches: &[Range<usize>],
    active_find_match: Option<&Range<usize>>,
    find_bar_open: bool,
    state: &mut NotePaneState,
) -> NotePaneOutput {
    state.bind_note(note_id);
    let mut out = NotePaneOutput::default();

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

    state.summary_info = if let Some(s) = &sum_eval {
        PaneSummaryInfo::Sum(s.formatted_total.clone())
    } else if let Some(a) = &avg_eval {
        PaneSummaryInfo::Avg {
            formatted: a.formatted_average.clone(),
            count: a.count,
        }
    } else if let Some(c) = &count_eval {
        PaneSummaryInfo::Count(c.clone())
    } else {
        PaneSummaryInfo::None
    };

    let list_lines = parse_list_lines(content, is_list_note, is_code_note, settings);
    let has_checkboxes = list_lines
        .iter()
        .any(|l| matches!(l.marker, Some(LineMarkerKind::Checkbox { .. })));

    let links = detect_links(
        content,
        is_code_note || !settings.detect_and_highlight_links,
    );

    let editor_id = ui.make_persistent_id(("rustnotes_editor", state.pane_id));
    let is_editor_focused = ui.memory(|m| m.has_focus(editor_id));

    // Pre-TextEdit keyboard & clipboard interception when this editor is focused.
    if is_editor_focused {
        handle_focused_shortcuts(
            ui,
            content,
            settings,
            &header,
            math_eval.as_ref(),
            extensions,
            &links,
            state,
            &mut out,
        );
    }

    // Recompute header/math/list if shortcuts mutated content
    let header = parse_header(content, settings);
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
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
    let list_lines = parse_list_lines(content, is_list_note, is_code_note, settings);
    let links = detect_links(
        content,
        is_code_note || !settings.detect_and_highlight_links,
    );

    let bg_alpha = if settings.translucent_mode {
        (settings.translucency_opacity.clamp(0.25, 1.0) * 255.0) as u8
    } else {
        255
    };
    let bg_color = hex_to_color32_alpha(&theme.background, bg_alpha);

    let pane_rect = ui.available_rect_before_wrap();
    ui.painter()
        .rect_filled(pane_rect, CornerRadius::ZERO, bg_color);

    let font_px = settings.effective_font_px();
    let line_height = paper_line_height(font_px);
    paint_paper_background(
        ui.painter(),
        pane_rect,
        paper_type,
        settings.paper_opacity,
        theme,
        line_height,
        state.scroll_offset_y,
    );

    let left_pad = if has_checkboxes { 46.0 } else { 36.0 };
    let right_pad = 36.0;

    let mut galley_snapshot: Option<(std::sync::Arc<egui::Galley>, Pos2)> = None;
    let mut editor_rect = pane_rect;
    let mut fence_bg_slots: Vec<(usize, usize, egui::layers::ShapeIdx)> = Vec::new();
    let fence_ranges = if is_code_note {
        Vec::new()
    } else {
        fenced_code_block_line_ranges(content)
    };

    let scroll_out = egui::ScrollArea::vertical()
        .id_salt(("note_scroll", state.pane_id))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: left_pad as i8,
                    right: right_pad as i8,
                    top: 44,
                    bottom: 56,
                })
                .show(ui, |ui| {
                    // Reserve background shape slots behind TextEdit for full-width fenced code blocks
                    for &(start_l, end_l) in &fence_ranges {
                        let slot = ui.painter().add(egui::Shape::Noop);
                        fence_bg_slots.push((start_l, end_l, slot));
                    }

                    let avail_w = ui.available_width().max(80.0);
                    let settings_ref = settings;
                    let theme_ref = theme;
                    let header_ref = &header;
                    let links_ref = &links;
                    let mut layouter = |ui: &egui::Ui, string: &str, wrap_width: f32| {
                        let job = build_note_layout_job(
                            string,
                            wrap_width,
                            settings_ref,
                            theme_ref,
                            header_ref,
                            links_ref,
                            find_matches,
                            active_find_match,
                        );
                        ui.fonts(|f| f.layout_job(job))
                    };

                    let mut output = egui::TextEdit::multiline(content)
                        .id(editor_id)
                        .font(FontId::monospace(font_px))
                        .frame(false)
                        .desired_width(avail_w)
                        .desired_rows(1)
                        .lock_focus(true)
                        .layouter(&mut layouter)
                        .show(ui);

                    // Fill reserved background rectangles for fenced code blocks using exact galley coords
                    if !fence_bg_slots.is_empty() {
                        let line_starts = line_start_char_indices(content);
                        let block_fill = hex_to_color32(&theme.background_fade);
                        for (start_l, end_l, shape_idx) in fence_bg_slots.drain(..) {
                            if let (Some(&c_start), Some(&c_end)) =
                                (line_starts.get(start_l), line_starts.get(end_l))
                            {
                                let r_top = output
                                    .galley
                                    .pos_from_cursor(&output.galley.from_ccursor(CCursor::new(c_start)));
                                let r_bot = output
                                    .galley
                                    .pos_from_cursor(&output.galley.from_ccursor(CCursor::new(c_end)));
                                let bg_rect = Rect::from_min_max(
                                    Pos2::new(
                                        output.galley_pos.x - 6.0,
                                        output.galley_pos.y + r_top.min.y - 2.0,
                                    ),
                                    Pos2::new(
                                        (output.galley_pos.x + avail_w + 6.0).max(output.galley_pos.x + 120.0),
                                        output.galley_pos.y + r_bot.max.y + 4.0,
                                    ),
                                );
                                ui.painter().set(
                                    shape_idx,
                                    egui::Shape::rect_filled(
                                        bg_rect,
                                        CornerRadius::same(2),
                                        block_fill,
                                    ),
                                );
                            }
                        }
                    }

                    if state.request_focus {
                        output.response.request_focus();
                        state.request_focus = false;
                    }

                    if let Some(placement) = state.pending_cursor_placement.take() {
                        let target_char = match placement {
                            CursorPlacement::Start => 0,
                            CursorPlacement::End => content.chars().count(),
                            CursorPlacement::Byte(b) => byte_to_char_idx(content, b),
                        };
                        output
                            .state
                            .cursor
                            .set_char_range(Some(CCursorRange::one(CCursor::new(target_char))));
                        output.state.store(ui.ctx(), output.response.id);
                    }

                    if let Some(range) = output.cursor_range {
                        let primary_b = char_to_byte_idx(content, range.primary.ccursor.index);
                        let secondary_b = char_to_byte_idx(content, range.secondary.ccursor.index);
                        state.last_cursor_byte = primary_b;
                        if primary_b != secondary_b {
                            state.last_selection =
                                Some((primary_b.min(secondary_b), primary_b.max(secondary_b)));
                        } else {
                            state.last_selection = None;
                        }
                    }

                    if output.response.changed() {
                        out.content_changed = true;
                        // Check `/x` trigger in list mode
                        if is_list_note {
                            let cur_line = line_index_at_byte(content, state.last_cursor_byte);
                            if let Some(updated) =
                                apply_check_trigger_if_typed(content, cur_line, true, settings)
                            {
                                *content = updated;
                                let next_b = line_start_byte(content, cur_line);
                                state.pending_cursor_placement =
                                    Some(CursorPlacement::Byte(next_b));
                            }
                        }
                    }

                    out.focused = output.response.has_focus();
                    editor_rect = output.response.rect;
                    galley_snapshot = Some((output.galley.clone(), output.galley_pos));

                    // Inline Sum / Average / Count summary block directly below the note body (matches Antinote)
                    let summary_fg = hex_to_color32(&theme.type_subtle_plus);
                    match &state.summary_info {
                        PaneSummaryInfo::Sum(total) => {
                            ui.add_space(16.0);
                            let line = format!("Total: {total}");
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&line)
                                            .font(FontId::monospace(font_px))
                                            .color(summary_fg),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_text("Click to copy total");
                            if resp.clicked() {
                                out.copy_and_toast = Some((total.clone(), format!("Copied {total}")));
                            }
                        }
                        PaneSummaryInfo::Avg { formatted, count } => {
                            ui.add_space(16.0);
                            let line = format!("Average: {formatted} ({count} items)");
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(&line)
                                            .font(FontId::monospace(font_px))
                                            .color(summary_fg),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_text("Click to copy average");
                            if resp.clicked() {
                                out.copy_and_toast =
                                    Some((formatted.clone(), format!("Copied {formatted}")));
                            }
                        }
                        PaneSummaryInfo::Count(c) => {
                            ui.add_space(16.0);
                            let lines = [
                                format!("Items: {}", c.items),
                                format!("Words: {}", c.words),
                                format!("Characters: {}", c.characters),
                                format!("Lines: {}", c.lines),
                                format!("Flesch Reading Ease Score: {:.2}", c.reading_ease),
                                format!("Flesch-Kincaid Grade Level: {:.2}", c.grade_level),
                            ];
                            let full_copy = lines.join("\n");
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                for line in &lines {
                                    let resp = ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new(line)
                                                    .font(FontId::monospace(font_px))
                                                    .color(summary_fg),
                                            )
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_text("Click to copy counts");
                                    if resp.clicked() {
                                        out.copy_and_toast =
                                            Some((full_copy.clone(), "Copied counts".into()));
                                    }
                                }
                            });
                        }
                        PaneSummaryInfo::None => {}
                    }

                    // No inflated spacer inside ScrollArea (prevents spurious scrollbar & top scroll jump)
                });
        });

    // Clicking empty canvas below the text focuses the editor at the end
    if ui.input(|i| i.pointer.primary_clicked()) {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            if pane_rect.contains(pos)
                && pos.y > editor_rect.bottom() + 4.0
                && pos.y < pane_rect.bottom() - 56.0
                && pos.y > pane_rect.top() + 44.0
            {
                state.request_focus = true;
                state.pending_cursor_placement = Some(CursorPlacement::End);
            }
        }
    }

    state.scroll_offset_y = scroll_out.state.offset.y;

    let popover_opened_this_frame =
        update_popup_states(content, settings, &header, math_eval.as_ref(), state);

    // Paint inline math answers & left-margin interactive checkboxes using galley coordinates
    if let Some((galley, galley_pos)) = galley_snapshot {
        let line_char_starts = line_start_char_indices(content);
        let clip_rect = scroll_out.inner_rect;
        let raw_lines: Vec<&str> = content.split('\n').collect();

        // 1. Inline live answers directly after `=` (matches Antinote math & sum lines)
        let answer_map: Option<&BTreeMap<usize, MathLineResult>> = if let Some(m) = &math_eval {
            Some(&m.line_results)
        } else {
            sum_eval.as_ref().map(|s| &s.line_calcs)
        };

        if let Some(results) = answer_map {
            let answer_color = hex_to_color32(&theme.accent3_main);
            let hover_bg = hex_to_color32_alpha(&theme.background_fade, 200);

            for (&line_idx, res) in results {
                let Some(&char_start) = line_char_starts.get(line_idx) else {
                    continue;
                };
                let raw_line = raw_lines.get(line_idx).copied().unwrap_or("");
                let line_chars = raw_line.chars().count();
                let line_end_char = char_start + line_chars;
                let end_cursor_rect =
                    galley.pos_from_cursor(&galley.from_ccursor(CCursor::new(line_end_char)));
                let y_top = galley_pos.y + end_cursor_rect.min.y;
                let y_mid = galley_pos.y + end_cursor_rect.center().y;
                if y_mid < clip_rect.top() - 10.0 || y_mid > clip_rect.bottom() + 10.0 {
                    continue;
                }

                let raw_val = format_math_pill(res);
                let trimmed = raw_line.trim_end();
                let inline_text = if res.is_variable_assignment && !trimmed.ends_with('=') {
                    continue;
                } else if trimmed.ends_with('=') {
                    format!(" {raw_val}")
                } else {
                    format!(" = {raw_val}")
                };

                let font = FontId::monospace(font_px);
                let text_galley = ui
                    .fonts(|f| f.layout_no_wrap(inline_text.clone(), font, answer_color));
                let draw_x = (galley_pos.x + end_cursor_rect.max.x + 2.0)
                    .min(pane_rect.right() - text_galley.size().x - 16.0);
                let draw_pos = Pos2::new(draw_x, y_top);
                let hit_rect = Rect::from_min_size(
                    Pos2::new(draw_x - 3.0, y_top - 1.0),
                    Vec2::new(text_galley.size().x + 6.0, text_galley.size().y + 2.0),
                );

                let resp = ui
                    .interact(
                        hit_rect,
                        ui.make_persistent_id(("math_ans", state.pane_id, line_idx)),
                        Sense::click(),
                    )
                    .on_hover_text(format!("Click to copy {raw_val}"));

                let painter = ui.painter_at(clip_rect);
                if resp.hovered() {
                    painter.rect_filled(hit_rect, CornerRadius::same(4), hover_bg);
                }
                painter.galley(draw_pos, text_galley, answer_color);

                if resp.clicked() {
                    out.copy_and_toast = Some((raw_val.clone(), format!("Copied {raw_val}")));
                }
            }
        }

        // 2. Left-margin interactive checkboxes (Antinote crisp outlined style)
        let mut toggled_line: Option<usize> = None;
        let cb_accent = hex_to_color32(&theme.accent1_main);
        let cb_border = hex_to_color32(&theme.type_subtle);

        for parsed in &list_lines {
            let Some(LineMarkerKind::Checkbox { checked }) = parsed.marker else {
                continue;
            };
            let Some(&char_start) = line_char_starts.get(parsed.line_index) else {
                continue;
            };
            let cursor_rect = galley.pos_from_cursor(&galley.from_ccursor(CCursor::new(char_start)));
            let y_mid = galley_pos.y + cursor_rect.center().y;
            if y_mid < clip_rect.top() - 10.0 || y_mid > clip_rect.bottom() + 10.0 {
                continue;
            }

            let box_size = 13.0;
            let box_rect = Rect::from_center_size(
                Pos2::new(pane_rect.left() + 26.0, y_mid),
                Vec2::splat(box_size),
            );
            let resp = ui
                .interact(
                    box_rect.expand(4.0),
                    ui.make_persistent_id(("list_cb", state.pane_id, parsed.line_index)),
                    Sense::click(),
                )
                .on_hover_text(if checked { "Uncheck item" } else { "Check item" });

            let painter = ui.painter_at(clip_rect);
            if checked {
                painter.rect_filled(
                    box_rect,
                    CornerRadius::same(2),
                    Color32::from_rgba_unmultiplied(cb_accent.r(), cb_accent.g(), cb_accent.b(), 36),
                );
                painter.rect_stroke(
                    box_rect,
                    CornerRadius::same(2),
                    Stroke::new(1.25_f32, cb_accent),
                    egui::StrokeKind::Inside,
                );
                let p1 = Pos2::new(box_rect.left() + 3.0, box_rect.center().y + 0.5);
                let p2 = Pos2::new(box_rect.center().x - 0.5, box_rect.bottom() - 3.0);
                let p3 = Pos2::new(box_rect.right() - 2.5, box_rect.top() + 3.0);
                painter.line_segment([p1, p2], Stroke::new(1.5_f32, cb_accent));
                painter.line_segment([p2, p3], Stroke::new(1.5_f32, cb_accent));
            } else {
                painter.rect_stroke(
                    box_rect,
                    CornerRadius::same(2),
                    Stroke::new(1.25_f32, if resp.hovered() { cb_accent } else { cb_border }),
                    egui::StrokeKind::Inside,
                );
            }

            if resp.clicked() {
                toggled_line = Some(parsed.line_index);
            }
        }

        if let Some(line_idx) = toggled_line {
            let next = toggle_check_line(content, line_idx, is_list_note, settings);
            if next != *content {
                *content = next;
                out.content_changed = true;
            }
        }
    }

    let _ = find_bar_open;

    render_popovers(
        ui.ctx(),
        PopoverRenderCtx {
            editor_rect,
            settings,
            theme,
            math_eval: math_eval.as_ref(),
            extensions,
            opened_this_frame: popover_opened_this_frame,
        },
        content,
        state,
        &mut out,
    );

    out
}

#[allow(clippy::too_many_arguments)]
fn handle_focused_shortcuts(
    ui: &mut egui::Ui,
    content: &mut String,
    settings: &Settings,
    header: &crate::engine::keyword::NoteHeader,
    math_eval: Option<&crate::engine::math::MathEvaluation>,
    extensions: &ExtensionRegistry,
    links: &[DetectedLink],
    state: &mut NotePaneState,
    out: &mut NotePaneOutput,
) {
    let is_code_note = header.kind == Some(KeywordKind::Code);
    let is_list_note = header.kind == Some(KeywordKind::List);
    let ctrl = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    let shift = ui.input(|i| i.modifiers.shift);
    let alt = ui.input(|i| i.modifiers.alt);

    if matches!(state.active_popover, Some(EditorPopover::Slash)) {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            state.dismissed_popover = state.active_popover.take();
            return;
        }
        let digit_keys = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
        ];
        let items = slash_command_items(settings);
        for (idx, key) in digit_keys.iter().enumerate() {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, *key)) {
                if let Some(item) = items.get(idx) {
                    *content = apply_slash_keyword(content, item.kind, settings);
                    state.active_popover = None;
                    state.dismissed_popover = None;
                    let end_first = content.find('\n').unwrap_or(content.len());
                    state.pending_cursor_placement = Some(CursorPlacement::Byte(end_first));
                    out.content_changed = true;
                    return;
                }
            }
        }
    }

    if let Some(EditorPopover::Extension { trigger_rel, query }) = state.active_popover.clone() {
        let matches = extensions.autocomplete(&query);
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            state.dismissed_popover = state.active_popover.take();
            return;
        }
        if !matches.is_empty() {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                state.selected_popup_idx = (state.selected_popup_idx + 1) % matches.len().min(8);
                return;
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                let cap = matches.len().min(8);
                state.selected_popup_idx = (state.selected_popup_idx + cap - 1) % cap;
                return;
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab)) {
                if let Some(cmd) = matches.get(state.selected_popup_idx.min(matches.len() - 1)) {
                    let (line_start, line_end) =
                        line_bounds_at_byte(content, state.last_cursor_byte);
                    let current_line = &content[line_start..line_end];
                    match extensions.execute(&cmd.name, &[], current_line, content, settings) {
                        Ok(exec) => {
                            if exec.command_type == CommandType::OpenUrl {
                                out.open_url = Some(exec.payload.clone());
                            }
                            let (next, new_cursor) = apply_extension_execution(
                                content,
                                state.last_cursor_byte,
                                trigger_rel,
                                exec.command_type,
                                &exec.payload,
                            );
                            *content = next;
                            state.pending_cursor_placement =
                                Some(CursorPlacement::Byte(new_cursor));
                            state.active_popover = None;
                            state.dismissed_popover = None;
                            out.content_changed = true;
                            return;
                        }
                        Err(err) => {
                            out.toast = Some(err);
                            state.active_popover = None;
                            state.dismissed_popover = None;
                            return;
                        }
                    }
                }
            }
        }
    }

    if let (
        Some(EditorPopover::MathVar {
            var_rel_start,
            prefix,
        }),
        Some(eval),
    ) = (state.active_popover.clone(), math_eval)
    {
        let vars = autocomplete_variables(&prefix, eval);
        if !vars.is_empty() {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                state.dismissed_popover = state.active_popover.take();
                return;
            }
            let mut pick_idx: Option<usize> = None;
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab)) {
                pick_idx = Some(0);
            } else {
                let dkeys = [
                    Key::Num1,
                    Key::Num2,
                    Key::Num3,
                    Key::Num4,
                    Key::Num5,
                    Key::Num6,
                    Key::Num7,
                    Key::Num8,
                    Key::Num9,
                ];
                for (idx, k) in dkeys.iter().enumerate() {
                    if idx < vars.len()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, *k))
                    {
                        pick_idx = Some(idx);
                        break;
                    }
                }
            }
            if let Some(idx) = pick_idx {
                if let Some((var_name, _)) = vars.get(idx) {
                    let (line_start, _) = line_bounds_at_byte(content, state.last_cursor_byte);
                    let abs_start = (line_start + var_rel_start).min(state.last_cursor_byte);
                    let mut next = String::with_capacity(content.len() + var_name.len());
                    next.push_str(&content[..abs_start]);
                    next.push_str(var_name);
                    next.push_str(&content[state.last_cursor_byte..]);
                    *content = next;
                    state.pending_cursor_placement =
                        Some(CursorPlacement::Byte(abs_start + var_name.len()));
                    state.active_popover = None;
                    state.dismissed_popover = None;
                    out.content_changed = true;
                    return;
                }
            }
        }
    }

    // 4. Smart Copy / Cut / Paste via egui clipboard events + arboard
    let mut intercepted_copy = false;
    let mut intercepted_cut = false;
    let mut intercepted_paste: Option<String> = None;
    let raw_paste_bypass = ctrl && shift && ui.input(|i| i.key_pressed(Key::V));

    ui.input_mut(|i| {
        i.events.retain(|ev| match ev {
            Event::Copy => {
                intercepted_copy = true;
                false
            }
            Event::Cut => {
                if state.last_selection.is_none() {
                    intercepted_cut = true;
                    false
                } else {
                    true
                }
            }
            Event::Paste(raw) => {
                intercepted_paste = Some(raw.clone());
                false
            }
            _ => true,
        });
    });

    if intercepted_copy {
        let copied = prepare_copy(
            content,
            state.last_selection,
            state.last_cursor_byte,
            is_code_note,
            is_list_note,
            settings,
        );
        let label = if state.last_selection.is_some() {
            "Copied selection".to_owned()
        } else {
            "Copied note".to_owned()
        };
        out.copy_and_toast = Some((copied, label));
    }

    if intercepted_cut {
        let (next, cut_text, new_cursor) = cut_current_line(content, state.last_cursor_byte);
        *content = next;
        state.pending_cursor_placement = Some(CursorPlacement::Byte(new_cursor));
        out.content_changed = true;
        out.copy_and_toast = Some((cut_text, "Cut line".to_owned()));
    }

    if let Some(raw_text) = intercepted_paste {
        let transformed = transform_paste(&raw_text, is_code_note, raw_paste_bypass, settings);
        let (ins_start, ins_end) = state
            .last_selection
            .unwrap_or((state.last_cursor_byte, state.last_cursor_byte));
        let ins_start = clamp_char_boundary(content, ins_start);
        let ins_end = clamp_char_boundary(content, ins_end);
        let mut next = String::with_capacity(content.len() + transformed.len());
        next.push_str(&content[..ins_start]);
        next.push_str(&transformed);
        next.push_str(&content[ins_end..]);
        *content = next;
        state.pending_cursor_placement = Some(CursorPlacement::Byte(ins_start + transformed.len()));
        out.content_changed = true;
    } else if raw_paste_bypass {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if let Ok(raw_text) = cb.get_text() {
                let (ins_start, ins_end) = state
                    .last_selection
                    .unwrap_or((state.last_cursor_byte, state.last_cursor_byte));
                let ins_start = clamp_char_boundary(content, ins_start);
                let ins_end = clamp_char_boundary(content, ins_end);
                let mut next = String::with_capacity(content.len() + raw_text.len());
                next.push_str(&content[..ins_start]);
                next.push_str(&raw_text);
                next.push_str(&content[ins_end..]);
                *content = next;
                state.pending_cursor_placement =
                    Some(CursorPlacement::Byte(ins_start + raw_text.len()));
                out.content_changed = true;
            }
        }
    }

    // 5. Ctrl+Return -> open link under cursor
    if ctrl && !shift && !alt && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Enter))
    {
        if let Some(link) = link_at_offset(links, state.last_cursor_byte) {
            out.open_url = Some(link.full_url.clone());
            return;
        }
    }

    // 6. Plain Enter: Timer command, AutoPaste command, `::ext` execution, or List continuation
    if !ctrl && !shift && !alt && ui.input(|i| i.key_pressed(Key::Enter)) {
        let (line_start, line_end) = line_bounds_at_byte(content, state.last_cursor_byte);
        let current_line = content[line_start..line_end].to_owned();
        let before_cursor = content[line_start..state.last_cursor_byte.min(line_end)].to_owned();

        // a) Timer command
        if let Some(cmd) = parse_timer_command(&current_line) {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            let (next, new_cursor) = remove_line_at_byte(content, state.last_cursor_byte);
            *content = next;
            state.pending_cursor_placement = Some(CursorPlacement::Byte(new_cursor));
            out.content_changed = true;
            out.timer_command = Some(cmd);
            return;
        }

        // b) AutoPaste command
        if let Some(_delim) = parse_autopaste_command(&current_line) {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            let (next, new_cursor) = remove_line_at_byte(content, state.last_cursor_byte);
            *content = next;
            state.pending_cursor_placement = Some(CursorPlacement::Byte(new_cursor));
            out.content_changed = true;
            out.autopaste_toggle = Some(current_line);
            return;
        }

        // c) Extension command `::cmd` or `::cmd(args)`
        if settings.enable_extensions {
            if let Some((trigger_rel, cmd_name, args)) = parse_extension_trigger(&before_cursor) {
                let resolved_name = if !cmd_name.is_empty() {
                    Some(cmd_name)
                } else {
                    extensions
                        .autocomplete("")
                        .get(state.selected_popup_idx)
                        .map(|c| c.name.clone())
                };
                if let Some(name) = resolved_name {
                    let result = extensions.execute(&name, &args, &current_line, content, settings);
                    let final_res = match result {
                        Ok(exec) => Some(Ok(exec)),
                        Err(_) => {
                            // Try top autocomplete match if popup was open
                            let ac = extensions.autocomplete(&name);
                            ac.get(state.selected_popup_idx.min(ac.len().saturating_sub(1)))
                                .map(|c| {
                                    extensions.execute(
                                        &c.name,
                                        &args,
                                        &current_line,
                                        content,
                                        settings,
                                    )
                                })
                        }
                    };
                    if let Some(res) = final_res {
                        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                        match res {
                            Ok(exec) => {
                                if exec.command_type == CommandType::OpenUrl {
                                    out.open_url = Some(exec.payload.clone());
                                }
                                let (next, new_cursor) = apply_extension_execution(
                                    content,
                                    state.last_cursor_byte,
                                    trigger_rel,
                                    exec.command_type,
                                    &exec.payload,
                                );
                                *content = next;
                                state.pending_cursor_placement =
                                    Some(CursorPlacement::Byte(new_cursor));
                                state.active_popover = None;
                                state.dismissed_popover = None;
                                out.content_changed = true;
                                return;
                            }
                            Err(err) => {
                                out.toast = Some(err);
                                state.active_popover = None;
                                state.dismissed_popover = None;
                                return;
                            }
                        }
                    }
                }
            }
        }

        // d) List continuation when cursor is at end of line
        if !is_code_note && state.last_cursor_byte >= line_end {
            let line_idx = line_index_at_byte(content, state.last_cursor_byte);
            if let Some(updated) = handle_enter_in_list(content, line_idx, is_list_note, settings) {
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                *content = updated;
                let target_line = if content.lines().count() > line_idx + 1 {
                    line_idx + 1
                } else {
                    line_idx
                };
                let next_start = line_start_byte(content, target_line);
                let next_end = content[next_start..]
                    .find('\n')
                    .map_or(content.len(), |r| next_start + r);
                state.pending_cursor_placement = Some(CursorPlacement::Byte(next_end));
                out.content_changed = true;
                return;
            }
        }
    }

    // 7. Tab / Shift+Tab indent & outdent
    if !ctrl && !alt && !is_code_note {
        if shift && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Tab)) {
            let line_idx = line_index_at_byte(content, state.last_cursor_byte);
            let next = outdent_line(content, line_idx);
            if next != *content {
                *content = next;
                state.pending_cursor_placement =
                    Some(CursorPlacement::Byte(state.last_cursor_byte.saturating_sub(2)));
                out.content_changed = true;
            }
            return;
        }
        if !shift && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab)) {
            let line_idx = line_index_at_byte(content, state.last_cursor_byte);
            *content = indent_line(content, line_idx);
            state.pending_cursor_placement =
                Some(CursorPlacement::Byte(state.last_cursor_byte + 2));
            out.content_changed = true;
            return;
        }
    }

    // 8. Formatting & line manipulation shortcuts
    let sel_range = state
        .last_selection
        .unwrap_or((state.last_cursor_byte, state.last_cursor_byte));
    let start_line = line_index_at_byte(content, sel_range.0);
    let end_line = line_index_at_byte(content, sel_range.1);

    if ctrl && !shift && !alt {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::B)) {
            let (next, (ns, ne)) = toggle_wrap_markdown(content, sel_range, "**");
            *content = next;
            state.pending_cursor_placement = Some(CursorPlacement::Byte(ne.max(ns)));
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::I)) {
            let (next, (ns, ne)) = toggle_wrap_markdown(content, sel_range, "*");
            *content = next;
            state.pending_cursor_placement = Some(CursorPlacement::Byte(ne.max(ns)));
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::U)) {
            let (next, (ns, ne)) = toggle_wrap_markdown(content, sel_range, "__");
            *content = next;
            state.pending_cursor_placement = Some(CursorPlacement::Byte(ne.max(ns)));
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Slash)) {
            *content = toggle_comment_lines(content, start_line, end_line);
            out.content_changed = true;
            return;
        }
    }

    if ctrl && shift && !alt {
        let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        if ui.input_mut(|i| i.consume_key(cmd_shift, Key::X)) {
            let (next, (ns, ne)) = toggle_wrap_markdown(content, sel_range, "~~");
            *content = next;
            state.pending_cursor_placement = Some(CursorPlacement::Byte(ne.max(ns)));
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, Key::H)) {
            *content = cycle_heading_level(content, start_line);
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, Key::K)) {
            *content = toggle_check_line(content, start_line, is_list_note, settings);
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, Key::M)) {
            *content = cycle_list_marker(content, start_line, end_line);
            out.content_changed = true;
            return;
        }
    }

    if alt && !ctrl {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowUp)) {
            let (next, new_start, _) = move_lines(content, start_line, end_line, true);
            *content = next;
            state.pending_cursor_placement =
                Some(CursorPlacement::Byte(line_start_byte(content, new_start)));
            out.content_changed = true;
            return;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowDown)) {
            let (next, new_start, _) = move_lines(content, start_line, end_line, false);
            *content = next;
            state.pending_cursor_placement =
                Some(CursorPlacement::Byte(line_start_byte(content, new_start)));
            out.content_changed = true;
        }
    }
}

fn detect_popover(
    content: &str,
    settings: &Settings,
    header: &crate::engine::keyword::NoteHeader,
    math_eval: Option<&crate::engine::math::MathEvaluation>,
    cursor_byte: usize,
) -> Option<EditorPopover> {
    let cur_line_idx = line_index_at_byte(content, cursor_byte);
    let (line_start, line_end) = line_bounds_at_byte(content, cursor_byte);
    let before_cursor = &content[line_start..cursor_byte.min(line_end)];

    if settings.enable_keywords
        && cur_line_idx == 0
        && content.lines().next().unwrap_or("").trim() == "/"
    {
        return Some(EditorPopover::Slash);
    }

    if settings.enable_extensions {
        if let Some((trigger_rel, query, _args)) = parse_extension_trigger(before_cursor) {
            return Some(EditorPopover::Extension { trigger_rel, query });
        }
    }

    if header.kind == Some(KeywordKind::Math) && cur_line_idx >= header.body_start_line {
        if let Some(eval) = math_eval {
            if let Some((var_rel_start, prefix)) = extract_var_prefix(before_cursor) {
                let vars = autocomplete_variables(&prefix, eval);
                if !vars.is_empty() && !vars.iter().any(|(n, _)| n.eq_ignore_ascii_case(&prefix)) {
                    return Some(EditorPopover::MathVar {
                        var_rel_start,
                        prefix,
                    });
                }
            }
        }
    }

    None
}

fn update_popup_states(
    content: &str,
    settings: &Settings,
    header: &crate::engine::keyword::NoteHeader,
    math_eval: Option<&crate::engine::math::MathEvaluation>,
    state: &mut NotePaneState,
) -> bool {
    let prev = state.active_popover.clone();
    let detected = detect_popover(content, settings, header, math_eval, state.last_cursor_byte);
    match detected {
        None => {
            state.active_popover = None;
            state.dismissed_popover = None;
            state.selected_popup_idx = 0;
            false
        }
        Some(candidate) => {
            if state.dismissed_popover.as_ref() == Some(&candidate) {
                state.active_popover = None;
                false
            } else {
                state.dismissed_popover = None;
                let opened_this_frame = prev.as_ref() != Some(&candidate);
                if opened_this_frame {
                    state.selected_popup_idx = 0;
                }
                state.active_popover = Some(candidate);
                opened_this_frame
            }
        }
    }
}

struct PopoverRenderCtx<'a> {
    editor_rect: Rect,
    settings: &'a Settings,
    theme: &'a ThemePalette,
    math_eval: Option<&'a crate::engine::math::MathEvaluation>,
    extensions: &'a ExtensionRegistry,
    opened_this_frame: bool,
}

fn render_popovers(
    ctx: &egui::Context,
    render: PopoverRenderCtx<'_>,
    content: &mut String,
    state: &mut NotePaneState,
    out: &mut NotePaneOutput,
) {
    let Some(active) = state.active_popover.clone() else {
        return;
    };

    let PopoverRenderCtx {
        editor_rect,
        settings,
        theme,
        math_eval,
        extensions,
        opened_this_frame,
    } = render;

    let bg = if theme.is_dark_theme {
        Color32::from_rgba_unmultiplied(45, 49, 50, 244)
    } else {
        hex_to_color32(&theme.background_fade)
    };
    let border = if theme.is_dark_theme {
        Color32::from_rgba_unmultiplied(255, 255, 255, 42)
    } else {
        hex_to_color32(&theme.type_hyper_light)
    };
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let popup_pos = Pos2::new(editor_rect.left(), editor_rect.top() + 28.0);
    let popup_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 22,
        spread: 0,
        color: Color32::from_black_alpha(96),
    };

    let mut item_clicked = false;
    let area_rect = match active {
        EditorPopover::Slash => {
            let items = slash_command_items(settings);
            let area_resp = egui::Area::new(egui::Id::new(("slash_kw_popover", state.pane_id)))
                .fixed_pos(popup_pos)
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(bg)
                        .stroke(Stroke::new(1.0_f32, border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .shadow(popup_shadow)
                        .show(ui, |ui| {
                            ui.set_width(270.0);
                            ui.label(
                                RichText::new("Note Mode (press 1–6 or click)")
                                    .size(10.5)
                                    .color(subtle),
                            );
                            ui.add_space(4.0);
                            for item in &items {
                                let kw_color = theme.accent_for_keyword(item.kind);
                                let resp = ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("{}", item.shortcut_num))
                                            .monospace()
                                            .size(11.0)
                                            .color(subtle),
                                    );
                                    ui.label(
                                        RichText::new(&item.main_keyword)
                                            .strong()
                                            .size(12.0)
                                            .color(kw_color),
                                    );
                                    ui.label(RichText::new(item.description).size(11.0).color(fg));
                                });
                                if resp.response.interact(Sense::click()).clicked() {
                                    *content = apply_slash_keyword(content, item.kind, settings);
                                    state.active_popover = None;
                                    state.dismissed_popover = None;
                                    let end_first = content.find('\n').unwrap_or(content.len());
                                    state.pending_cursor_placement =
                                        Some(CursorPlacement::Byte(end_first));
                                    out.content_changed = true;
                                    item_clicked = true;
                                }
                            }
                        });
                });
            Some(area_resp.response.rect)
        }
        EditorPopover::Extension { trigger_rel, query } => {
            let matches = extensions.autocomplete(&query);
            let area_resp = egui::Area::new(egui::Id::new(("ext_popover", state.pane_id)))
                .fixed_pos(popup_pos)
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(bg)
                        .stroke(Stroke::new(1.0_f32, border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .shadow(popup_shadow)
                        .show(ui, |ui| {
                            ui.set_width(300.0);
                            if matches.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("No commands found")
                                            .size(12.5)
                                            .color(subtle),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new("Try a different search term")
                                            .size(10.5)
                                            .color(hex_to_color32(&theme.type_light)),
                                    );
                                    ui.add_space(6.0);
                                });
                                return;
                            }
                            for (idx, cmd) in matches.iter().take(8).enumerate() {
                                let selected = idx == state.selected_popup_idx;
                                let row_bg = if selected {
                                    hex_to_color32(&theme.accent1_tertiary)
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let resp = Frame::new()
                                    .fill(row_bg)
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!("::{}", cmd.name))
                                                    .monospace()
                                                    .strong()
                                                    .size(11.5)
                                                    .color(hex_to_color32(&theme.accent2_main)),
                                            );
                                            ui.label(
                                                RichText::new(&cmd.description)
                                                    .size(10.5)
                                                    .color(subtle),
                                            );
                                        });
                                    })
                                    .response
                                    .interact(Sense::click());

                                if resp.clicked() {
                                    let (line_start, line_end) =
                                        line_bounds_at_byte(content, state.last_cursor_byte);
                                    let current_line = &content[line_start..line_end];
                                    match extensions.execute(
                                        &cmd.name,
                                        &[],
                                        current_line,
                                        content,
                                        settings,
                                    ) {
                                        Ok(exec) => {
                                            if exec.command_type == CommandType::OpenUrl {
                                                out.open_url = Some(exec.payload.clone());
                                            }
                                            let (next, new_cursor) = apply_extension_execution(
                                                content,
                                                state.last_cursor_byte,
                                                trigger_rel,
                                                exec.command_type,
                                                &exec.payload,
                                            );
                                            *content = next;
                                            state.pending_cursor_placement =
                                                Some(CursorPlacement::Byte(new_cursor));
                                            state.active_popover = None;
                                            state.dismissed_popover = None;
                                            out.content_changed = true;
                                            item_clicked = true;
                                        }
                                        Err(err) => {
                                            out.toast = Some(err);
                                            state.active_popover = None;
                                            state.dismissed_popover = None;
                                            item_clicked = true;
                                        }
                                    }
                                }
                            }
                        });
                });
            Some(area_resp.response.rect)
        }
        EditorPopover::MathVar {
            var_rel_start,
            prefix,
        } => math_eval.and_then(|eval| {
            let vars = autocomplete_variables(&prefix, eval);
            if vars.is_empty() {
                return None;
            }
            let area_resp = egui::Area::new(egui::Id::new(("var_popover", state.pane_id)))
                .fixed_pos(popup_pos)
                .order(Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(bg)
                        .stroke(Stroke::new(1.0_f32, border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(220.0);
                            ui.label(
                                RichText::new("Variables (Tab or 1–9)")
                                    .size(10.5)
                                    .color(subtle),
                            );
                            ui.add_space(4.0);
                            for (idx, (name, val)) in vars.iter().take(9).enumerate() {
                                let resp = ui
                                    .horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("{}", idx + 1))
                                                .monospace()
                                                .size(10.5)
                                                .color(subtle),
                                        );
                                        ui.label(
                                            RichText::new(name)
                                                .strong()
                                                .size(11.5)
                                                .color(hex_to_color32(&theme.accent2_main)),
                                        );
                                        ui.label(
                                            RichText::new(format!("= {val}"))
                                                .size(10.5)
                                                .color(subtle),
                                        );
                                    })
                                    .response
                                    .interact(Sense::click());
                                if resp.clicked() {
                                    let (line_start, _) =
                                        line_bounds_at_byte(content, state.last_cursor_byte);
                                    let abs_start =
                                        (line_start + var_rel_start).min(state.last_cursor_byte);
                                    let mut next =
                                        String::with_capacity(content.len() + name.len());
                                    next.push_str(&content[..abs_start]);
                                    next.push_str(name);
                                    next.push_str(&content[state.last_cursor_byte..]);
                                    *content = next;
                                    state.pending_cursor_placement =
                                        Some(CursorPlacement::Byte(abs_start + name.len()));
                                    state.active_popover = None;
                                    state.dismissed_popover = None;
                                    out.content_changed = true;
                                    item_clicked = true;
                                }
                            }
                        });
                });
            Some(area_resp.response.rect)
        }),
    };

    if !item_clicked {
        if let Some(rect) = area_rect {
            if ctx.input(|i| i.key_pressed(Key::Escape))
                || (!opened_this_frame && pointer_pressed_outside(ctx, rect, None))
            {
                state.dismissed_popover = state.active_popover.take();
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_and_char_conversions_handle_multibyte_utf8() {
        let s = "héllo ¥100\n日本語";
        for (byte_i, _) in s.char_indices() {
            let char_i = byte_to_char_idx(s, byte_i);
            assert_eq!(char_to_byte_idx(s, char_i), byte_i);
        }
        assert_eq!(byte_to_char_idx(s, s.len()), s.chars().count());
    }

    #[test]
    fn layout_job_preserves_exact_text_one_to_one() {
        let content = "math: Trip\n# Heading\n**bold** and *italic* and `code` https://antinote.io/docs\n// comment\n100 USD to JPY =";
        let settings = Settings::default();
        let theme = crate::ui::theme::builtin_themes()[0].clone();
        let header = parse_header(content, &settings);
        let links = detect_links(content, false);
        let job = build_note_layout_job(
            content,
            400.0,
            &settings,
            &theme,
            &header,
            &links,
            &[0..4],
            Some(&(0..4)),
        );
        assert_eq!(job.text, content);
    }

    #[test]
    fn layout_job_preserves_exact_text_in_code_mode() {
        let content = "code: rs\nfn main() {\n    let x = 42; // answer\n}";
        let settings = Settings::default();
        let theme = crate::ui::theme::builtin_themes()[4].clone();
        let header = parse_header(content, &settings);
        let job = build_note_layout_job(content, 400.0, &settings, &theme, &header, &[], &[], None);
        assert_eq!(job.text, content);
    }

    #[test]
    fn layout_job_uses_monospace_and_styled_editor_families() {
        use crate::ui::fonts::{MONO_BOLD_FAMILY, MONO_ITALIC_FAMILY};
        use eframe::egui::FontFamily;

        let content = "plain **Monthly** *note* `Offerings.current`\n// comment";
        let settings = Settings::default();
        let theme = crate::ui::theme::builtin_themes()[0].clone();
        let header = parse_header(content, &settings);
        let job = build_note_layout_job(content, 400.0, &settings, &theme, &header, &[], &[], None);

        assert!(
            job.sections
                .iter()
                .all(|s| s.format.font_id.family != FontFamily::Proportional),
            "Editor body should use Meslo/monospace families, not proportional"
        );
        assert!(job.sections.iter().any(|s| {
            &job.text[s.byte_range.clone()] == "Monthly"
                && s.format.font_id.family == FontFamily::Name(MONO_BOLD_FAMILY.into())
        }));
        assert!(job.sections.iter().any(|s| {
            &job.text[s.byte_range.clone()] == "note"
                && s.format.font_id.family == FontFamily::Name(MONO_ITALIC_FAMILY.into())
        }));
        assert!(job.sections.iter().any(|s| {
            &job.text[s.byte_range.clone()] == "Offerings.current"
                && s.format.font_id.family == FontFamily::Monospace
        }));
    }

    #[test]
    fn format_math_pill_does_not_duplicate_unit_or_currency() {
        let with_embedded = MathLineResult {
            line_index: 1,
            value: 15500.0,
            formatted: "15,500.00 JPY".into(),
            unit_or_currency: Some("JPY".into()),
            is_total: false,
            is_variable_assignment: false,
            variable_name: None,
        };
        assert_eq!(format_math_pill(&with_embedded), "15,500.00 JPY");

        let without_embedded = MathLineResult {
            line_index: 2,
            value: 22.83,
            formatted: "22.83".into(),
            unit_or_currency: Some("in".into()),
            is_total: false,
            is_variable_assignment: false,
            variable_name: None,
        };
        assert_eq!(format_math_pill(&without_embedded), "22.83 in");
    }

    struct EditorHarness {
        ctx: egui::Context,
        note_id: NoteId,
        content: String,
        settings: Settings,
        theme: ThemePalette,
        currency_rates: BTreeMap<String, f64>,
        extensions: ExtensionRegistry,
        state: NotePaneState,
        screen: Rect,
        time: f64,
    }

    impl EditorHarness {
        fn new(initial: &str) -> Self {
            let mut state = NotePaneState::new("test_pane");
            state.last_cursor_byte = initial.len();
            state.request_focus = true;
            state.pending_cursor_placement = Some(CursorPlacement::End);
            Self {
                ctx: egui::Context::default(),
                note_id: NoteId::new(),
                content: initial.to_owned(),
                settings: Settings::default(),
                theme: crate::ui::theme::builtin_themes()[0].clone(),
                currency_rates: BTreeMap::new(),
                extensions: ExtensionRegistry::new(None),
                state,
                screen: Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 520.0)),
                time: 0.0,
            }
        }

        fn step(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(self.screen),
                time: Some(self.time),
                predicted_dt: 0.05,
                events,
                ..Default::default()
            };
            let _ = self.ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_note_pane(
                        ui,
                        &self.note_id,
                        &mut self.content,
                        PaperType::Blank,
                        &self.settings,
                        &self.theme,
                        &self.currency_rates,
                        &self.extensions,
                        &[],
                        None,
                        false,
                        &mut self.state,
                    );
                });
            });
        }

        fn set_content_at_end(&mut self, next: &str) {
            self.content = next.to_owned();
            self.state.last_cursor_byte = self.content.len();
            self.state.pending_cursor_placement = Some(CursorPlacement::End);
        }

        fn press_outside(&mut self) {
            let pos = Pos2::new(self.screen.right() - 20.0, self.screen.bottom() - 20.0);
            self.step(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }

        fn press_escape(&mut self) {
            self.step(vec![Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }

    #[test]
    fn slash_popover_stays_closed_after_outside_press_or_escape_and_reopens_when_retyped() {
        let mut h = EditorHarness::new("/");
        h.step(Vec::new());
        assert_eq!(h.state.active_popover, Some(EditorPopover::Slash));

        h.press_outside();
        assert_eq!(h.state.active_popover, None);
        assert_eq!(h.state.dismissed_popover, Some(EditorPopover::Slash));

        h.step(Vec::new());
        assert_eq!(h.state.active_popover, None);

        h.set_content_at_end("");
        h.step(Vec::new());
        assert_eq!(h.state.dismissed_popover, None);

        h.set_content_at_end("/");
        h.step(Vec::new());
        assert_eq!(h.state.active_popover, Some(EditorPopover::Slash));

        h.press_escape();
        assert_eq!(h.state.active_popover, None);
        assert_eq!(h.state.dismissed_popover, Some(EditorPopover::Slash));

        h.step(Vec::new());
        assert_eq!(h.state.active_popover, None);
    }

    #[test]
    fn extension_popover_dismisses_and_reopens_when_query_changes() {
        let mut h = EditorHarness::new("::to");
        h.step(Vec::new());
        assert_eq!(
            h.state.active_popover,
            Some(EditorPopover::Extension {
                trigger_rel: 0,
                query: "to".into(),
            })
        );

        h.press_outside();
        assert_eq!(h.state.active_popover, None);
        h.step(Vec::new());
        assert_eq!(h.state.active_popover, None);

        h.set_content_at_end("::tod");
        h.step(Vec::new());
        assert_eq!(
            h.state.active_popover,
            Some(EditorPopover::Extension {
                trigger_rel: 0,
                query: "tod".into(),
            })
        );

        h.press_escape();
        assert_eq!(h.state.active_popover, None);
        h.step(Vec::new());
        assert_eq!(h.state.active_popover, None);
    }

    #[test]
    fn math_var_popover_dismisses_on_outside_press_or_escape_and_reopens_on_prefix_change() {
        let mut h = EditorHarness::new("math: Budget\nrevenue: 100\nrev");
        h.step(Vec::new());
        assert_eq!(
            h.state.active_popover,
            Some(EditorPopover::MathVar {
                var_rel_start: 0,
                prefix: "rev".into(),
            })
        );

        h.press_outside();
        assert_eq!(h.state.active_popover, None);
        h.step(Vec::new());
        assert_eq!(h.state.active_popover, None);

        h.set_content_at_end("math: Budget\nrevenue: 100\nreve");
        h.step(Vec::new());
        assert_eq!(
            h.state.active_popover,
            Some(EditorPopover::MathVar {
                var_rel_start: 0,
                prefix: "reve".into(),
            })
        );

        h.press_escape();
        assert_eq!(h.state.active_popover, None);
        h.step(Vec::new());
        assert_eq!(h.state.active_popover, None);
    }
}
