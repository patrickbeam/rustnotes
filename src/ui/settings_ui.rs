use std::path::{Path, PathBuf};

use eframe::egui::{self, CornerRadius, Frame, Key, Margin, RichText, Stroke, Vec2};

use crate::domain::{
    AutoDeletePeriod, BackupInterval, CheckedItemAction, ColorMode, ExportDestination, ListStyle,
    NewNoteAfter, PaperOpacity, PaperType, Settings, TextSize, VoidAutoEmpty,
};
use crate::extensions::{CommandType, ExtensionRegistry};
use crate::integrations::currency::DEFAULT_RATES_ENDPOINT;
use crate::storage::BackupInfo;
use crate::ui::theme::{hex_to_color32, ThemePalette, ThemeRegistry};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Editor,
    Keywords,
    Appearance,
    Notes,
    Extensions,
    Export,
    Privacy,
    Shortcuts,
}

impl SettingsTab {
    const ALL: [SettingsTab; 9] = [
        Self::General,
        Self::Editor,
        Self::Keywords,
        Self::Appearance,
        Self::Notes,
        Self::Extensions,
        Self::Export,
        Self::Privacy,
        Self::Shortcuts,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Editor => "Editor",
            Self::Keywords => "Keywords",
            Self::Appearance => "Appearance",
            Self::Notes => "Notes",
            Self::Extensions => "Extensions",
            Self::Export => "Export",
            Self::Privacy => "Privacy",
            Self::Shortcuts => "Shortcuts",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsUiState {
    pub open: bool,
    pub tab: SettingsTab,
    pub theme_draft: ThemePalette,
    pub theme_draft_base: String,
    pub custom_rate_code: String,
    pub custom_rate_val: String,
    pub bulk_delete_days: u32,
    pub confirm_bulk_delete: bool,
    pub ext_filter: String,
    pub currency_status: Option<String>,
    pub currency_privacy_warning: bool,
    pub backups: Vec<BackupInfo>,
}

impl SettingsUiState {
    pub fn new(initial_theme: ThemePalette) -> Self {
        let base_name = initial_theme.name.clone();
        let mut draft = initial_theme;
        draft.name = format!("{} Custom", base_name);
        Self {
            open: false,
            tab: SettingsTab::General,
            theme_draft: draft,
            theme_draft_base: base_name,
            custom_rate_code: String::new(),
            custom_rate_val: String::new(),
            bulk_delete_days: 30,
            confirm_bulk_delete: false,
            ext_filter: String::new(),
            currency_status: None,
            currency_privacy_warning: false,
            backups: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum SettingsAction {
    SettingsChanged,
    RefreshCurrencyRates,
    SaveCustomTheme(ThemePalette),
    ReloadCustomThemes,
    BulkDeleteOlderThanDays(u32),
    OpenVoid,
    EmptyVoid,
    BackupNow,
    RestoreBackup(PathBuf),
    OpenFolder(PathBuf),
    ReloadExtensions,
    ExportNote(ExportDestination),
    ExportAllZip,
    CopyText { text: String, label: String },
}

#[allow(clippy::too_many_arguments)]
pub fn render_settings_window(
    ctx: &egui::Context,
    settings: &mut Settings,
    themes: &ThemeRegistry,
    extensions: &ExtensionRegistry,
    data_dir: &Path,
    active_theme: &ThemePalette,
    state: &mut SettingsUiState,
) -> Vec<SettingsAction> {
    if !state.open {
        return Vec::new();
    }

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.open = false;
        return Vec::new();
    }

    let mut actions = Vec::new();
    let mut keep_open = state.open;
    let mut changed = false;

    let bg = hex_to_color32(&active_theme.background);
    let fade = hex_to_color32(&active_theme.background_fade);
    let border = hex_to_color32(&active_theme.type_hyper_light);
    let fg = hex_to_color32(&active_theme.type_main);
    let subtle = hex_to_color32(&active_theme.type_subtle);
    let accent = hex_to_color32(&active_theme.accent1_main);

    egui::Window::new("Settings")
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .default_height(480.0)
        .frame(
            Frame::window(&ctx.style())
                .fill(bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(12)),
        )
        .show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                // Left sidebar tabs
                Frame::new()
                    .fill(fade)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(114.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for tab in SettingsTab::ALL {
                                let selected = state.tab == tab;
                                let text = RichText::new(tab.label()).size(12.5).color(if selected {
                                    hex_to_color32(&active_theme.type_reverse)
                                } else {
                                    fg
                                });
                                let btn = egui::Button::new(text)
                                    .fill(if selected {
                                        accent
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    })
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(102.0, 26.0));
                                if ui.add(btn).clicked() {
                                    state.tab = tab;
                                }
                            }
                        });
                    });

                ui.add_space(10.0);

