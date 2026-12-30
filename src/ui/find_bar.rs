use std::ops::Range;

use rune::{col, el, row, text, text_input, Color, Cursor, El, Key, TextEdit, Tx};

use crate::engine::find::{find_matches, FindMode, FindQuery};
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::ui_text_style;
use crate::ui::theme::{contrast_ink, hex_to_color, ThemePalette};

pub const FIND_INPUT_KEY: &str = "find-bar-pattern";
pub const REPLACE_INPUT_KEY: &str = "find-bar-replacement";

#[derive(Clone, Debug, Default)]
pub struct FindBarState {
    pub open: bool,
    pub show_replace: bool,
    pub pattern_edit: TextEdit,
    pub replacement_edit: TextEdit,
    pub mode: FindMode,
    pub case_sensitive: bool,
    pub active_match_idx: usize,
    pub matches: Vec<Range<usize>>,
    pub error: Option<String>,
}

impl FindBarState {
    pub fn open_bar(&mut self, initial_pattern: Option<String>) {
        self.open = true;
        if let Some(pat) = initial_pattern {
            if !pat.is_empty() && !pat.contains('\n') {
                self.pattern_edit.replace_text(pat);
            }
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.matches.clear();
        self.error = None;
    }

    pub fn pattern(&self) -> &str {
        &self.pattern_edit.text
    }

    pub fn replacement(&self) -> &str {
        &self.replacement_edit.text
    }

    pub fn query(&self) -> FindQuery {
        FindQuery {
            pattern: self.pattern_edit.text.clone(),
            mode: self.mode,
            case_sensitive: self.case_sensitive,
        }
    }

    pub fn recompute(&mut self, content: &str) {
        if !self.open || self.pattern_edit.text.is_empty() {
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

    pub fn cycle_mode(&mut self) {
        self.mode = match self.mode {
            FindMode::Contains => FindMode::MatchesWord,
            FindMode::MatchesWord => FindMode::StartsWith,
            FindMode::StartsWith => FindMode::EndsWith,
            FindMode::EndsWith => FindMode::Regex,
            FindMode::Regex => FindMode::Contains,
        };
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

/// Bottom-anchored Find & Replace bar matching AntiNote's layout.
pub fn view_find_bar(state: &FindBarState, theme: &ThemePalette, win_w: f32) -> Option<El> {
    if !state.open {
        return None;
    }

    let compact = win_w < 500.0;
    let (bar_bg, ctrl_bg, border, fg, subtle, accent) = if theme.is_dark_theme {
        (
            Color::srgb_u8(33, 36, 38),
            Color::srgb_u8(46, 50, 52),
            Color::srgba_u8(255, 255, 255, 34),
            hex_to_color(&theme.type_main),
            hex_to_color(&theme.type_subtle),
            Color::srgb_u8(56, 190, 255),
        )
    } else {
        (
            hex_to_color(&theme.background_fade),
            hex_to_color(&theme.background),
            hex_to_color(&theme.type_hyper_light),
            hex_to_color(&theme.type_main),
            hex_to_color(&theme.type_subtle),
            Color::srgb_u8(0, 98, 204),
        )
    };
    let active_fg = contrast_ink(accent);

    let chevron = if state.show_replace { "▾" } else { "▸" };
    let count_text = if state.error.is_some() {
        "err".to_owned()
    } else if state.matches.is_empty() {
        "0/0".to_owned()
    } else {
        format!("{}/{}", state.active_match_idx + 1, state.matches.len())
    };

    let btn_px = if compact { 6.0 } else { 8.0 };
    let btn_font_px = if compact { 11.0 } else { 11.5 };
    let row_gap = if compact { 4.0 } else { 6.0 };

    let small_btn = |key: &str, glyph: &str, a11y_label: &str, active: bool| {
        el()
            .key(key)
            .role("button")
            .label(a11y_label)
            .shrink_by(0.0)
            .min_w(24.0)
            .px(btn_px)
            .h(24.0)
            .center()
            .radius(5.0)
            .fill(if active { accent } else { ctrl_bg })
            .border(1.0, if active { accent } else { border })
            .hover(if active {
                accent.brightness(1.06)
            } else {
                ctrl_bg.mix(fg, 0.08)
            })
            .cursor(Cursor::Pointer)
            .child(
                text(glyph)
                    .font(ui_text_style(btn_font_px, active))
                    .color(if active { active_fg } else { fg }),
            )
    };

    let find_input = text_input(&state.pattern_edit, ui_text_style(12.0, false).mono())
        .key(FIND_INPUT_KEY)
        .label("Find pattern")
        .single_line()
        .placeholder("Find...", subtle.alpha(0.7))
        .color(fg)
        .caret(accent, accent.alpha(0.28))
        .grow(1.0)
        .min_w(if compact { 72.0 } else { 96.0 })
        .h(24.0)
        .px(if compact { 6.0 } else { 8.0 })
        .py(3.0)
        .radius(5.0)
        .fill(ctrl_bg)
        .border(1.0, border)
        .on_edit(|s: &mut RustNotesApp| &mut s.find_bar.pattern_edit)
        .on_input_change(|s: &mut RustNotesApp, _| {
            s.recompute_find_matches();
        })
        .on_input_key(|s: &mut RustNotesApp, ev, tx| match ev.key {
            Key::Escape => {
                s.find_bar.close();
                s.focus_active_editor(tx);
                true
            }
            Key::Enter => {
                if ev.mods.shift {
                    s.find_step_prev();
                } else {
                    s.find_step_next();
                }
                true
            }
            _ => false,
        });

    let mode_label = find_mode_label(state.mode);
    let top_row = row()
        .key("find-bar-row-1")
        .w_full()
        .gap(row_gap)
        .items_center()
        .child(
            small_btn(
                "find-toggle-replace",
                chevron,
                if state.show_replace {
                    "Hide replace"
                } else {
                    "Show replace"
                },
                state.show_replace,
            )
            .on_press(|s: &mut RustNotesApp| {
                s.find_bar.show_replace = !s.find_bar.show_replace;
            }),
        )
        .child(find_input)
        .child(
            small_btn("find-case", "Aa", "Match case", state.case_sensitive).on_press(
                |s: &mut RustNotesApp| {
                    s.find_bar.case_sensitive = !s.find_bar.case_sensitive;
                    s.recompute_find_matches();
                },
            ),
        )
        .child(
            small_btn("find-mode", mode_label, mode_label, false).on_press(
                |s: &mut RustNotesApp| {
                    s.find_bar.cycle_mode();
                    s.recompute_find_matches();
                },
            ),
        )
        .child(
            text(count_text)
                .font(ui_text_style(11.0, false).mono())
                .color(if state.error.is_some() {
                    Color::srgb_u8(224, 92, 92)
                } else {
                    subtle
                })
                .shrink_by(0.0)
                .min_w(if compact { 26.0 } else { 32.0 }),
        )
        .child(
            small_btn("find-prev", "↑", "Previous match", false).on_press(
                |s: &mut RustNotesApp| {
                    s.find_step_prev();
                },
            ),
        )
        .child(
            small_btn("find-next", "↓", "Next match", false).on_press(|s: &mut RustNotesApp| {
                s.find_step_next();
            }),
        )
        .child(
            small_btn("find-done", "Done", "Close Find bar", false).on_press(
                |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.find_bar.close();
                    s.focus_active_editor(tx);
                },
            ),
        );

    let mut container = col()
        .key("find-bar-root")
        .w_full()
        .px(if compact { 6.0 } else { 10.0 })
        .py(if compact { 6.0 } else { 7.0 })
        .gap(row_gap)
        .fill(bar_bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], border)
        .child(top_row);

    if state.show_replace {
        let rep_input = text_input(&state.replacement_edit, ui_text_style(12.0, false).mono())
            .key(REPLACE_INPUT_KEY)
            .label("Replacement text")
            .single_line()
            .placeholder("Replace with...", subtle.alpha(0.7))
            .color(fg)
            .caret(accent, accent.alpha(0.28))
            .grow(1.0)
            .min_w(if compact { 72.0 } else { 96.0 })
            .h(24.0)
            .px(if compact { 6.0 } else { 8.0 })
            .py(3.0)
            .radius(5.0)
            .fill(ctrl_bg)
            .border(1.0, border)
            .on_edit(|s: &mut RustNotesApp| &mut s.find_bar.replacement_edit)
            .on_input_key(|s: &mut RustNotesApp, ev, tx| match ev.key {
                Key::Escape => {
                    s.find_bar.close();
                    s.focus_active_editor(tx);
                    true
                }
                Key::Enter => {
                    s.find_replace_current();
                    true
                }
                _ => false,
            });

        let rep_row = row()
            .key("find-bar-row-2")
            .w_full()
            .pl(if compact { 24.0 } else { 28.0 })
            .gap(row_gap)
            .items_center()
            .child(rep_input)
            .child(
                small_btn("find-replace-one", "Replace", "Replace current match", false).on_press(
                    |s: &mut RustNotesApp| {
                        s.find_replace_current();
                    },
                ),
            )
            .child(
                small_btn("find-replace-all", "All", "Replace all matches", false).on_press(
                    |s: &mut RustNotesApp| {
                        s.find_replace_all();
                    },
                ),
            );

        container = container.child(rep_row);
    }

    if let Some(err) = &state.error {
        container = container.child(
            text(err.clone())
                .font(ui_text_style(10.5, false))
                .color(Color::srgb_u8(224, 92, 92)),
        );
    }

    Some(container)
}
