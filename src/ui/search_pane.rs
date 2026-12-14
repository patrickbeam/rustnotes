use std::collections::HashSet;

use chrono::{DateTime, Utc};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Key, Layout, Margin, Order, RichText, Sense, Stroke,
    Vec2,
};

use crate::domain::{Note, NoteId, NoteSpace, Settings};
use crate::engine::keyword::parse_header;
use crate::ui::pointer_pressed_outside;
use crate::ui::theme::{hex_to_color32, ThemePalette};

#[derive(Clone, Debug, Default)]
pub struct SearchPaneState {
    pub query: String,
    pub show_slotted: bool,
    pub selected_idx: usize,
    pub select_mode: bool,
    pub selected_ids: HashSet<NoteId>,
    pub dragging_id: Option<NoteId>,
    pub focus_input: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchPaneAction {
    None,
    OpenNote(NoteId),
    CreateFromQuery(String),
    PromoteNote(NoteId),
    DeleteNote(NoteId),
    PromoteSelected(Vec<NoteId>),
    DeleteSelected(Vec<NoteId>),
    ReorderEphemeral(Vec<NoteId>),
    ToggleCardView,
}

impl SearchPaneState {
    pub fn prepare_open(&mut self, show_slotted: bool) {
        self.show_slotted = show_slotted;
        self.selected_idx = 0;
        self.focus_input = true;
        if self.show_slotted {
            self.select_mode = false;
            self.selected_ids.clear();
        }
    }

    pub fn clear_transient(&mut self) {
        self.select_mode = false;
        self.selected_ids.clear();
        self.dragging_id = None;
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

fn note_title_and_preview(note: &Note) -> (String, String) {
    let mut lines = note.content.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    let title = if first.is_empty() {
        match note.space {
            NoteSpace::Ephemeral => "(Empty note)".to_owned(),
            NoteSpace::Slotted(slot) => slot.default_title().to_owned(),
        }
    } else {
        first.chars().take(54).collect()
    };
    let preview: String = lines
        .take(2)
        .collect::<Vec<_>>()
        .join(" · ")
        .chars()
        .take(44)
        .collect();
    (title, preview)
}

pub fn render_search_pane(
    ctx: &egui::Context,
    ephemeral: &[Note],
    slotted: &[Note],
    settings: &Settings,
    theme: &ThemePalette,
    state: &mut SearchPaneState,
    opened_this_frame: bool,
) -> (SearchPaneAction, bool) {
    let mut action = SearchPaneAction::None;
    let mut closed = false;

    let source: &[Note] = if state.show_slotted { slotted } else { ephemeral };
    let needle = state.query.trim().to_lowercase();
    let filtered: Vec<&Note> = if needle.is_empty() {
        source.iter().collect()
    } else {
        source
            .iter()
            .filter(|n| n.content.to_lowercase().contains(&needle))
            .collect()
    };

    if filtered.is_empty() {
        state.selected_idx = 0;
    } else if state.selected_idx >= filtered.len() {
        state.selected_idx = filtered.len() - 1;
    }

    // Keyboard navigation while search pane is open
    let ctrl = ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
    let shift = ctx.input(|i| i.modifiers.shift);

    if ctrl && ctx.input(|i| i.key_pressed(Key::T)) {
        state.show_slotted = !state.show_slotted;
        state.selected_idx = 0;
        if state.show_slotted {
            state.select_mode = false;
            state.selected_ids.clear();
        }
    }

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        if !state.query.is_empty() {
            state.query.clear();
            state.selected_idx = 0;
            state.focus_input = true;
            return (SearchPaneAction::None, false);
        } else if state.select_mode {
            state.select_mode = false;
            state.selected_ids.clear();
            return (SearchPaneAction::None, false);
        } else {
            state.clear_transient();
            return (SearchPaneAction::None, true);
        }
    }

    if ctx.input(|i| i.key_pressed(Key::ArrowDown)) && !filtered.is_empty() {
        state.selected_idx = (state.selected_idx + 1).min(filtered.len() - 1);
    }
    if ctx.input(|i| i.key_pressed(Key::ArrowUp)) && !filtered.is_empty() {
        state.selected_idx = state.selected_idx.saturating_sub(1);
    }
    if ctx.input(|i| i.key_pressed(Key::Enter)) {
        if filtered.is_empty() {
            if !state.query.trim().is_empty() {
                let q = state.query.trim().to_owned();
                state.clear_transient();
                return (SearchPaneAction::CreateFromQuery(q), true);
            }
        } else if let Some(target) = filtered.get(state.selected_idx) {
            if shift && !state.show_slotted {
                action = SearchPaneAction::PromoteNote(target.id.clone());
            } else {
                let id = target.id.clone();
                state.clear_transient();
                return (SearchPaneAction::OpenNote(id), true);
            }
        }
    }

    let screen = ctx.screen_rect();
    let modal_w = (screen.width() - 32.0).clamp(320.0, 560.0);
    let modal_h = (screen.height() - 60.0).clamp(280.0, 520.0);

    egui::Area::new(egui::Id::new("search_pane_backdrop"))
        .fixed_pos(screen.min)
        .order(Order::Middle)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let scrim = if theme.is_dark_theme {
                Color32::from_rgba_unmultiplied(0, 0, 0, 125)
            } else {
                Color32::from_rgba_unmultiplied(24, 20, 16, 70)
            };
            ui.painter().rect_filled(rect, CornerRadius::ZERO, scrim);
        });