                // Right content area
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width().max(320.0));
                        match state.tab {
                            SettingsTab::General => {
                                render_general_tab(ui, settings, fg, subtle, &mut changed);
                            }
                            SettingsTab::Editor => {
                                render_editor_tab(ui, settings, fg, subtle, &mut changed);
                            }
                            SettingsTab::Keywords => {
                                render_keywords_tab(
                                    ui,
                                    settings,
                                    active_theme,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Appearance => {
                                render_appearance_tab(
                                    ui,
                                    settings,
                                    themes,
                                    active_theme,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Notes => {
                                render_notes_tab(
                                    ui,
                                    settings,
                                    data_dir,
                                    active_theme,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Extensions => {
                                render_extensions_tab(
                                    ui,
                                    settings,
                                    extensions,
                                    data_dir,
                                    active_theme,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Export => {
                                render_export_tab(
                                    ui,
                                    settings,
                                    active_theme,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Privacy => {
                                render_privacy_tab(ui, settings, active_theme, &mut changed);
                            }
                            SettingsTab::Shortcuts => {
                                render_shortcuts_tab(ui, active_theme, &mut actions);
                            }
                        }
                    });
            });
        });

    state.open = keep_open;
    if changed {
        settings.normalize();
        actions.push(SettingsAction::SettingsChanged);
    }
    actions
}

fn section_heading(ui: &mut egui::Ui, title: &str, fg: egui::Color32) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).size(13.5).strong().color(fg));
    ui.separator();
    ui.add_space(4.0);
}

fn render_general_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    fg: egui::Color32,
    subtle: egui::Color32,
    changed: &mut bool,
) {
    section_heading(ui, "Startup & Focus", fg);
    *changed |= ui
        .checkbox(&mut settings.start_with_new_note, "Start with a fresh note on launch")
        .changed();

    ui.horizontal(|ui| {
        ui.label("Create new note after losing focus:");
        egui::ComboBox::from_id_salt("new_note_after")
            .selected_text(format!("{:?}", settings.new_note_after))
            .show_ui(ui, |ui| {
                for opt in [
                    NewNoteAfter::Never,
                    NewNoteAfter::Always,
                    NewNoteAfter::Mins3,
                    NewNoteAfter::Mins30,
                    NewNoteAfter::Hour1,
                    NewNoteAfter::Day1,
                ] {
                    *changed |= ui
                        .selectable_value(&mut settings.new_note_after, opt, format!("{opt:?}"))
                        .changed();
                }
            });
    });

    *changed |= ui
        .checkbox(&mut settings.restore_pin_state, "Restore pinned (always-on-top) state")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.hide_on_blur, "Hide window when it loses focus (if unpinned)")
        .changed();

    section_heading(ui, "Timer & Alerts", fg);
    *changed |= ui
        .checkbox(&mut settings.pause_timer_on_quit, "Pause active timer on quit")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.timer_finish_notification, "Desktop notification on timer finish")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.timer_finish_fullscreen, "Fullscreen alert on timer finish")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.timer_finish_sound, "Play alert sound on timer finish")
        .changed();
    ui.horizontal(|ui| {
        ui.label("Alert volume:");
        *changed |= ui
            .add(egui::Slider::new(&mut settings.timer_alert_volume, 0.0..=1.0))
            .changed();
    });

    section_heading(ui, "Global Hotkey", fg);
    ui.horizontal(|ui| {
        ui.label("Preferred hotkey:");
        *changed |= ui
            .add(egui::TextEdit::singleline(&mut settings.global_hotkey).desired_width(120.0))
            .changed();
    });
    ui.label(
        RichText::new("On Wayland/Hyprland, bind your hotkey in the Shortcuts tab to `rustnotes --url antinote://x-callback-url/hotkey`.")
            .size(11.0)
            .color(subtle),
    );
}

fn render_editor_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    fg: egui::Color32,
    _subtle: egui::Color32,
    changed: &mut bool,
) {
    section_heading(ui, "Smart Paste", fg);
    *changed |= ui
        .checkbox(&mut settings.strip_leading_spaces_on_paste, "Strip leading spaces on paste")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.strip_list_numbers_on_paste, "Strip list numbers on paste")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.strip_bullets_on_paste, "Strip bullets and checkboxes on paste")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.strip_markdown_on_paste, "Strip Markdown formatting on paste")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.strip_empty_lines_on_paste, "Strip empty lines on paste")
        .changed();

    section_heading(ui, "Smart Copy", fg);
    *changed |= ui
        .checkbox(&mut settings.skip_keywords_on_copy, "Skip first-line keywords when copying whole note")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.copy_list_items_unchecked, "Copy checked list items as unchecked")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.skip_checkboxes_and_bullets_on_copy, "Strip checkboxes and bullets on copy")
        .changed();

    section_heading(ui, "Links & Lists", fg);
    *changed |= ui
        .checkbox(&mut settings.detect_and_highlight_links, "Detect and highlight URLs")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.shorten_long_links, "Show shortened link bar for long URLs")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.auto_checkboxes, "Auto-detect inline checkboxes ([ ], - [ ])")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.auto_bullets, "Auto-continue bullet lists (- )")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.auto_numbered_lists, "Auto-continue and renumber numbered lists")
        .changed();

    section_heading(ui, "Code Notes", fg);
    ui.horizontal(|ui| {
        ui.label("Default code language:");
        *changed |= ui
            .add(
                egui::TextEdit::singleline(&mut settings.default_code_language).desired_width(80.0),
            )
            .changed();
    });
}

