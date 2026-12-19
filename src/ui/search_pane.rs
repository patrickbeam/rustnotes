use std::collections::HashSet;

use chrono::{DateTime, Utc};
use rune::{col, el, row, text, text_input, Color, Cursor, El, Key, ScrollSpec, TextEdit, Tx};

use crate::domain::{Note, NoteId, NoteSpace, Settings};
use crate::engine::keyword::parse_header;
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::ui_text_style;
use crate::ui::theme::{hex_to_color, ThemePalette};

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
        let needle = self.query_edit.text.trim().to_lowercase();
        if needle.is_empty() {
            source.iter().collect()
        } else {
            source
                .iter()
                .filter(|n| n.content.to_lowercase().contains(&needle))
                .collect()
        }
    }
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

fn note_title_and_preview(note: &Note) -> (String, String) {
    let mut lines = note.content.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    let title = if first.is_empty() {
        match note.space {
            NoteSpace::Ephemeral => "(Empty note)".to_owned(),
            NoteSpace::Slotted(slot) => slot.default_title().to_owned(),
        }
    } else {
        format_preview_line(first).chars().take(54).collect()
    };
    let preview: String = lines
        .take(2)
        .map(format_preview_line)
        .collect::<Vec<_>>()
        .join(" · ")
        .chars()
        .take(48)
        .collect();
    (title, preview)
}

pub fn view_search_pane(
    ephemeral: &[Note],
    slotted: &[Note],
    settings: &Settings,
    theme: &ThemePalette,
    state: &SearchPaneState,
) -> Option<El> {
    if !state.open {
        return None;
    }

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
    let light = hex_to_color(&theme.type_light);
    let accent = hex_to_color(&theme.accent2_main);
    let now = Utc::now();

    let scrim = if theme.is_dark_theme {
        Color::srgba_u8(0, 0, 0, 130)
    } else {
        Color::srgba_u8(24, 20, 16, 75)
    };

    let pill_btn = |key: &str, label: &str, active: bool| {
        el()
            .key(key)
            .role("button")
            .label(label)
            .px(9.0)
            .h(26.0)
            .center()
            .radius(6.0)
            .fill(if active { accent.alpha(0.22) } else { fade })
            .border(1.0, if active { accent } else { border })
            .hover(accent.alpha(0.14))
            .cursor(Cursor::Pointer)
            .child(
                text(label)
                    .font(ui_text_style(11.5, active))
                    .color(if active { accent } else { fg }),
            )
    };

    let search_input = text_input(&state.query_edit, ui_text_style(13.0, false).mono())
        .key(SEARCH_INPUT_KEY)
        .label("Search notes")
        .single_line()
        .placeholder("Search notes...", light)
        .color(fg)
        .caret(accent, accent.alpha(0.28))
        .grow(1.0)
        .min_w(120.0)
        .h(28.0)
        .px(10.0)
        .py(4.0)
        .radius(6.0)
        .fill(fade)
        .border(1.0, border)
        .on_edit(|s: &mut RustNotesApp| &mut s.search_pane.query_edit)
        .on_input_change(|s: &mut RustNotesApp, _| {
            s.search_pane.selected_idx = 0;
        });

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
        .child(
            pill_btn(
                "search-view-toggle",
                if settings.search_card_view { "Grid" } else { "List" },
                settings.search_card_view,
            )
            .on_press(|s: &mut RustNotesApp| {
                s.settings.search_card_view = !s.settings.search_card_view;
                s.save_settings();
            }),
        );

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

            let top_gap = if settings.search_card_view { 4.0 } else { 6.0 };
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
                                .color(light),
                        ),
                );
            }

            if !state.show_slotted && !select_mode {
                top_line = top_line.child(
                    el()
                        .key(format!("search-del-{}", note.id.as_str()))
                        .role("button")
                        .label("Delete note")
                        .px(if settings.search_card_view { 4.0 } else { 5.0 })
                        .py(1.0)
                        .radius(4.0)
                        .hover(Color::srgba_u8(210, 70, 70, 50))
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                            delete_ephemeral_in_search(s, &id_del, tx.t());
                        })
                        .child(text("×").font(ui_text_style(12.0, true)).color(subtle)),
                );
            }

            if settings.search_card_view {
                let mut card_top = col().w_full().gap(4.0).child(top_line);
                if !preview.is_empty() {
                    card_top = card_top.child(
                        text(preview)
                            .font(ui_text_style(11.0, false).mono())
                            .color(subtle)
                            .truncate(),
                    );
                }
                item_el = item_el.child(card_top).child(
                    text(rel)
                        .font(ui_text_style(10.0, false).mono())
                        .color(light),
                );
            } else {
                item_el = item_el.child(top_line);
                if !preview.is_empty() {
                    item_el = item_el.child(
                        text(preview)
                            .font(ui_text_style(11.0, false).mono())
                            .color(subtle)
                            .truncate(),
                    );
                }
            }

            results_container = results_container.child(item_el);
        }
    }

    let scroll = col()
        .key("search-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(results_container);

    modal_children.push(scroll);

    let footer = row()
        .key("search-footer")
        .w_full()
        .justify_between()
        .items_center()
        .pt(4.0)
        .child(
            text("↑/↓ move · Enter open · Shift+Enter promote · Cmd+D delete · Cmd+T swap · Esc")
                .font(ui_text_style(10.5, false))
                .color(light)
                .truncate(),
        );
    modal_children.push(footer);

    let mut panel = col()
        .key("search-pane-modal")
        .w(540.0)
        .h(460.0)
        .max_w_frac(1.0)
        .max_h_frac(1.0)
        .padding(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(bg)
        .border(1.0, border)
        .shadow(10.0, 26.0, Color::srgba_u8(0, 0, 0, 100))
        .on_press(|_: &mut RustNotesApp| {});

    for child in modal_children {
        panel = panel.child(child);
    }

    Some(
        el()
            .key("search-pane-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .pt(40.0)
            .pb(16.0)
            .px(16.0)
            .center()
            .fill(scrim)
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