    let bg = hex_to_color32(&theme.background);
    let fade = hex_to_color32(&theme.background_fade);
    let border = hex_to_color32(&theme.type_hyper_light);
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let light = hex_to_color32(&theme.type_light);
    let accent = hex_to_color32(&theme.accent2_main);
    let now = Utc::now();
    let can_reorder = !state.show_slotted && needle.is_empty() && !state.select_mode;

    let modal_resp = egui::Area::new(egui::Id::new("search_pane_modal"))
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            Frame::new()
                .fill(bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(14))
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(64),
                })
                .show(ui, |ui| {
                    ui.set_width(modal_w);
                    ui.set_max_height(modal_h);

                    // Top controls row
                    ui.horizontal(|ui| {
                        let input_id = ui.make_persistent_id("search_pane_query_input");
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.query)
                                .id(input_id)
                                .hint_text("Search notes...")
                                .desired_width((modal_w - 220.0).max(120.0)),
                        );
                        if state.focus_input {
                            resp.request_focus();
                            state.focus_input = false;
                        }
                        if resp.changed() {
                            state.selected_idx = 0;
                        }

                        // Ephemeral / Slotted toggle
                        let space_label = if state.show_slotted {
                            "Slotted"
                        } else {
                            "Ephemeral"
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(space_label).size(11.5).color(fg))
                                    .fill(fade)
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .on_hover_text("Toggle Ephemeral / Slotted (Ctrl+T)")
                            .clicked()
                        {
                            state.show_slotted = !state.show_slotted;
                            state.selected_idx = 0;
                            if state.show_slotted {
                                state.select_mode = false;
                                state.selected_ids.clear();
                            }
                        }

                        // Select mode toggle (disabled in Slotted)
                        let select_btn = egui::Button::new(
                            RichText::new("Select").size(11.5).color(if state.select_mode {
                                hex_to_color32(&theme.type_reverse)
                            } else {
                                fg
                            }),
                        )
                        .fill(if state.select_mode { accent } else { fade })
                        .corner_radius(CornerRadius::same(6));
                        if ui
                            .add_enabled(!state.show_slotted, select_btn)
                            .on_hover_text("Multi-select ephemeral notes")
                            .clicked()
                        {
                            state.select_mode = !state.select_mode;
                            if !state.select_mode {
                                state.selected_ids.clear();
                            }
                        }

                        // List / Card view toggle
                        let view_label = if settings.search_card_view {
                            "List"
                        } else {
                            "Cards"
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(view_label).size(11.5).color(subtle))
                                    .fill(fade)
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .on_hover_text("Switch between list and card grid view")
                            .clicked()
                        {
                            action = SearchPaneAction::ToggleCardView;
                        }
                    });

                    // Multi-select bar
                    if state.select_mode && !state.show_slotted {
                        ui.add_space(6.0);
                        Frame::new()
                            .fill(fade)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} selected",
                                            state.selected_ids.len()
                                        ))
                                        .size(11.5)
                                        .color(subtle),
                                    );
                                    let has_sel = !state.selected_ids.is_empty();
                                    if ui
                                        .add_enabled(
                                            has_sel,
                                            egui::Button::new("Promote selected to front").small(),
                                        )
                                        .clicked()
                                    {
                                        let ordered: Vec<NoteId> = ephemeral
                                            .iter()
                                            .filter(|n| state.selected_ids.contains(&n.id))
                                            .map(|n| n.id.clone())
                                            .collect();
                                        state.selected_ids.clear();
                                        state.select_mode = false;
                                        action = SearchPaneAction::PromoteSelected(ordered);
                                    }
                                    if ui
                                        .add_enabled(
                                            has_sel,
                                            egui::Button::new(
                                                RichText::new("Delete selected").color(accent),
                                            )
                                            .small(),
                                        )
                                        .clicked()
                                    {
                                        let ids: Vec<NoteId> =
                                            state.selected_ids.iter().cloned().collect();
                                        state.selected_ids.clear();
                                        state.select_mode = false;
                                        action = SearchPaneAction::DeleteSelected(ids);
                                    }
                                });
                            });
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    // Empty search state
                    if filtered.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(36.0);
                            if !state.query.trim().is_empty() {
                                let q = state.query.trim();
                                ui.label(
                                    RichText::new(format!("No notes match \"{q}\""))
                                        .size(13.5)
                                        .color(subtle),
                                );
                                ui.add_space(10.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(format!(
                                                "Press Enter to create note from '{q}'"
                                            ))
                                            .color(hex_to_color32(&theme.type_reverse)),
                                        )
                                        .fill(accent)
                                        .corner_radius(CornerRadius::same(8)),
                                    )
                                    .clicked()
                                {
                                    let content = q.to_owned();
                                    state.clear_transient();
                                    action = SearchPaneAction::CreateFromQuery(content);
                                    closed = true;
                                }
                            } else {
                                ui.label(RichText::new("No notes found.").color(subtle));
                            }
                            ui.add_space(36.0);
                        });
                        return;
                    }

                    let scroll_h = (modal_h - 95.0).max(140.0);
                    egui::ScrollArea::vertical()
                        .max_height(scroll_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if settings.search_card_view {
                                render_card_grid(
                                    ui,
                                    &filtered,
                                    modal_w,
                                    settings,
                                    theme,
                                    state,
                                    now,
                                    &mut action,
                                );
                            } else {
                                render_list_rows(
                                    ui,
                                    &filtered,
                                    ephemeral,
                                    can_reorder,
                                    settings,
                                    theme,
                                    state,
                                    now,
                                    &mut action,
                                );
                            }
                        });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                "Up/Down navigate · Enter open · Shift+Enter promote · Cmd+T swap · Esc close",
                            )
                            .size(10.5)
                            .color(light),
                        );
                    });
                });
        });

    if matches!(
        action,
        SearchPaneAction::OpenNote(_) | SearchPaneAction::CreateFromQuery(_)
    ) {
        closed = true;
    }

    if !closed
        && !opened_this_frame
        && pointer_pressed_outside(ctx, modal_resp.response.rect, None)
    {
        state.clear_transient();
        closed = true;
    }

    (action, closed)
}