fn render_keywords_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    theme: &ThemePalette,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = hex_to_color32(&theme.accent1_main);

    section_heading(ui, "Keywords & Lists", fg);
    *changed |= ui
        .checkbox(&mut settings.enable_keywords, "Enable first-line mode keywords (list, math, sum, avg, count, code)")
        .changed();

    ui.horizontal(|ui| {
        ui.label("List check trigger:");
        *changed |= ui
            .add(egui::TextEdit::singleline(&mut settings.list_check_trigger).desired_width(70.0))
            .changed();
    });

    ui.horizontal(|ui| {
        ui.label("Default list style:");
        egui::ComboBox::from_id_salt("default_list_style")
            .selected_text(format!("{:?}", settings.default_list_style))
            .show_ui(ui, |ui| {
                for style in [ListStyle::Checkboxes, ListStyle::Bullets, ListStyle::Numbered] {
                    *changed |= ui
                        .selectable_value(&mut settings.default_list_style, style, format!("{style:?}"))
                        .changed();
                }
            });
    });

    ui.horizontal(|ui| {
        ui.label("When item is checked:");
        egui::ComboBox::from_id_salt("checked_item_action")
            .selected_text(format!("{:?}", settings.checked_item_action))
            .show_ui(ui, |ui| {
                for act in [
                    CheckedItemAction::StayInPlace,
                    CheckedItemAction::MoveToBottom,
                    CheckedItemAction::Delete,
                ] {
                    *changed |= ui
                        .selectable_value(&mut settings.checked_item_action, act, format!("{act:?}"))
                        .changed();
                }
            });
    });

    section_heading(ui, "Math & Conversions", fg);
    ui.horizontal(|ui| {
        ui.label("Decimal digits (0–7):");
        let mut digits = settings.math_significant_digits;
        if ui.add(egui::Slider::new(&mut digits, 0..=7)).changed() {
            settings.set_math_significant_digits(digits);
            *changed = true;
        }
    });
    *changed |= ui
        .checkbox(&mut settings.math_thousands_separator, "Use thousands separators (1,234.56)")
        .changed();
    ui.horizontal(|ui| {
        ui.label("Previous answer keyword:");
        *changed |= ui
            .add(egui::TextEdit::singleline(&mut settings.math_ans_keyword).desired_width(80.0))
            .changed();
    });

    ui.horizontal(|ui| {
        ui.label("Primary currency:");
        *changed |= ui
            .add(egui::TextEdit::singleline(&mut settings.math_primary_currency).desired_width(55.0))
            .changed();
        ui.label("Symbol:");
        *changed |= ui
            .add(
                egui::TextEdit::singleline(&mut settings.math_primary_currency_symbol)
                    .desired_width(36.0),
            )
            .changed();
        ui.label("Secondary:");
        *changed |= ui
            .add(
                egui::TextEdit::singleline(&mut settings.math_secondary_currency)
                    .desired_width(55.0),
            )
            .changed();
    });

    *changed |= ui
        .checkbox(&mut settings.math_update_currency_daily, "Auto-refresh currency rates daily (requires Privacy gate)")
        .changed();

    ui.horizontal(|ui| {
        if ui.button("Refresh Currency Rates Now").clicked() {
            if !settings.privacy_allow_currency_rates {
                state.currency_privacy_warning = true;
                state.currency_status = Some(
                    "Blocked by Privacy settings: enable Currency Rate Fetching in Privacy first."
                        .into(),
                );
            } else {
                state.currency_privacy_warning = false;
                actions.push(SettingsAction::RefreshCurrencyRates);
            }
        }
        if let Some(status) = &state.currency_status {
            ui.label(RichText::new(status).size(11.5).color(subtle));
        }
    });

    if state.currency_privacy_warning || !settings.privacy_allow_currency_rates {
        Frame::new()
            .fill(hex_to_color32(&theme.background_fade))
            .stroke(Stroke::new(1.0_f32, accent))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Currency rate network access is turned off in Privacy.")
                            .size(11.5)
                            .color(accent),
                    );
                    if ui.small_button("Open Privacy Settings").clicked() {
                        state.tab = SettingsTab::Privacy;
                    }
                });
            });
    }

    ui.add_space(6.0);
    ui.label(RichText::new("Custom Currency Rates (units per 1 USD)").size(12.0).strong().color(fg));
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.custom_rate_code)
                .hint_text("CODE (e.g. JPY)")
                .desired_width(100.0),
        );
        ui.add(
            egui::TextEdit::singleline(&mut state.custom_rate_val)
                .hint_text("Rate (e.g. 155.0)")
                .desired_width(100.0),
        );
        if ui.small_button("Add / Update").clicked() {
            let code = state.custom_rate_code.trim().to_ascii_uppercase();
            if !code.is_empty() {
                if let Ok(rate) = state.custom_rate_val.trim().parse::<f64>() {
                    if rate.is_finite() && rate > 0.0 {
                        settings.math_custom_rates.insert(code, rate);
                        state.custom_rate_code.clear();
                        state.custom_rate_val.clear();
                        *changed = true;
                    }
                }
            }
        }
    });

    let mut remove_code: Option<String> = None;
    for (code, rate) in &settings.math_custom_rates {
        ui.horizontal(|ui| {
            ui.label(format!("{code} : {rate}"));
            if ui.small_button("Remove").clicked() {
                remove_code = Some(code.clone());
            }
        });
    }
    if let Some(code) = remove_code {
        settings.math_custom_rates.remove(&code);
        *changed = true;
    }
}

