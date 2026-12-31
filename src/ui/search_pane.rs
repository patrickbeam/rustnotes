use std::collections::HashSet;

use chrono::{DateTime, Utc};
use rune::{col, el, row, text, text_input, Color, Cursor, El, Key, ScrollSpec, TextEdit, Tx};

use crate::domain::{Note, NoteId, NoteSpace, Settings};
use crate::engine::keyword::parse_header;
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::ui_text_style;
use crate::ui::scrollbar::{scrollbar_colors_for_theme, with_vertical_scrollbar};
use crate::ui::theme::{contrast_ink, hex_to_color, ThemePalette};
use crate::ui::{MOD_GLYPH, SHIFT_GLYPH};

pub const SEARCH_INPUT_KEY: &str = "search-pane-query";

#[derive(Clone, Debug, Default)]
pub struct SearchPaneState {
    pub open: bool,
    pub query_edit: TextEdit,
    pub show_slotted: bool,
    pub selected_idx: usize,
    pub select_mode: bool,
    pub selected_ids: HashSet<NoteId>,
}

impl SearchPaneState {
    pub fn open_pane(&mut self, show_slotted: bool) {
        self.open = true;
        self.show_slotted = show_slotted;
        self.selected_idx = 0;
        if self.show_slotted {
            self.select_mode = false;
            self.selected_ids.clear();
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.select_mode = false;
        self.selected_ids.clear();
    }

    pub fn query(&self) -> &str {
        &self.query_edit.text
    }

    pub fn filtered_notes<'a>(&self, ephemeral: &'a [Note], slotted: &'a [Note]) -> Vec<&'a Note> {
        let source: &[Note] = if self.show_slotted { slotted } else { ephemeral };
        let trimmed = self.query_edit.text.trim();
        if trimmed.is_empty() {
            return source.iter().collect();
        }

        let mut matchers: Vec<QueryTokenMatcher> = trimmed
            .split_whitespace()
            .map(QueryTokenMatcher::new)
            .collect();
        // Check longest tokens first so non-matching notes are rejected fastest.
        matchers.sort_unstable_by_key(|a| std::cmp::Reverse(a.needle_len()));

        let mut title_all = Vec::new();
        let mut title_any = Vec::new();
        let mut body_only = Vec::new();

        for note in source {
            if !matchers.iter().all(|m| m.matches(&note.content)) {
                continue;
            }
            let title = first_non_empty_line(&note.content);
            let title_hits = matchers.iter().filter(|m| m.matches(title)).count();
            if title_hits == matchers.len() {
                title_all.push(note);
            } else if title_hits > 0 {
                title_any.push(note);
            } else {
                body_only.push(note);
            }
        }

        title_all.extend(title_any);
        title_all.extend(body_only);
        title_all
    }
}

enum QueryTokenMatcher {
    AsciiSwar {
        needle_lower: Vec<u8>,
        idx0: usize,
        idx1: usize,
        b0: u8,
        b1: u8,
        or_mask0: u64,
        or_mask1: u64,
        splat0: u64,
        splat1: u64,
    },
    Unicode(String),
}

fn byte_rarity_rank(b: u8) -> u8 {
    match b {
        b'a'..=b'z' => match b {
            b'q' | b'z' | b'x' | b'j' => 10,
            b'k' | b'v' | b'b' | b'p' => 20,
            b'y' | b'g' | b'f' | b'w' => 30,
            b'm' | b'u' | b'c' | b'l' => 40,
            b'd' | b'r' | b'h' | b's' => 50,
            _ => 60,
        },
        b' ' => 70,
        _ => 5,
    }
}

impl QueryTokenMatcher {
    fn new(token: &str) -> Self {
        if token.is_ascii() {
            let needle_lower: Vec<u8> = token.bytes().map(|b| b.to_ascii_lowercase()).collect();
            let mut ranked: Vec<(usize, u8)> = needle_lower.iter().copied().enumerate().collect();
            ranked.sort_by_key(|&(_, b)| byte_rarity_rank(b));
            let (idx0, b0) = ranked.first().copied().unwrap_or((0, 0));
            let (idx1, b1) = ranked
                .iter()
                .copied()
                .find(|&(idx, _)| idx != idx0)
                .unwrap_or((idx0, b0));
            let or_mask0 = if b0.is_ascii_lowercase() {
                0x2020_2020_2020_2020
            } else {
                0
            };
            let or_mask1 = if b1.is_ascii_lowercase() {
                0x2020_2020_2020_2020
            } else {
                0
            };
            let splat0 = u64::from(b0) * 0x0101_0101_0101_0101;
            let splat1 = u64::from(b1) * 0x0101_0101_0101_0101;
            Self::AsciiSwar {
                needle_lower,
                idx0,
                idx1,
                b0,
                b1,
                or_mask0,
                or_mask1,
                splat0,
                splat1,
            }
        } else {
            Self::Unicode(token.to_lowercase())
        }
    }

