use std::ops::Range;

use eframe::egui::{self, Color32, CornerRadius, Frame, Key, Margin, RichText, Stroke, Vec2};

use crate::engine::find::{find_matches, FindMode, FindQuery};
use crate::ui::theme::{hex_to_color32, ThemePalette};

#[derive(Clone, Debug, Default)]
pub struct FindBarState {
    pub open: bool,
    pub show_replace: bool,
    pub pattern: String,
    pub replacement: String,
    pub mode: FindMode,
    pub case_sensitive: bool,
    pub active_match_idx: usize,
    pub matches: Vec<Range<usize>>,
    pub error: Option<String>,
    pub focus_search: bool,
    pub focus_replace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindBarAction {
    None,
    ReplaceOne {
        range: Range<usize>,
        replacement: String,
    },
    ReplaceAll {
        query: FindQuery,
        replacement: String,
    },
    JumpTo(Range<usize>),
    Closed,
}

impl FindBarState {
    pub fn open_bar(&mut self, initial_pattern: Option<String>) {
        self.open = true;
        if let Some(pat) = initial_pattern {
            if !pat.is_empty() && !pat.contains('\n') {
                self.pattern = pat;
            }
        }
        self.focus_search = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.matches.clear();
        self.error = None;
    }

    pub fn query(&self) -> FindQuery {
        FindQuery {
            pattern: self.pattern.clone(),
            mode: self.mode,
            case_sensitive: self.case_sensitive,
        }
    }

    pub fn recompute(&mut self, content: &str) {
        if !self.open || self.pattern.is_empty() {
            self.matches.clear();
            self.error = None;
            self.active_match_idx = 0;
            return;
        }
        match find_matches(content, &self.query()) {
            Ok(found) => {
                self.error = None;
                self.matches = found;
                if self.matches.is_empty() {
                    self.active_match_idx = 0;
                } else if self.active_match_idx >= self.matches.len() {
                    self.active_match_idx = self.matches.len() - 1;
                }
            }
            Err(err) => {
                self.matches.clear();
                self.error = Some(err);
                self.active_match_idx = 0;
            }
        }
    }

    pub fn active_match(&self) -> Option<Range<usize>> {
        self.matches.get(self.active_match_idx).cloned()
    }

    pub fn step_next(&mut self) -> Option<Range<usize>> {
        if self.matches.is_empty() {
            return None;
        }
        self.active_match_idx = (self.active_match_idx + 1) % self.matches.len();
        self.active_match()
    }

    pub fn step_prev(&mut self) -> Option<Range<usize>> {
        if self.matches.is_empty() {
            return None;
        }
        if self.active_match_idx == 0 {
            self.active_match_idx = self.matches.len() - 1;
        } else {
            self.active_match_idx -= 1;
        }
        self.active_match()
    }
}

fn find_mode_label(mode: FindMode) -> &'static str {
    match mode {
        FindMode::Contains => "Contains",
        FindMode::MatchesWord => "Word",
        FindMode::StartsWith => "Starts",
        FindMode::EndsWith => "Ends",
        FindMode::Regex => "Regex",
    }
}