fn render_appearance_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    themes: &ThemeRegistry,
    active_theme: &ThemePalette,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    let fg = hex_to_color32(&active_theme.type_main);
    let subtle = hex_to_color32(&active_theme.type_subtle);

    section_heading(ui, "Theme & Paper", fg);
    ui.horizontal(|ui| {
        ui.label("Color mode:");
        for mode in [ColorMode::System, ColorMode::Light, ColorMode::Dark] {
            *changed |= ui
                .selectable_value(&mut settings.color_mode, mode, format!("{mode:?}"))
                .changed();
        }
    });

    ui.horizontal(|ui| {
        ui.label("Light theme:");
        egui::ComboBox::from_id_salt("light_theme_combo")
            .selected_text(&settings.light_theme)
            .show_ui(ui, |ui| {
                for t in themes.all_themes() {
                    *changed |= ui
                        .selectable_value(&mut settings.light_theme, t.name.clone(), &t.name)
                        .changed();
                }
            });

        ui.label("Dark theme:");
        egui::ComboBox::from_id_salt("dark_theme_combo")
            .selected_text(&settings.dark_theme)
            .show_ui(ui, |ui| {
                for t in themes.all_themes() {
                    *changed |= ui
                        .selectable_value(&mut settings.dark_theme, t.name.clone(), &t.name)
                        .changed();
                }
            });
    });

    ui.horizontal(|ui| {
        ui.label("Slotted theme override:");
        let current = settings.slotted_theme.as_deref().unwrap_or("(Follow main)");
        egui::ComboBox::from_id_salt("slotted_theme_combo")
            .selected_text(current)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(settings.slotted_theme.is_none(), "(Follow main)")
                    .clicked()
                {
                    settings.slotted_theme = None;
                    *changed = true;
                }
                for t in themes.all_themes() {
                    let selected = settings.slotted_theme.as_deref() == Some(t.name.as_str());
                    if ui.selectable_label(selected, &t.name).clicked() {
                        settings.slotted_theme = Some(t.name.clone());
                        *changed = true;
                    }
                }
            });
    });

    ui.horizontal(|ui| {
        ui.label("Paper:");
        egui::ComboBox::from_id_salt("paper_type_combo")
            .selected_text(format!("{:?}", settings.paper_type))
            .show_ui(ui, |ui| {
                for p in [
                    PaperType::Blank,
                    PaperType::Lines,
                    PaperType::Dots,
                    PaperType::SmallGrid,
                    PaperType::LargeGrid,
                ] {
                    *changed |= ui
                        .selectable_value(&mut settings.paper_type, p, format!("{p:?}"))
                        .changed();
                }
            });

        ui.label("Opacity:");
        egui::ComboBox::from_id_salt("paper_opacity_combo")
            .selected_text(format!("{:?}", settings.paper_opacity))
            .show_ui(ui, |ui| {
                for op in [PaperOpacity::Subtle, PaperOpacity::Clear, PaperOpacity::Bold] {
                    *changed |= ui
                        .selectable_value(&mut settings.paper_opacity, op, format!("{op:?}"))
                        .changed();
                }
            });
    });

    ui.horizontal(|ui| {
        ui.label("Text size:");
        for sz in [TextSize::Xs, TextSize::S, TextSize::M, TextSize::L, TextSize::Xl] {
            *changed |= ui
                .selectable_value(&mut settings.text_size, sz, format!("{sz:?}"))
                .changed();
        }
        *changed |= ui
            .checkbox(&mut settings.double_font_size, "2× size")
            .changed();
    });

    *changed |= ui
        .checkbox(&mut settings.show_note_count, "Show note count in bottom bar")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.translucent_mode, "Translucent window mode (takes effect on restart/compositor)")
        .changed();
    if settings.translucent_mode {
        ui.horizontal(|ui| {
            ui.label("Opacity:");
            *changed |= ui
                .add(egui::Slider::new(&mut settings.translucency_opacity, 0.25..=1.0))
                .changed();
        });
        *changed |= ui
            .checkbox(
                &mut settings.solid_bars_when_translucent,
                "Keep top & bottom bars solid when translucent",
            )
            .changed();
    }

    section_heading(ui, "Theme Maker", fg);
    ui.horizontal(|ui| {
        ui.label("Base theme:");
        egui::ComboBox::from_id_salt("theme_maker_base")
            .selected_text(&state.theme_draft_base)
            .show_ui(ui, |ui| {
                for t in themes.all_themes() {
                    if ui
                        .selectable_label(state.theme_draft_base == t.name, &t.name)
                        .clicked()
                    {
                        state.theme_draft_base = t.name.clone();
                        let mut draft = t.clone();
                        draft.name = format!("{} Custom", t.name);
                        state.theme_draft = draft;
                    }
                }
            });
        ui.checkbox(&mut state.theme_draft.is_dark_theme, "Dark palette");
    });

    ui.horizontal(|ui| {
        ui.label("Theme name:");
        ui.add(egui::TextEdit::singleline(&mut state.theme_draft.name).desired_width(180.0));
    });

    let color_fields: [(&str, &mut String); 8] = [
        ("Background", &mut state.theme_draft.background),
        ("Bar / Fade", &mut state.theme_draft.background_fade),
        ("Text Main", &mut state.theme_draft.type_main),
        ("Text Subtle", &mut state.theme_draft.type_subtle),
        ("Accent 1 (List)", &mut state.theme_draft.accent1_main),
        ("Accent 2 (Math)", &mut state.theme_draft.accent2_main),
        ("Accent 3 (Sum)", &mut state.theme_draft.accent3_main),
        ("Paper Grid", &mut state.theme_draft.grid_clear),
    ];

    egui::Grid::new("theme_maker_grid")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (label, value) in color_fields {
                ui.horizontal(|ui| {
                    let swatch = hex_to_color32(value);
                    let (r, _) =
                        ui.allocate_exact_size(Vec2::new(16.0, 16.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::same(4), swatch);
                    ui.painter().rect_stroke(
                        r,
                        CornerRadius::same(4),
                        Stroke::new(1.0_f32, subtle),
                        egui::StrokeKind::Inside,
                    );
                    ui.label(label);
                });
                ui.add(egui::TextEdit::singleline(value).desired_width(100.0));
                ui.end_row();
            }
        });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.button("Save Custom Theme").clicked() && !state.theme_draft.name.trim().is_empty() {
            actions.push(SettingsAction::SaveCustomTheme(state.theme_draft.clone()));
        }
        if ui.button("Reload Custom Themes").clicked() {
            actions.push(SettingsAction::ReloadCustomThemes);
        }
        if ui.button("Open Themes Folder").clicked() {
            actions.push(SettingsAction::OpenFolder(themes.themes_dir().clone()));
        }
    });
}