    fn needle_len(&self) -> usize {
        match self {
            Self::AsciiSwar { needle_lower, .. } => needle_lower.len(),
            Self::Unicode(s) => s.len(),
        }
    }

    #[inline]
    fn matches(&self, haystack: &str) -> bool {
        match self {
            Self::AsciiSwar {
                needle_lower,
                idx0,
                idx1,
                b0,
                b1,
                or_mask0,
                or_mask1,
                splat0,
                splat1,
            } => {
                let hb = haystack.as_bytes();
                let m = needle_lower.len();
                if m == 0 {
                    return true;
                }
                if m > hb.len() {
                    return false;
                }
                let search_len = hb.len() - m + 1;
                let s0 = &hb[*idx0..*idx0 + search_len];
                let s1 = &hb[*idx1..*idx1 + search_len];
                let mut offset = 0usize;

                while offset + 8 <= search_len {
                    let c0 = u64::from_le_bytes(s0[offset..offset + 8].try_into().unwrap());
                    let c1 = u64::from_le_bytes(s1[offset..offset + 8].try_into().unwrap());
                    let x0 = (c0 | *or_mask0) ^ *splat0;
                    let x1 = (c1 | *or_mask1) ^ *splat1;
                    let m0 = x0.wrapping_sub(0x0101_0101_0101_0101) & !x0 & 0x8080_8080_8080_8080;
                    let m1 = x1.wrapping_sub(0x0101_0101_0101_0101) & !x1 & 0x8080_8080_8080_8080;
                    let mut mask = m0 & m1;
                    while mask != 0 {
                        let byte_pos = (mask.trailing_zeros() / 8) as usize;
                        let start = offset + byte_pos;
                        if hb[start..start + m].eq_ignore_ascii_case(needle_lower) {
                            return true;
                        }
                        mask &= mask - 1;
                    }
                    offset += 8;
                }

                let m0_byte = (*or_mask0 & 0xFF) as u8;
                let m1_byte = (*or_mask1 & 0xFF) as u8;
                while offset < search_len {
                    if (s0[offset] | m0_byte) == *b0
                        && (s1[offset] | m1_byte) == *b1
                        && hb[offset..offset + m].eq_ignore_ascii_case(needle_lower)
                    {
                        return true;
                    }
                    offset += 1;
                }
                false
            }
            Self::Unicode(needle_lower) => haystack.to_lowercase().contains(needle_lower),
        }
    }
}

fn first_non_empty_line(content: &str) -> &str {
    content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

fn format_relative_time(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = now.signed_duration_since(ts).num_seconds().max(0);
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else if secs < 86_400 * 30 {
        format!("{}d ago", secs / 86_400)
    } else {
        ts.format("%b %d").to_string()
    }
}

fn format_preview_line(line: &str) -> String {
    if let Some(rest) = line.strip_prefix("![") {
        if let Some(close_bracket) = rest.find("](") {
            if rest[close_bracket + 2..].ends_with(')') {
                let alt = rest[..close_bracket].trim();
                return if alt.is_empty() {
                    "[Image]".to_owned()
                } else {
                    format!("[Image: {alt}]")
                };
            }
        }
    }
    if let Some(rest) = line.strip_prefix("- ") {
        format!("• {rest}")
    } else {
        line.to_owned()
    }
}

fn truncate_at_word_boundary(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let byte_limit = s
        .char_indices()
        .nth(max_chars)
        .map_or(s.len(), |(idx, _)| idx);
    let slice = &s[..byte_limit];
    let cut = slice
        .rfind(char::is_whitespace)
        .filter(|&ws| ws >= byte_limit / 2)
        .unwrap_or(byte_limit);
    let trimmed = slice[..cut].trim_end_matches(|c: char| c.is_whitespace() || c == '·' || c == ',');
    format!("{trimmed}…")
}

fn note_title_and_preview(note: &Note) -> (String, String) {
    let mut lines = note.content.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    let title = if first.is_empty() {
        match note.space {
            NoteSpace::Ephemeral => "(Empty note)".to_owned(),
            NoteSpace::Slotted(slot) => slot.default_title().to_owned(),
        }
    } else {
        truncate_at_word_boundary(&format_preview_line(first), 100)
    };
    let joined = lines
        .take(3)
        .enumerate()
        .map(|(i, line)| {
            let formatted = format_preview_line(line);
            if i > 0 {
                formatted
                    .strip_prefix("• ")
                    .map(str::to_owned)
                    .unwrap_or(formatted)
            } else {
                formatted
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let preview = truncate_at_word_boundary(&joined, 140);
    (title, preview)
}

pub fn view_search_pane(
    ephemeral: &[Note],
    slotted: &[Note],
    settings: &Settings,
    theme: &ThemePalette,
    state: &SearchPaneState,
    win_w: f32,
    win_h: f32,
) -> Option<El> {
    if !state.open {
        return None;
    }

    let compact = win_w < 520.0 || win_h < 360.0;
    let pad = if compact { 10.0 } else { 16.0 };
    let panel_w = (win_w - pad * 2.0).clamp(280.0, 560.0);
    let panel_h = (win_h - pad * 2.0).clamp(220.0, 480.0);

    let filtered = state.filtered_notes(ephemeral, slotted);
    let selected_idx = if filtered.is_empty() {
        0
    } else {
        state.selected_idx.min(filtered.len() - 1)
    };

    let bg = hex_to_color(&theme.background);
    let fade = hex_to_color(&theme.background_fade);
    let border = hex_to_color(&theme.type_hyper_light);
    let fg = hex_to_color(&theme.type_main);
    let subtle = hex_to_color(&theme.type_subtle);
    let meta_fg = hex_to_color(&theme.type_subtle_plus);
    let accent = hex_to_color(&theme.accent2_main);
    let accent_ink = contrast_ink(accent);
    let now = Utc::now();

    let scrim = if theme.is_dark_theme {
        Color::srgba_u8(0, 0, 0, 205)
    } else {
        Color::srgba_u8(20, 18, 16, 155)
    };

    let pill_btn = |key: &str, label: &str, active: bool| {
        el()
            .key(key)
            .role("button")
            .label(label)
            .shrink_by(0.0)
            .px(if compact { 7.0 } else { 9.0 })
            .h(26.0)
            .center()
            .radius(6.0)
            .fill(if active { accent } else { fade })
            .border(1.0, if active { accent } else { border })
            .hover(if active {
                accent.brightness(1.06)
            } else {
                accent.alpha(0.14)
            })
            .cursor(Cursor::Pointer)
            .child(
                text(label)
                    .font(ui_text_style(if compact { 11.0 } else { 11.5 }, active))
                    .color(if active { accent_ink } else { fg }),
            )
    };

    let search_input = text_input(&state.query_edit, ui_text_style(13.0, false).mono())
        .key(SEARCH_INPUT_KEY)
        .label("Search notes")
        .single_line()
        .placeholder("Search notes...", meta_fg.alpha(0.85))
        .color(fg)
        .caret(accent, accent.alpha(0.28))
        .grow(1.0)
        .min_w(if compact { 80.0 } else { 120.0 })
        .h(28.0)
        .px(if compact { 8.0 } else { 10.0 })
        .py(4.0)
        .radius(6.0)
        .fill(fade)
        .border(1.5, accent.alpha(0.82))
        .on_edit(|s: &mut RustNotesApp| &mut s.search_pane.query_edit)
        .on_input_change(|s: &mut RustNotesApp, _| {
            s.search_pane.selected_idx = 0;
        });

    let view_toggle_label = if settings.search_card_view {
        "Switch to List view (Grid active)"
    } else {
        "Switch to Grid view (List active)"
    };
    let view_seg = |label: &str, is_active: bool| {
        el()
            .px(if compact { 5.0 } else { 7.0 })
            .h(20.0)
            .center()
            .radius(4.0)
            .fill(if is_active {
                accent
            } else {
                Color::TRANSPARENT
            })
            .child(
                text(label)
                    .font(ui_text_style(if compact { 10.5 } else { 11.0 }, is_active))
                    .color(if is_active { accent_ink } else { meta_fg }),
            )
    };
    let view_toggle_btn = row()
        .key("search-view-toggle")
        .role("button")
        .label(view_toggle_label)
        .shrink_by(0.0)
        .h(26.0)
        .px(2.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .fill(fade)
        .border(1.0, accent.alpha(0.55))
        .hover(accent.alpha(0.14))
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut RustNotesApp| {
            s.settings.search_card_view = !s.settings.search_card_view;
            s.save_settings();
        })
        .child(view_seg("List", !settings.search_card_view))
        .child(view_seg("Grid", settings.search_card_view));

    let mut top_row = row()
        .key("search-top-row")
        .w_full()
        .gap(6.0)
        .items_center()
        .child(search_input)
        .child(
            pill_btn(
                "search-space-toggle",
                if state.show_slotted { "Slotted" } else { "Ephemeral" },
                state.show_slotted,
            )
            .on_press(|s: &mut RustNotesApp| {
                s.search_pane.show_slotted = !s.search_pane.show_slotted;
                s.search_pane.selected_idx = 0;
                if s.search_pane.show_slotted {
                    s.search_pane.select_mode = false;
                    s.search_pane.selected_ids.clear();
                }
            }),
        )
        .child(view_toggle_btn);

    if !state.show_slotted {
        top_row = top_row.child(
            pill_btn("search-select-toggle", "Select", state.select_mode).on_press(
                |s: &mut RustNotesApp| {
                    s.search_pane.select_mode = !s.search_pane.select_mode;
                    if !s.search_pane.select_mode {
                        s.search_pane.selected_ids.clear();
                    }
                },
            ),
        );
    }

    let mut modal_children = vec![top_row];

    // Multi-select bulk bar
    if state.select_mode && !state.show_slotted {
        let count = state.selected_ids.len();
        let bulk = row()
            .key("search-bulk-bar")
            .w_full()
            .gap(8.0)
            .items_center()
            .justify_between()
            .px(8.0)
            .py(5.0)
            .radius(6.0)
            .fill(fade)
            .child(
                text(format!("{count} selected"))
                    .font(ui_text_style(11.5, true))
                    .color(subtle),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        pill_btn("search-bulk-promote", "Promote", false).on_press(
                            |s: &mut RustNotesApp, tx: &mut Tx| {
                                let ids: Vec<NoteId> =
                                    s.search_pane.selected_ids.iter().cloned().collect();
                                if !ids.is_empty() {
                                    let _ = s.store.promote_many_to_front(&ids);
                                    s.reload_notes();
                                    s.mark_local_sync_dirty();
                                    s.search_pane.selected_ids.clear();
                                    s.search_pane.select_mode = false;
                                    s.show_toast("Promoted selected notes", tx.t());
                                }
                            },
                        ),
                    )
                    .child(
                        pill_btn("search-bulk-delete", "Delete to Void", false).on_press(
                            |s: &mut RustNotesApp, tx: &mut Tx| {
                                let ids: Vec<NoteId> =
                                    s.search_pane.selected_ids.iter().cloned().collect();
                                if !ids.is_empty() {
                                    let _ = s.store.delete_many_to_void(&ids);
                                    s.reload_notes();
                                    s.mark_local_sync_dirty();
                                    s.search_pane.selected_ids.clear();
                                    s.search_pane.select_mode = false;
                                    s.show_toast("Moved selected notes to The Void", tx.t());
                                }
                            },
                        ),
                    ),
            );
        modal_children.push(bulk);
    }

    // Results list or grid
    let mut results_container = if settings.search_card_view {
        row()
            .key("search-results-grid")
            .w_full()
            .flex_wrap()
            .gap(8.0)
    } else {
        col().key("search-results-list").w_full().gap(5.0)
    };

    if filtered.is_empty() {
        let q = state.query_edit.text.trim().to_owned();
        let mut empty_col = col()
            .key("search-empty")
            .w_full()
            .py(32.0)
            .items_center()
            .gap(10.0)
            .child(
                text("No matching notes")
                    .font(ui_text_style(13.0, false))
                    .color(subtle),
            );
        if !q.is_empty() {
            let q_clone = q.clone();
            empty_col = empty_col.child(
                pill_btn("search-create-query", &format!("Create note \"{q}\""), true).on_press(
                    move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.create_note_from_search(&q_clone, tx);
                    },
                ),
            );
        }
        results_container = col().key("search-empty-wrap").w_full().child(empty_col);
    } else {
        for (idx, note) in filtered.iter().enumerate() {
            let is_sel = idx == selected_idx;
            let is_checked = state.selected_ids.contains(&note.id);
            let (title, preview) = note_title_and_preview(note);
            let header = parse_header(&note.content, settings);
            let rel = format_relative_time(note.updated_at, now);
            let id_open = note.id.clone();
            let id_del = note.id.clone();
            let select_mode = state.select_mode;

            let row_bg = if is_sel {
                accent.alpha(0.14)
            } else {
                fade
            };
            let row_border = if is_sel { accent } else { border };

            let mut badge_row = row().gap(6.0).items_center();
            if select_mode {
                badge_row = badge_row.child(
                    text(if is_checked { "☑" } else { "☐" })
                        .font(ui_text_style(12.5, false))
                        .color(if is_checked { accent } else { subtle }),
                );
            }
            if let NoteSpace::Slotted(slot) = note.space {
                badge_row = badge_row.child(
                    text(format!("{} {}", slot.get() + 1, slot.planet_name()))
                        .font(ui_text_style(10.5, true).mono())
                        .color(accent),
                );
            } else if let Some(kind) = header.kind {
                let k_color = theme.accent_for_keyword(kind);
                let kw_name = settings.keyword_aliases.primary_for(kind).unwrap_or("note");
                badge_row = badge_row.child(
                    el()
                        .px(5.0)
                        .py(1.0)
                        .radius(4.0)
                        .fill(k_color.alpha(0.16))
                        .child(
                            text(kw_name)
                                .font(ui_text_style(10.0, true).mono())
                                .color(k_color),
                        ),
                );
            }

            let mut item_el = col()
                .key(format!("search-item-{}", note.id.as_str()))
                .role("button")
                .label(title.clone())
                .px(10.0)
                .py(8.0)
                .gap(3.0)
                .radius(8.0)
                .fill(row_bg)
                .border(1.0, row_border)
                .hover(accent.alpha(0.18))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    if select_mode {
                        if !s.search_pane.selected_ids.remove(&id_open) {
                            s.search_pane.selected_ids.insert(id_open.clone());
                        }
                    } else {
                        s.search_pane.close();
                        s.open_note_by_id(&id_open);
                        s.focus_active_editor(tx);
                    }
                });

            if settings.search_card_view {
                item_el = item_el.w(166.0).h(94.0).justify_between();
            } else {
                item_el = item_el.w_full();
            }

            let top_gap = if settings.search_card_view { 4.0 } else { 8.0 };
            let mut top_line = row()
                .w_full()
                .gap(top_gap)
                .items_center()
                .justify_between()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(top_gap)
                        .items_center()
                        .child(badge_row)
                        .child(
                            text(title)
                                .font(ui_text_style(12.5, true).mono())
                                .color(fg)
                                .truncate(),
                        ),
                );

            if !settings.search_card_view {
                top_line = top_line.child(
                    row()
                        .gap(top_gap)
                        .items_center()
                        .child(
                            text(rel.clone())
                                .font(ui_text_style(10.5, false).mono())
                                .color(meta_fg),
                        ),
                );
            }

            if !state.show_slotted && !select_mode {
                top_line = top_line.child(
                    el()
                        .key(format!("search-del-{}", note.id.as_str()))
                        .role("button")
                        .label("Delete note")
                        .size(24.0, 24.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(5.0)
                        .hover(Color::srgba_u8(210, 70, 70, 50))
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                            delete_ephemeral_in_search(s, &id_del, tx.t());
                        })
                        .child(text("×").font(ui_text_style(13.0, true)).color(meta_fg)),
                );
            }

            if settings.search_card_view {
                let mut card_top = col().w_full().gap(4.0).child(top_line);
                if !preview.is_empty() {
                    card_top = card_top.child(
                        text(preview)
                            .font(ui_text_style(11.0, false).mono())
                            .color(meta_fg)
                            .truncate(),
                    );
                }
                item_el = item_el.child(card_top).child(
                    text(rel)
                        .font(ui_text_style(10.0, false).mono())
                        .color(meta_fg),
                );
            } else {
                item_el = item_el.child(top_line);
                if !preview.is_empty() {
                    item_el = item_el.child(
                        text(preview)
                            .font(ui_text_style(11.0, false).mono())
                            .color(meta_fg)
                            .truncate(),
                    );
                }
            }

            results_container = results_container.child(item_el);
        }
    }

    let (sb_thumb, sb_track) = scrollbar_colors_for_theme(theme);
    let scroll = with_vertical_scrollbar(
        "search-scroll",
        col()
            .key("search-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(results_container),
        sb_thumb,
        sb_track,
        14.0,
    );

    modal_children.push(scroll);

    let hint_text = if win_w < 520.0 {
        format!("↵ Open · {MOD_GLYPH}D Del · Esc")
    } else {
        format!(
            "↑/↓ move · ↵ open · {SHIFT_GLYPH}↵ promote · {MOD_GLYPH}D delete · {MOD_GLYPH}T swap · Esc"
        )
    };
    let footer = row()
        .key("search-footer")
        .w_full()
        .justify_between()
        .items_center()
        .pt(4.0)
        .child(
            text(hint_text)
                .font(ui_text_style(10.5, false))
                .color(meta_fg)
                .truncate(),
        );
    modal_children.push(footer);

    let mut panel = col()
        .key("search-pane-modal")
        .role("dialog")
        .label("Search notes")
        .w(panel_w)
        .h(panel_h)
        .max_w_frac(1.0)
        .max_h_frac(1.0)
        .padding(if compact { 10.0 } else { 14.0 })
        .gap(if compact { 8.0 } else { 10.0 })
        .radius(12.0)
        .fill(bg)
        .border(1.0, border)
        .shadow(10.0, 26.0, Color::srgba_u8(0, 0, 0, 115))
        .clip_rounded(12.0)
        .on_press(|_: &mut RustNotesApp| {});

    for child in modal_children {
        panel = panel.child(child);
    }

    Some(
        el()
            .key("search-pane-backdrop")
            .label("Close modal")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .w_full()
            .h_full()
            .padding(pad)
            .center()
            .fill(scrim)
            .backdrop_blur(4.0)
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.search_pane.close();
                s.focus_active_editor(tx);
            })
            .child(panel),
    )
}