/// Bottom-anchored Find and Replace bar matching Antinote's layout (`>` toggle, recessed input,
/// `Aa`, mode dropdown, `0 hits`, `< >`, `Done`).
pub fn render_find_bar(
    ui: &mut egui::Ui,
    content: &str,
    theme: &ThemePalette,
    state: &mut FindBarState,
) -> FindBarAction {
    if !state.open {
        return FindBarAction::None;
    }

    state.recompute(content);
    let mut action = FindBarAction::None;

    let (bar_bg, ctrl_bg, border, fg, subtle) = if theme.is_dark_theme {
        (
            Color32::from_rgb(35, 38, 39),
            Color32::from_rgb(47, 51, 52),
            Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            hex_to_color32(&theme.type_main),
            hex_to_color32(&theme.type_subtle),
        )
    } else {
        (
            hex_to_color32(&theme.background_fade),
            hex_to_color32(&theme.background),
            hex_to_color32(&theme.type_hyper_light),
            hex_to_color32(&theme.type_main),
            hex_to_color32(&theme.type_subtle),
        )
    };
    let accent = Color32::from_rgb(10, 132, 255);

    Frame::new()
        .fill(bar_bg)
        .stroke(Stroke::new(1.0_f32, border))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;

                // Row 1: disclosure chevron + full-width input + Aa + Contains v + hits + < > + Done
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let chevron = if state.show_replace { "v" } else { ">" };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(chevron).size(12.0).color(subtle))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::new(20.0, 24.0)),
                        )
                        .on_hover_text("Toggle Replace")
                        .clicked()
                    {
                        state.show_replace = !state.show_replace;
                        if state.show_replace {
                            state.focus_replace = true;
                        }
                    }

                    let right_controls_w = 278.0_f32;
                    let input_w = (ui.available_width() - right_controls_w).max(90.0);

                    let search_id = ui.make_persistent_id("find_bar_search_input");
                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut state.pattern)
                            .id(search_id)
                            .hint_text("Find")
                            .desired_width(input_w),
                    );
                    if state.focus_search {
                        search_resp.request_focus();
                        state.focus_search = false;
                    }
                    if search_resp.changed() {
                        state.active_match_idx = 0;
                        state.recompute(content);
                        if let Some(m) = state.active_match() {
                            action = FindBarAction::JumpTo(m);
                        }
                    }

                    if search_resp.has_focus() {
                        if ui.input(|i| i.key_pressed(Key::Tab) && !i.modifiers.shift) {
                            state.show_replace = true;
                            state.focus_replace = true;
                        }
                        if ui.input(|i| i.key_pressed(Key::Enter)) {
                            let shift = ui.input(|i| i.modifiers.shift);
                            let target = if shift {
                                state.step_prev()
                            } else {
                                state.step_next()
                            };
                            if let Some(m) = target {
                                action = FindBarAction::JumpTo(m);
                            }
                        }
                    }

                    let aa_btn = egui::Button::new(
                        RichText::new("Aa")
                            .size(11.5)
                            .color(if state.case_sensitive { Color32::WHITE } else { fg }),
                    )
                    .fill(if state.case_sensitive { accent } else { ctrl_bg })
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(5))
                    .min_size(Vec2::new(28.0, 24.0));
                    if ui.add(aa_btn).on_hover_text("Match case").clicked() {
                        state.case_sensitive = !state.case_sensitive;
                        state.recompute(content);
                    }

                    egui::ComboBox::from_id_salt("find_bar_mode")
                        .width(74.0)
                        .selected_text(find_mode_label(state.mode))
                        .show_ui(ui, |ui| {
                            for mode in [
                                FindMode::Contains,
                                FindMode::MatchesWord,
                                FindMode::StartsWith,
                                FindMode::EndsWith,
                                FindMode::Regex,
                            ] {
                                if ui
                                    .selectable_value(&mut state.mode, mode, find_mode_label(mode))
                                    .changed()
                                {
                                    state.recompute(content);
                                }
                            }
                        });

                    // Match counter ("0 hits" / "1/4")
                    let count_text = if state.error.is_some() {
                        RichText::new("Regex err")
                            .size(11.5)
                            .color(hex_to_color32(&theme.accent5_main))
                    } else if state.matches.is_empty() {
                        RichText::new("0 hits").size(11.5).color(subtle)
                    } else {
                        RichText::new(format!(
                            "{}/{}",
                            state.active_match_idx + 1,
                            state.matches.len()
                        ))
                        .size(11.5)
                        .color(fg)
                    };
                    let lbl = ui.add_sized([44.0, 24.0], egui::Label::new(count_text));
                    if let Some(err) = &state.error {
                        lbl.on_hover_text(err);
                    }

                    if ui
                        .add(
                            egui::Button::new(RichText::new("<").size(12.0).color(subtle))
                                .fill(ctrl_bg)
                                .stroke(Stroke::new(1.0_f32, border))
                                .corner_radius(CornerRadius::same(5))
                                .min_size(Vec2::new(24.0, 24.0)),
                        )
                        .on_hover_text("Previous hit")
                        .clicked()
                    {
                        if let Some(m) = state.step_prev() {
                            action = FindBarAction::JumpTo(m);
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new(RichText::new(">").size(12.0).color(subtle))
                                .fill(ctrl_bg)
                                .stroke(Stroke::new(1.0_f32, border))
                                .corner_radius(CornerRadius::same(5))
                                .min_size(Vec2::new(24.0, 24.0)),
                        )
                        .on_hover_text("Next hit")
                        .clicked()
                    {
                        if let Some(m) = state.step_next() {
                            action = FindBarAction::JumpTo(m);
                        }
                    }

                    if ui
                        .add(
                            egui::Button::new(RichText::new("Done").size(11.5).color(fg))
                                .fill(ctrl_bg)
                                .stroke(Stroke::new(1.0_f32, border))
                                .corner_radius(CornerRadius::same(5))
                                .min_size(Vec2::new(44.0, 24.0)),
                        )
                        .clicked()
                    {
                        state.close();
                        action = FindBarAction::Closed;
                    }
                });

                // Optional Row 2: Replace input + Replace + Replace All
                if state.show_replace {
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        let rep_w = (ui.available_width() - 156.0).max(90.0);
                        let replace_id = ui.make_persistent_id("find_bar_replace_input");
                        let replace_resp = ui.add(
                            egui::TextEdit::singleline(&mut state.replacement)
                                .id(replace_id)
                                .hint_text("Replace with...")
                                .desired_width(rep_w),
                        );
                        if state.focus_replace {
                            replace_resp.request_focus();
                            state.focus_replace = false;
                        }

                        if replace_resp.has_focus() {
                            if ui.input(|i| i.key_pressed(Key::Tab) && i.modifiers.shift) {
                                state.focus_search = true;
                            }
                            if ui.input(|i| i.key_pressed(Key::Enter)) {
                                let shift = ui.input(|i| i.modifiers.shift);
                                if shift {
                                    if !state.pattern.is_empty() {
                                        action = FindBarAction::ReplaceAll {
                                            query: state.query(),
                                            replacement: state.replacement.clone(),
                                        };
                                    }
                                } else if let Some(range) = state.active_match() {
                                    action = FindBarAction::ReplaceOne {
                                        range,
                                        replacement: state.replacement.clone(),
                                    };
                                }
                            }
                        }

                        let can_replace = state.active_match().is_some();
                        if ui
                            .add_enabled(
                                can_replace,
                                egui::Button::new(RichText::new("Replace").size(11.5).color(fg))
                                    .fill(ctrl_bg)
                                    .stroke(Stroke::new(1.0_f32, border))
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(Vec2::new(62.0, 24.0)),
                            )
                            .on_hover_text("Replace active match (Enter)")
                            .clicked()
                        {
                            if let Some(range) = state.active_match() {
                                action = FindBarAction::ReplaceOne {
                                    range,
                                    replacement: state.replacement.clone(),
                                };
                            }
                        }

                        let can_replace_all = !state.matches.is_empty();
                        if ui
                            .add_enabled(
                                can_replace_all,
                                egui::Button::new(RichText::new("All").size(11.5).color(fg))
                                    .fill(ctrl_bg)
                                    .stroke(Stroke::new(1.0_f32, border))
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(Vec2::new(40.0, 24.0)),
                            )
                            .on_hover_text("Replace all matches (Shift+Enter)")
                            .clicked()
                        {
                            action = FindBarAction::ReplaceAll {
                                query: state.query(),
                                replacement: state.replacement.clone(),
                            };
                        }
                    });
                }
            });
        });

    if ui.input(|i| i.key_pressed(Key::Escape)) {
        state.close();
        return FindBarAction::Closed;
    }

    action
}