fn render_notes_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    data_dir: &Path,
    theme: &ThemePalette,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = hex_to_color32(&theme.accent1_main);

    section_heading(ui, "Slotted Notes & Split Screen", fg);
    *changed |= ui
        .checkbox(&mut settings.use_slotted_as_main, "Use Slotted space as main space")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.split_screen, "Enable Split Screen (Ephemeral + Slotted)")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.split_horizontally, "Split horizontally (top / bottom)")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.always_show_slot_bar, "Always show floating planet slot bar")
        .changed();
    *changed |= ui
        .checkbox(
            &mut settings.enable_slot_number_shortcuts,
            "Allow Ctrl+1..9 slot shortcuts everywhere",
        )
        .changed();

    section_heading(ui, "Retention & The Void", fg);
    ui.horizontal(|ui| {
        ui.label("Auto-delete unmodified ephemeral notes:");
        egui::ComboBox::from_id_salt("auto_delete_period")
            .selected_text(format!("{:?}", settings.auto_delete_unmodified))
            .show_ui(ui, |ui| {
                for p in [
                    AutoDeletePeriod::Never,
                    AutoDeletePeriod::Today,
                    AutoDeletePeriod::Week1,
                    AutoDeletePeriod::Month1,
                    AutoDeletePeriod::Year1,
                ] {
                    *changed |= ui
                        .selectable_value(&mut settings.auto_delete_unmodified, p, format!("{p:?}"))
                        .changed();
                }
            });
    });

    ui.horizontal(|ui| {
        ui.label("Delete all notes not modified in last");
        ui.add(egui::DragValue::new(&mut state.bulk_delete_days).range(1..=3650));
        ui.label("days:");
        if state.confirm_bulk_delete {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Confirm Delete").color(hex_to_color32(&theme.type_reverse)),
                    )
                    .fill(accent),
                )
                .clicked()
            {
                actions.push(SettingsAction::BulkDeleteOlderThanDays(state.bulk_delete_days));
                state.confirm_bulk_delete = false;
            }
            if ui.small_button("Cancel").clicked() {
                state.confirm_bulk_delete = false;
            }
        } else if ui.small_button("Delete Old Notes").clicked() {
            state.confirm_bulk_delete = true;
        }
    });

    ui.horizontal(|ui| {
        ui.label("Auto-empty The Void:");
        egui::ComboBox::from_id_salt("void_auto_empty")
            .selected_text(format!("{:?}", settings.void_auto_empty))
            .show_ui(ui, |ui| {
                for p in [
                    VoidAutoEmpty::Days7,
                    VoidAutoEmpty::Days30,
                    VoidAutoEmpty::Days90,
                    VoidAutoEmpty::Never,
                ] {
                    *changed |= ui
                        .selectable_value(&mut settings.void_auto_empty, p, format!("{p:?}"))
                        .changed();
                }
            });
    });

    *changed |= ui
        .checkbox(&mut settings.suppress_delete_warning, "Skip delete confirmation dialog")
        .changed();

    ui.horizontal(|ui| {
        if ui.button("Open The Void (Recover)").clicked() {
            actions.push(SettingsAction::OpenVoid);
        }
        if ui.button("Empty The Void").clicked() {
            actions.push(SettingsAction::EmptyVoid);
        }
    });

    section_heading(ui, "Automatic Backups", fg);
    ui.horizontal(|ui| {
        ui.label("Backup interval:");
        egui::ComboBox::from_id_salt("backup_interval")
            .selected_text(format!("{:?}", settings.backup_interval))
            .show_ui(ui, |ui| {
                for iv in [
                    BackupInterval::Mins10,
                    BackupInterval::Mins30,
                    BackupInterval::Hour1,
                    BackupInterval::Hours3,
                    BackupInterval::Hours12,
                    BackupInterval::Day1,
                    BackupInterval::Days3,
                    BackupInterval::Week1,
                    BackupInterval::Month1,
                    BackupInterval::Never,
                ] {
                    *changed |= ui
                        .selectable_value(&mut settings.backup_interval, iv, format!("{iv:?}"))
                        .changed();
                }
            });
        ui.label("Keep:");
        *changed |= ui
            .add(egui::DragValue::new(&mut settings.backups_to_keep).range(1..=100))
            .changed();
    });

    ui.horizontal(|ui| {
        if ui.button("Backup Now").clicked() {
            actions.push(SettingsAction::BackupNow);
        }
        if ui.button("Open Data Folder").clicked() {
            actions.push(SettingsAction::OpenFolder(data_dir.to_path_buf()));
        }
    });

    if !state.backups.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new("Available Backups").size(12.0).color(subtle));
        for bk in state.backups.iter().take(8) {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} ({:.1} KB)",
                        bk.filename,
                        bk.size_bytes as f64 / 1024.0
                    ))
                    .size(11.5),
                );
                if ui.small_button("Restore").clicked() {
                    actions.push(SettingsAction::RestoreBackup(bk.path.clone()));
                }
            });
        }
    }
}