fn delete_ephemeral_in_search(s: &mut RustNotesApp, id: &NoteId, now_secs: f64) {
    s.delete_ephemeral_note(id);
    s.show_toast("Moved note to The Void", now_secs);
    let next_len = s
        .search_pane
        .filtered_notes(&s.ephemeral, &s.slotted)
        .len();
    s.search_pane.selected_idx = if next_len == 0 {
        0
    } else {
        s.search_pane.selected_idx.min(next_len - 1)
    };
}

pub fn handle_search_pane_key(
    s: &mut RustNotesApp,
    ev: &rune::KeyEvent,
    tx: &mut rune::Tx,
) -> bool {
    if ev.is_command('t') {
        s.search_pane.show_slotted = !s.search_pane.show_slotted;
        s.search_pane.selected_idx = 0;
        if s.search_pane.show_slotted {
            s.search_pane.select_mode = false;
            s.search_pane.selected_ids.clear();
        }
        return true;
    }

    let filtered_ids: Vec<NoteId> = s
        .search_pane
        .filtered_notes(&s.ephemeral, &s.slotted)
        .into_iter()
        .map(|n| n.id.clone())
        .collect();

    if ev.is_command('d') && !ev.mods.shift && !s.search_pane.show_slotted {
        if let Some(target_id) = filtered_ids
            .get(
                s.search_pane
                    .selected_idx
                    .min(filtered_ids.len().saturating_sub(1)),
            )
            .cloned()
        {
            delete_ephemeral_in_search(s, &target_id, tx.t());
        }
        return true;
    }

    match ev.key {
        Key::Escape => {
            if !s.search_pane.query_edit.text.is_empty() {
                s.search_pane.query_edit.replace_text("");
                s.search_pane.selected_idx = 0;
            } else if s.search_pane.select_mode {
                s.search_pane.select_mode = false;
                s.search_pane.selected_ids.clear();
            } else {
                s.search_pane.close();
                s.focus_active_editor(tx);
            }
            true
        }
        Key::Down => {
            if !filtered_ids.is_empty() {
                s.search_pane.selected_idx =
                    (s.search_pane.selected_idx + 1).min(filtered_ids.len() - 1);
            }
            true
        }
        Key::Up => {
            s.search_pane.selected_idx = s.search_pane.selected_idx.saturating_sub(1);
            true
        }
        Key::Enter => {
            if filtered_ids.is_empty() {
                let q = s.search_pane.query_edit.text.trim().to_owned();
                if !q.is_empty() {
                    s.create_note_from_search(&q, tx);
                }
            } else if let Some(target_id) = filtered_ids.get(s.search_pane.selected_idx) {
                if ev.mods.shift && !s.search_pane.show_slotted {
                    let _ = s.store.promote_to_front(target_id);
                    s.reload_notes();
                    s.mark_local_sync_dirty();
                    s.show_toast("Promoted note to front", tx.t());
                } else {
                    let id = target_id.clone();
                    s.search_pane.close();
                    s.open_note_by_id(&id);
                    s.focus_active_editor(tx);
                }
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SlotIndex;

    fn make_note(id: &str, content: &str, space: NoteSpace) -> Note {
        let now = Utc::now();
        Note {
            id: NoteId(id.to_owned()),
            space,
            content: content.to_owned(),
            stack_order: 1,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn filtered_notes_ranks_title_above_body_and_supports_multi_word() {
        let ephemeral = vec![
            make_note(
                "body-only",
                "Weekly Sync\nDiscussed quantum compiler latency in detail",
                NoteSpace::Ephemeral,
            ),
            make_note(
                "title-one",
                "Quantum Roadmap\nTracking compiler latency improvements",
                NoteSpace::Ephemeral,
            ),
            make_note(
                "title-both",
                "\n\nQuantum Compiler Architecture\nZero-copy arenas and latency",
                NoteSpace::Ephemeral,
            ),
            make_note(
                "unicode",
                "Café Menu\nEspresso and croissants",
                NoteSpace::Ephemeral,
            ),
        ];
        let slotted = vec![make_note(
            "slot-0",
            "Zeus\nAlpha-420 launchpad",
            NoteSpace::Slotted(SlotIndex::ALL[0]),
        )];

        let mut pane = SearchPaneState::default();

        // Empty query returns all notes in original order
        let all = pane.filtered_notes(&ephemeral, &slotted);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].id.as_str(), "body-only");

        // Multi-word query ranks: all-in-title > any-in-title > body-only
        pane.query_edit.replace_text("QUANTUM compil");
        let hits = pane.filtered_notes(&ephemeral, &slotted);
        let ids: Vec<&str> = hits.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["title-both", "title-one", "body-only"]);

        // Multi-word non-contiguous query
        pane.query_edit.replace_text("quantum latency");
        let hits = pane.filtered_notes(&ephemeral, &slotted);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].id.as_str(), "title-one");

        // Single-char ASCII query
        pane.query_edit.replace_text("q");
        assert_eq!(pane.filtered_notes(&ephemeral, &slotted).len(), 3);

        // Non-ASCII case-insensitive query
        pane.query_edit.replace_text("CAFÉ");
        let hits = pane.filtered_notes(&ephemeral, &slotted);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id.as_str(), "unicode");

        // Slotted space search
        pane.show_slotted = true;
        pane.query_edit.replace_text("alpha-420");
        let hits = pane.filtered_notes(&ephemeral, &slotted);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id.as_str(), "slot-0");
    }

    #[test]
    fn note_title_and_preview_truncates_at_word_boundary_with_ellipsis() {
        let bullet_note = make_note(
            "b1",
            "Lesly\n- I would consider her one of the strongest engineers on the team\n- A little power play during design review",
            NoteSpace::Ephemeral,
        );
        let (title, preview) = note_title_and_preview(&bullet_note);
        assert_eq!(title, "Lesly");
        assert!(preview.contains("strongest engineers on the team"));
        assert!(!preview.contains("· •"));

        let very_long = make_note(
            "b2",
            "Title\nwordone wordtwo wordthree wordfour wordfive wordsix wordseven wordeight wordnine wordten wordeleven wordtwelve wordthirteen wordfourteen wordfifteen wordsixteen wordseventeen",
            NoteSpace::Ephemeral,
        );
        let (_, long_preview) = note_title_and_preview(&very_long);
        assert!(long_preview.ends_with('…'));
        assert!(long_preview.chars().count() <= 141);
        assert!(!long_preview.ends_with(" …"));
    }
}