#[allow(clippy::too_many_arguments)]
fn render_list_rows(
    ui: &mut egui::Ui,
    filtered: &[&Note],
    ephemeral: &[Note],
    can_reorder: bool,
    settings: &Settings,
    theme: &ThemePalette,
    state: &mut SearchPaneState,
    now: DateTime<Utc>,
    action: &mut SearchPaneAction,
) {
    let fade = hex_to_color32(&theme.background_fade);
    let border = hex_to_color32(&theme.type_hyper_light);
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let light = hex_to_color32(&theme.type_light);
    let accent = hex_to_color32(&theme.accent2_main);
    let mut reorder_swap: Option<(NoteId, NoteId)> = None;

    for (idx, note) in filtered.iter().enumerate() {
        let is_selected_row = idx == state.selected_idx;
        let header = parse_header(&note.content, settings);
        let dot_color = header
            .kind
            .map(|k| theme.accent_for_keyword(k))
            .unwrap_or(light);
        let (title, preview) = note_title_and_preview(note);

        let row_fill = if is_selected_row {
            hex_to_color32(&theme.accent1_tertiary)
        } else {
            fade
        };

        let frame_resp = Frame::new()
            .fill(row_fill)
            .stroke(Stroke::new(
                1.0_f32,
                if is_selected_row { accent } else { border },
            ))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if state.select_mode && !state.show_slotted {
                        let mut checked = state.selected_ids.contains(&note.id);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                state.selected_ids.insert(note.id.clone());
                            } else {
                                state.selected_ids.remove(&note.id);
                            }
                        }
                    } else if can_reorder {
                        let (grip_rect, drag_resp) =
                            ui.allocate_exact_size(Vec2::new(12.0, 16.0), Sense::drag());
                        for dy in [-3.5_f32, 0.0, 3.5] {
                            for dx in [-2.0_f32, 2.0] {
                                ui.painter().circle_filled(
                                    egui::Pos2::new(
                                        grip_rect.center().x + dx,
                                        grip_rect.center().y + dy,
                                    ),
                                    1.1,
                                    light,
                                );
                            }
                        }
                        let drag_resp = drag_resp.on_hover_text("Drag to reorder");
                        if drag_resp.drag_started() {
                            state.dragging_id = Some(note.id.clone());
                        }
                    }

                    // Keyword dot
                    let (dot_rect, _) =
                        ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 3.5, dot_color);

                    if let NoteSpace::Slotted(slot) = note.space {
                        ui.label(
                            RichText::new(format!("{}·", slot.planet_name()))
                                .size(11.0)
                                .color(subtle),
                        );
                    }

                    let body_resp = ui
                        .vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(RichText::new(&title).size(12.5).strong().color(fg));
                            if !preview.is_empty() {
                                ui.label(RichText::new(&preview).size(11.0).color(subtle));
                            }
                        })
                        .response
                        .interact(Sense::click());

                    if body_resp.clicked() {
                        if state.select_mode {
                            if !state.selected_ids.remove(&note.id) {
                                state.selected_ids.insert(note.id.clone());
                            }
                        } else {
                            let id = note.id.clone();
                            state.clear_transient();
                            *action = SearchPaneAction::OpenNote(id);
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !state.show_slotted {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("×").size(12.0).color(accent))
                                        .frame(false),
                                )
                                .on_hover_text("Delete to Void")
                                .clicked()
                            {
                                *action = SearchPaneAction::DeleteNote(note.id.clone());
                            }
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("^").size(12.0).color(subtle))
                                        .frame(false),
                                )
                                .on_hover_text("Promote to front (Shift+Enter)")
                                .clicked()
                            {
                                *action = SearchPaneAction::PromoteNote(note.id.clone());
                            }
                        }
                        ui.label(
                            RichText::new(format_relative_time(note.updated_at, now))
                                .size(10.5)
                                .color(light),
                        );
                    });
                });
            });

        if can_reorder {
            if let Some(dragged) = &state.dragging_id {
                if dragged != &note.id && frame_resp.response.hovered() && ui.input(|i| i.pointer.any_released()) {
                    reorder_swap = Some((dragged.clone(), note.id.clone()));
                }
            }
        }

        ui.add_space(4.0);
    }

    if ui.input(|i| i.pointer.any_released()) {
        if let Some((from_id, to_id)) = reorder_swap {
            let mut ids: Vec<NoteId> = ephemeral.iter().map(|n| n.id.clone()).collect();
            if let (Some(from_i), Some(to_i)) = (
                ids.iter().position(|id| id == &from_id),
                ids.iter().position(|id| id == &to_id),
            ) {
                let item = ids.remove(from_i);
                ids.insert(to_i, item);
                *action = SearchPaneAction::ReorderEphemeral(ids);
            }
        }
        state.dragging_id = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_card_grid(
    ui: &mut egui::Ui,
    filtered: &[&Note],
    modal_w: f32,
    settings: &Settings,
    theme: &ThemePalette,
    state: &mut SearchPaneState,
    now: DateTime<Utc>,
    action: &mut SearchPaneAction,
) {
    let cols = if modal_w >= 480.0 { 3 } else { 2 };
    let card_w = ((modal_w - 36.0) / cols as f32 - 8.0).max(120.0);
    let fade = hex_to_color32(&theme.background_fade);
    let border = hex_to_color32(&theme.type_hyper_light);
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let light = hex_to_color32(&theme.type_light);
    let accent = hex_to_color32(&theme.accent2_main);

    for (row_idx, chunk) in filtered.chunks(cols).enumerate() {
        ui.horizontal(|ui| {
            for (col_idx, note) in chunk.iter().enumerate() {
                let idx = row_idx * cols + col_idx;
                let is_selected = idx == state.selected_idx;
                let header = parse_header(&note.content, settings);
                let strip_color = header
                    .kind
                    .map(|k| theme.accent_for_keyword(k))
                    .unwrap_or(border);
                let (title, preview) = note_title_and_preview(note);

                Frame::new()
                    .fill(if is_selected {
                        hex_to_color32(&theme.accent1_tertiary)
                    } else {
                        fade
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if is_selected { accent } else { border },
                    ))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(card_w);
                        ui.set_min_height(88.0);

                        // Colored top header strip
                        let (strip_rect, _) =
                            ui.allocate_exact_size(Vec2::new(card_w - 4.0, 3.0), Sense::hover());
                        ui.painter()
                            .rect_filled(strip_rect, CornerRadius::same(2), strip_color);
                        ui.add_space(4.0);

                        let card_click = ui
                            .vertical(|ui| {
                                if state.select_mode && !state.show_slotted {
                                    let mut checked = state.selected_ids.contains(&note.id);
                                    if ui.checkbox(&mut checked, "").changed() {
                                        if checked {
                                            state.selected_ids.insert(note.id.clone());
                                        } else {
                                            state.selected_ids.remove(&note.id);
                                        }
                                    }
                                }
                                let short_title: String = title.chars().take(24).collect();
                                ui.label(RichText::new(short_title).size(12.0).strong().color(fg));
                                if !preview.is_empty() {
                                    let short_prev: String = preview.chars().take(54).collect();
                                    ui.label(RichText::new(short_prev).size(10.5).color(subtle));
                                }
                            })
                            .response
                            .interact(Sense::click());

                        if card_click.clicked() {
                            if state.select_mode {
                                if !state.selected_ids.remove(&note.id) {
                                    state.selected_ids.insert(note.id.clone());
                                }
                            } else {
                                let id = note.id.clone();
                                state.clear_transient();
                                *action = SearchPaneAction::OpenNote(id);
                            }
                        }

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format_relative_time(note.updated_at, now))
                                    .size(9.5)
                                    .color(light),
                            );
                            if !state.show_slotted {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("×").size(11.0).color(accent),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        *action = SearchPaneAction::DeleteNote(note.id.clone());
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("^").size(11.0).color(subtle),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        *action = SearchPaneAction::PromoteNote(note.id.clone());
                                    }
                                });
                            }
                        });
                    });
            }
        });
        ui.add_space(6.0);
    }
}