fn render_extensions_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    extensions: &ExtensionRegistry,
    data_dir: &Path,
    theme: &ThemePalette,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = hex_to_color32(&theme.accent2_main);

    section_heading(ui, "Extensions (`::command`)", fg);
    *changed |= ui
        .checkbox(&mut settings.enable_extensions, "Enable `::` command extensions")
        .changed();

    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.ext_filter)
                .hint_text("Filter commands...")
                .desired_width(180.0),
        );
        if ui.button("Reload Extensions").clicked() {
            actions.push(SettingsAction::ReloadExtensions);
        }
        if ui.button("Open Extensions Folder").clicked() {
            let ext_dir = settings
                .custom_extensions_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| data_dir.join("extensions"));
            actions.push(SettingsAction::OpenFolder(ext_dir));
        }
    });

    if !extensions.warnings().is_empty() {
        ui.add_space(4.0);
        for w in extensions.warnings() {
            ui.label(
                RichText::new(format!("Warning: {w}"))
                    .size(11.0)
                    .color(hex_to_color32(&theme.accent5_main)),
            );
        }
    }

    ui.add_space(6.0);
    let cmds = extensions.autocomplete(&state.ext_filter);
    for cmd in cmds {
        let type_badge = match cmd.command_type {
            CommandType::Insert => "Insert",
            CommandType::ReplaceLine => "Line",
            CommandType::ReplaceAll => "Note",
            CommandType::OpenUrl => "URL",
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("::{}", cmd.name))
                    .monospace()
                    .strong()
                    .color(accent),
            );
            ui.label(RichText::new(format!("[{type_badge}]")).size(10.5).color(subtle));
            ui.label(RichText::new(&cmd.description).size(11.5).color(fg));
        });
    }
}

fn render_export_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    theme: &ThemePalette,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    let fg = hex_to_color32(&theme.type_main);

    section_heading(ui, "Export Options", fg);
    *changed |= ui
        .checkbox(&mut settings.export_omit_keyword, "Omit first-line mode keyword on export")
        .changed();
    *changed |= ui
        .checkbox(&mut settings.export_first_line_as_title, "Use first non-empty line as title")
        .changed();

    ui.horizontal(|ui| {
        ui.label("Quick Export (Ctrl+S):");
        let current = settings
            .quick_export_destination
            .map(|d| format!("{d:?}"))
            .unwrap_or_else(|| "PlainText (default)".into());
        egui::ComboBox::from_id_salt("quick_export_dest")
            .selected_text(current)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(settings.quick_export_destination.is_none(), "Default (.txt)")
                    .clicked()
                {
                    settings.quick_export_destination = None;
                    *changed = true;
                }
                for dest in [
                    ExportDestination::PlainText,
                    ExportDestination::Markdown,
                    ExportDestination::Pdf,
                    ExportDestination::Obsidian,
                    ExportDestination::Bear,
                    ExportDestination::CustomUrl,
                ] {
                    if ui
                        .selectable_label(
                            settings.quick_export_destination == Some(dest),
                            format!("{dest:?}"),
                        )
                        .clicked()
                    {
                        settings.quick_export_destination = Some(dest);
                        *changed = true;
                    }
                }
            });
    });

    ui.add_space(4.0);
    ui.label("Enabled destinations:");
    ui.horizontal_wrapped(|ui| {
        for dest in [
            ExportDestination::PlainText,
            ExportDestination::Markdown,
            ExportDestination::Pdf,
            ExportDestination::Obsidian,
            ExportDestination::Bear,
            ExportDestination::CustomUrl,
        ] {
            let mut enabled = settings.enabled_export_destinations.contains(&dest);
            if ui.checkbox(&mut enabled, format!("{dest:?}")).changed() {
                if enabled {
                    if !settings.enabled_export_destinations.contains(&dest) {
                        settings.enabled_export_destinations.push(dest);
                    }
                } else {
                    settings.enabled_export_destinations.retain(|d| *d != dest);
                }
                *changed = true;
            }
        }
    });

    ui.horizontal(|ui| {
        ui.label("Obsidian vault name:");
        *changed |= ui
            .add(egui::TextEdit::singleline(&mut settings.obsidian_vault).desired_width(180.0))
            .changed();
    });
    ui.horizontal(|ui| {
        ui.label("Custom URL template:");
        *changed |= ui
            .add(
                egui::TextEdit::singleline(&mut settings.custom_export_url_scheme)
                    .hint_text("myapp://new?title={TITLE}&body={CONTENT}")
                    .desired_width(240.0),
            )
            .changed();
    });

    section_heading(ui, "Export Current Note", fg);
    ui.horizontal_wrapped(|ui| {
        if ui.button("Export .txt").clicked() {
            actions.push(SettingsAction::ExportNote(ExportDestination::PlainText));
        }
        if ui.button("Export .md").clicked() {
            actions.push(SettingsAction::ExportNote(ExportDestination::Markdown));
        }
        if ui.button("Export .pdf").clicked() {
            actions.push(SettingsAction::ExportNote(ExportDestination::Pdf));
        }
        if ui.button("Send to Obsidian").clicked() {
            actions.push(SettingsAction::ExportNote(ExportDestination::Obsidian));
        }
        if ui.button("Send to Bear").clicked() {
            actions.push(SettingsAction::ExportNote(ExportDestination::Bear));
        }
        if ui.button("Custom URL").clicked() {
            actions.push(SettingsAction::ExportNote(ExportDestination::CustomUrl));
        }
        if ui.button("Export All (.zip)").clicked() {
            actions.push(SettingsAction::ExportAllZip);
        }
    });
}

fn render_privacy_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    theme: &ThemePalette,
    changed: &mut bool,
) {
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = hex_to_color32(&theme.accent1_main);

    section_heading(ui, "Network & Privacy Gates (Default: All Off)", fg);
    ui.label(
        RichText::new("RustNotes makes zero network calls unless you explicitly enable a gate below.")
            .size(11.5)
            .color(subtle),
    );
    ui.add_space(6.0);

    egui::Grid::new("privacy_gates_table")
        .num_columns(3)
        .striped(true)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            ui.label(RichText::new("Feature").strong());
            ui.label(RichText::new("Endpoint").strong());
            ui.label(RichText::new("Allowed").strong());
            ui.end_row();

            ui.label("Daily Currency Rates");
            ui.label(RichText::new(DEFAULT_RATES_ENDPOINT).monospace().size(11.0));
            *changed |= ui
                .checkbox(&mut settings.privacy_allow_currency_rates, "")
                .changed();
            ui.end_row();

            ui.label("Extension Updates");
            ui.label(RichText::new("https://api.github.com").monospace().size(11.0));
            *changed |= ui
                .checkbox(&mut settings.privacy_allow_extension_updates, "")
                .changed();
            ui.end_row();

            ui.label("Extension Declared APIs");
            ui.label(RichText::new("Manifest officialEndpoints").monospace().size(11.0));
            *changed |= ui
                .checkbox(&mut settings.privacy_allow_extension_network, "")
                .changed();
            ui.end_row();
        });

    ui.add_space(10.0);
    if ui
        .add(
            egui::Button::new(
                RichText::new("Turn Everything Off")
                    .strong()
                    .color(hex_to_color32(&theme.type_reverse)),
            )
            .fill(accent)
            .corner_radius(CornerRadius::same(8)),
        )
        .clicked()
    {
        settings.turn_everything_off();
        *changed = true;
    }
}

fn render_shortcuts_tab(
    ui: &mut egui::Ui,
    theme: &ThemePalette,
    actions: &mut Vec<SettingsAction>,
) {
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = hex_to_color32(&theme.accent2_main);

    section_heading(ui, "Hyprland Global Hotkey", fg);
    let snippet = "bind = ALT, A, exec, rustnotes --url antinote://x-callback-url/hotkey";
    Frame::new()
        .fill(hex_to_color32(&theme.background_fade))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(snippet).monospace().size(11.5).color(fg));
                if ui.small_button("Copy").clicked() {
                    actions.push(SettingsAction::CopyText {
                        text: snippet.to_owned(),
                        label: "Hyprland bind".to_owned(),
                    });
                }
            });
        });

    section_heading(ui, "Keyboard Shortcuts", fg);
    let rows: &[(&str, &str)] = &[
        ("Ctrl+[ / Ctrl+]", "Previous / Next note (stepping past #1 creates a new note)"),
        ("Ctrl+1", "Jump to newest note (or Slot 1 in Slotted mode)"),
        ("Ctrl+Shift+1", "Promote current ephemeral note to front"),
        ("Ctrl+1 .. Ctrl+9", "Jump to Planet Slot 1–9"),
        ("Ctrl+T", "Swap Ephemeral / Slotted space"),
        ("Ctrl+Shift+T", "Toggle Split Screen"),
        ("Ctrl+D", "Delete ephemeral note to The Void"),
        ("Ctrl+F", "Open Search & Note Switcher"),
        ("Ctrl+Shift+F", "Open Find & Replace in current note"),
        ("Ctrl+P", "Pin / Unpin window always-on-top"),
        ("Ctrl++ / Ctrl+-", "Increase / Decrease font size"),
        ("Ctrl+S", "Quick Export current note"),
        ("Ctrl+,", "Open Settings"),
        ("Ctrl+W", "Close window"),
        ("Ctrl+B / Ctrl+I / Ctrl+U", "Bold / Italic / Underline"),
        ("Ctrl+Shift+X", "Strikethrough"),
        ("Ctrl+Shift+H", "Cycle heading level (#, ##, ###)"),
        ("Ctrl+/", "Toggle // comment lines"),
        ("Alt+Up / Alt+Down", "Move current line or code fence up / down"),
        ("Ctrl+Shift+K", "Toggle checklist item"),
        ("Ctrl+Shift+M", "Cycle list marker (Checkbox / Bullet / Number)"),
        ("Ctrl+Enter", "Open URL under cursor"),
        ("Ctrl+C / Ctrl+X / Ctrl+V", "Smart Copy / Cut Line / Smart Paste"),
        ("Ctrl+Shift+V", "Raw Paste (bypass paste transformations)"),
    ];

    egui::Grid::new("shortcuts_table")
        .num_columns(2)
        .striped(true)
        .spacing([14.0, 4.0])
        .show(ui, |ui| {
            for (keys, desc) in rows {
                ui.label(RichText::new(*keys).monospace().size(11.5).color(accent));
                ui.label(RichText::new(*desc).size(11.5).color(subtle));
                ui.end_row();
            }
        });
}
