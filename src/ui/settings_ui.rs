use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Vec2,
};

use crate::domain::{
    AutoDeletePeriod, BackupInterval, CheckedItemAction, ColorMode, ExportDestination, ListStyle,
    NewNoteAfter, PaperOpacity, PaperType, Settings, TextSize, VoidAutoEmpty,
};
use crate::extensions::{CommandType, ExtensionRegistry};
use crate::integrations::currency::DEFAULT_RATES_ENDPOINT;
use crate::storage::BackupInfo;
use crate::ui::theme::{hex_to_color32, ThemePalette, ThemeRegistry};
use crate::ui::{pointer_pressed_outside, OverlayDismissCtx};

const MAC_BLUE: Color32 = Color32::from_rgb(10, 132, 255);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Appearance,
    Editor,
    Notes,
    Keywords,
    Shortcuts,
    Export,
    Extensions,
    Privacy,
}

impl SettingsTab {
    const ALL: [SettingsTab; 9] = [
        Self::General,
        Self::Appearance,
        Self::Editor,
        Self::Notes,
        Self::Keywords,
        Self::Shortcuts,
        Self::Export,
        Self::Extensions,
        Self::Privacy,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Editor => "Editor",
            Self::Notes => "Notes",
            Self::Keywords => "Keywords",
            Self::Shortcuts => "Shortcuts",
            Self::Export => "Export",
            Self::Extensions => "Extensions",
            Self::Privacy => "Privacy",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsUiState {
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
        draft.name = format!("{base_name} Custom");
        Self {
            tab: SettingsTab::Appearance,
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

#[derive(Clone, Copy)]
struct SettingsColors {
    dark: bool,
    win_bg: Color32,
    toolbar_bg: Color32,
    card_bg: Color32,
    card_border: Color32,
    divider: Color32,
    fg: Color32,
    subtle: Color32,
    ctrl_bg: Color32,
}

impl SettingsColors {
    fn from_theme(theme: &ThemePalette) -> Self {
        if theme.is_dark_theme {
            Self {
                dark: true,
                win_bg: Color32::from_rgb(30, 31, 32),
                toolbar_bg: Color32::from_rgb(38, 39, 41),
                card_bg: Color32::from_rgb(38, 40, 41),
                card_border: Color32::from_rgb(56, 58, 60),
                divider: Color32::from_rgb(52, 54, 56),
                fg: Color32::from_rgb(240, 242, 244),
                subtle: Color32::from_rgb(154, 158, 162),
                ctrl_bg: Color32::from_rgb(56, 58, 60),
            }
        } else {
            Self {
                dark: false,
                win_bg: Color32::from_rgb(242, 242, 245),
                toolbar_bg: Color32::from_rgb(234, 234, 238),
                card_bg: Color32::from_rgb(255, 255, 255),
                card_border: Color32::from_rgb(220, 220, 226),
                divider: Color32::from_rgb(232, 232, 236),
                fg: Color32::from_rgb(28, 28, 32),
                subtle: Color32::from_rgb(112, 112, 118),
                ctrl_bg: Color32::from_rgb(232, 232, 238),
            }
        }
    }
}

pub struct SettingsRenderCtx<'a> {
    pub settings: &'a mut Settings,
    pub themes: &'a ThemeRegistry,
    pub extensions: &'a ExtensionRegistry,
    pub data_dir: &'a Path,
    pub active_theme: &'a ThemePalette,
    pub dismiss: OverlayDismissCtx,
}

pub fn render_settings_window(
    ctx: &egui::Context,
    state: &mut SettingsUiState,
    render: SettingsRenderCtx<'_>,
) -> (Vec<SettingsAction>, bool) {
    let SettingsRenderCtx {
        settings,
        themes,
        extensions,
        data_dir,
        active_theme,
        dismiss,
    } = render;

    let mut actions = Vec::new();
    let mut changed = false;
    let mut closed = false;
    let mut viewport_class = egui::ViewportClass::Embedded;
    let c = SettingsColors::from_theme(active_theme);

    let viewport_id = egui::ViewportId::from_hash_of("rustnotes_settings_viewport");
    let builder = egui::ViewportBuilder::default()
        .with_title(state.tab.label())
        .with_inner_size([780.0, 560.0])
        .with_min_inner_size([620.0, 440.0]);

    ctx.show_viewport_immediate(viewport_id, builder, |ctx, class| {
        viewport_class = class;
        let child_had_popup_open = ctx.memory(|m| m.any_popup_open());
        if ctx.input(|i| i.viewport().close_requested())
            || (!child_had_popup_open && ctx.input(|i| i.key_pressed(Key::Escape)))
        {
            closed = true;
            return;
        }

        let win_w = ctx.screen_rect().width().max(620.0);

        egui::TopBottomPanel::top("settings_mac_toolbar")
            .frame(
                Frame::new()
                    .fill(c.toolbar_bg)
                    .inner_margin(Margin::symmetric(14, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let gap = 6.0;
                    ui.spacing_mut().item_spacing.x = gap;
                    let n = SettingsTab::ALL.len() as f32;
                    let avail = (win_w - 28.0).max(560.0);
                    let tab_w = ((avail - gap * (n - 1.0)) / n).clamp(58.0, 78.0);
                    let total_w = tab_w * n + gap * (n - 1.0);
                    let lead = ((avail - total_w) * 0.5).max(0.0);
                    if lead > 0.0 {
                        ui.add_space(lead);
                    }
                    for tab in SettingsTab::ALL {
                        let selected = state.tab == tab;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(tab_w, 48.0), Sense::click());
                        if selected {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(8),
                                if c.dark {
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 22)
                                } else {
                                    Color32::from_rgba_unmultiplied(0, 0, 0, 16)
                                },
                            );
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(8),
                                Stroke::new(
                                    1.0_f32,
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 26),
                                ),
                                egui::StrokeKind::Inside,
                            );
                        } else if resp.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(8),
                                if c.dark {
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 10)
                                } else {
                                    Color32::from_rgba_unmultiplied(0, 0, 0, 8)
                                },
                            );
                        }
                        let icon_color = if selected { MAC_BLUE } else { c.subtle };
                        paint_tab_icon(
                            ui.painter(),
                            tab,
                            Pos2::new(rect.center().x, rect.top() + 17.0),
                            icon_color,
                        );
                        ui.painter().text(
                            Pos2::new(rect.center().x, rect.bottom() - 10.0),
                            egui::Align2::CENTER_CENTER,
                            tab.label(),
                            FontId::proportional(10.5),
                            icon_color,
                        );
                        if resp.clicked() {
                            state.tab = tab;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                                tab.label().to_owned(),
                            ));
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(c.win_bg)
                    .inner_margin(Margin::symmetric(32, 14)),
            )
            .show(ctx, |ui| {
                let top_r = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(top_r.left() - 32.0, top_r.top() - 14.0),
                        Pos2::new(top_r.right() + 32.0, top_r.top() - 14.0),
                    ],
                    Stroke::new(1.0_f32, c.divider),
                );
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width().max(480.0));
                        match state.tab {
                            SettingsTab::General => {
                                render_general_tab(ui, settings, c, &mut changed);
                            }
                            SettingsTab::Appearance => {
                                render_appearance_tab(
                                    ui,
                                    settings,
                                    themes,
                                    c,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Editor => {
                                render_editor_tab(ui, settings, c, &mut changed);
                            }
                            SettingsTab::Notes => {
                                render_notes_tab(
                                    ui,
                                    settings,
                                    data_dir,
                                    c,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Keywords => {
                                render_keywords_tab(
                                    ui,
                                    settings,
                                    c,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Shortcuts => {
                                render_shortcuts_tab(ui, c, &mut actions);
                            }
                            SettingsTab::Export => {
                                render_export_tab(ui, settings, c, &mut changed, &mut actions);
                            }
                            SettingsTab::Extensions => {
                                render_extensions_tab(
                                    ui,
                                    settings,
                                    extensions,
                                    data_dir,
                                    c,
                                    state,
                                    &mut changed,
                                    &mut actions,
                                );
                            }
                            SettingsTab::Privacy => {
                                render_privacy_tab(ui, settings, c, &mut changed);
                            }
                        }
                        ui.add_space(16.0);
                    });
            });
    });

    if !closed && !dismiss.had_popup_open && ctx.input(|i| i.key_pressed(Key::Escape)) {
        closed = true;
    }

    if !closed
        && !dismiss.opened_this_frame
        && viewport_class != egui::ViewportClass::Embedded
        && pointer_pressed_outside(ctx, Rect::NOTHING, dismiss.trigger_rect)
    {
        closed = true;
    }

    if changed {
        settings.normalize();
        actions.push(SettingsAction::SettingsChanged);
    }
    (actions, closed)
}

fn section_title(ui: &mut egui::Ui, title: &str, c: SettingsColors) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).size(13.0).strong().color(c.fg));
    ui.add_space(6.0);
}

fn settings_card(ui: &mut egui::Ui, c: SettingsColors, add_contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(c.card_bg)
        .stroke(Stroke::new(1.0_f32, c.card_border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                add_contents(ui);
            });
        });
}

fn row_divider(ui: &mut egui::Ui, c: SettingsColors) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)],
        Stroke::new(1.0_f32, c.divider),
    );
}

fn mac_toggle(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let size = Vec2::new(38.0, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let clicked = resp.clicked();
    if clicked {
        *on = !*on;
    }
    let track_bg = if *on {
        MAC_BLUE
    } else {
        Color32::from_rgb(76, 78, 82)
    };
    let radius = size.y * 0.5;
    ui.painter().rect_filled(rect, CornerRadius::same(radius as u8), track_bg);
    let thumb_x = if *on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    ui.painter()
        .circle_filled(Pos2::new(thumb_x, rect.center().y), radius - 2.2, Color32::WHITE);
    clicked
}

fn row_toggle(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    value: &mut bool,
    c: SettingsColors,
    changed: &mut bool,
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(title).size(13.0).color(c.fg));
            if let Some(sub) = subtitle {
                ui.label(RichText::new(sub).size(11.0).color(c.subtle));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if mac_toggle(ui, value) {
                *changed = true;
            }
        });
    });
}

fn row_control(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    c: SettingsColors,
    add_ctrl: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(title).size(13.0).color(c.fg));
            if let Some(sub) = subtitle {
                ui.label(RichText::new(sub).size(11.0).color(c.subtle));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            add_ctrl(ui);
        });
    });
}

fn segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str)],
    c: SettingsColors,
) -> bool {
    let mut changed = false;
    let font = FontId::proportional(12.0);
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, lbl)| {
            let text_w = ui
                .fonts(|f| f.layout_no_wrap((*lbl).to_owned(), font.clone(), c.fg))
                .size()
                .x;
            (text_w + 22.0).max(38.0)
        })
        .collect();
    let total_w: f32 = widths.iter().sum::<f32>() + (options.len().saturating_sub(1) as f32) * 2.0;

    Frame::new()
        .fill(c.ctrl_bg)
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(total_w, 22.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (&(val, label), &w) in options.iter().zip(widths.iter()) {
                        let active = *current == val;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(12.0)
                                .color(if active { Color32::WHITE } else { c.fg }),
                        )
                        .fill(if active { MAC_BLUE } else { Color32::TRANSPARENT })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(w, 22.0));
                        if ui.add(btn).clicked() && !active {
                            *current = val;
                            changed = true;
                        }
                    }
                },
            );
        });
    changed
}

fn render_general_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    c: SettingsColors,
    changed: &mut bool,
) {
    section_title(ui, "Startup & Focus", c);
    settings_card(ui, c, |ui| {
        row_toggle(
            ui,
            "Start with a new note",
            None,
            &mut settings.start_with_new_note,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(
            ui,
            "Create a new note after",
            Some("Timer starts whenever the window loses focus."),
            c,
            |ui| {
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
            },
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Restore pinned state on launch",
            None,
            &mut settings.restore_pin_state,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Hide window when focus is lost",
            Some("Only applies when the window is not pinned."),
            &mut settings.hide_on_blur,
            c,
            changed,
        );
    });

    section_title(ui, "Timer & Alerts", c);
    settings_card(ui, c, |ui| {
        row_toggle(
            ui,
            "Pause active timer on quit",
            None,
            &mut settings.pause_timer_on_quit,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Desktop notification on timer finish",
            None,
            &mut settings.timer_finish_notification,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Fullscreen alert on timer finish",
            None,
            &mut settings.timer_finish_fullscreen,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Play alert sound on timer finish",
            None,
            &mut settings.timer_finish_sound,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(ui, "Alert volume", None, c, |ui| {
            *changed |= ui
                .add(egui::Slider::new(&mut settings.timer_alert_volume, 0.0..=1.0).show_value(false))
                .changed();
            ui.label(
                RichText::new(format!("{:.0}%", settings.timer_alert_volume * 100.0))
                    .size(12.0)
                    .color(c.subtle),
            );
        });
    });

    section_title(ui, "Global Hotkey", c);
    settings_card(ui, c, |ui| {
        row_control(
            ui,
            "Preferred global hotkey",
            Some("Bind rustnotes --url antinote://x-callback-url/hotkey in your WM."),
            c,
            |ui| {
                *changed |= ui
                    .add(egui::TextEdit::singleline(&mut settings.global_hotkey).desired_width(110.0))
                    .changed();
            },
        );
    });
}

fn render_appearance_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    themes: &ThemeRegistry,
    c: SettingsColors,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    section_title(ui, "Text", c);
    settings_card(ui, c, |ui| {
        row_control(ui, "Font size", None, c, |ui| {
            *changed |= segmented_control(
                ui,
                &mut settings.text_size,
                &[
                    (TextSize::Xs, "XS"),
                    (TextSize::S, "S"),
                    (TextSize::M, "M"),
                    (TextSize::L, "L"),
                    (TextSize::Xl, "XL"),
                ],
                c,
            );
        });
        row_divider(ui, c);
        row_toggle(
            ui,
            "Double font size",
            None,
            &mut settings.double_font_size,
            c,
            changed,
        );
    });

    section_title(ui, "Paper", c);
    settings_card(ui, c, |ui| {
        row_control(ui, "Paper type", None, c, |ui| {
            *changed |= segmented_control(
                ui,
                &mut settings.paper_type,
                &[
                    (PaperType::Blank, "Blank"),
                    (PaperType::Lines, "Lined"),
                    (PaperType::Dots, "Dotted"),
                    (PaperType::SmallGrid, "Mini Squared"),
                    (PaperType::LargeGrid, "Squared"),
                ],
                c,
            );
        });
        row_divider(ui, c);
        row_control(
            ui,
            "Paper opacity",
            Some("Select a non-blank paper type to adjust grid strength."),
            c,
            |ui| {
                *changed |= segmented_control(
                    ui,
                    &mut settings.paper_opacity,
                    &[
                        (PaperOpacity::Subtle, "Subtle"),
                        (PaperOpacity::Clear, "Clear"),
                        (PaperOpacity::Bold, "Bold"),
                    ],
                    c,
                );
            },
        );
    });

    section_title(ui, "Window", c);
    settings_card(ui, c, |ui| {
        row_control(ui, "Color mode", None, c, |ui| {
            *changed |= segmented_control(
                ui,
                &mut settings.color_mode,
                &[
                    (ColorMode::System, "System"),
                    (ColorMode::Light, "Light"),
                    (ColorMode::Dark, "Dark"),
                ],
                c,
            );
        });
        row_divider(ui, c);
        row_toggle(
            ui,
            "Make RustNotes translucent",
            Some("Applies translucent background opacity."),
            &mut settings.translucent_mode,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(ui, "Translucency opacity", None, c, |ui| {
            ui.label(
                RichText::new(format!("{:.0}%", settings.translucency_opacity * 100.0))
                    .size(12.0)
                    .color(c.subtle),
            );
            *changed |= ui
                .add(
                    egui::Slider::new(&mut settings.translucency_opacity, 0.25..=1.0)
                        .show_value(false),
                )
                .changed();
        });
        row_divider(ui, c);
        row_toggle(
            ui,
            "Use solid colors for floating bars when translucent",
            None,
            &mut settings.solid_bars_when_translucent,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Show corner note indicator dot",
            None,
            &mut settings.show_note_count,
            c,
            changed,
        );
    });

    section_title(ui, "Themes", c);
    // 2-column visual theme cards matching Antinote's Appearance theme picker
    let all_themes = themes.all_themes();
    let card_w = ((ui.available_width() - 14.0) * 0.5).max(160.0);
    for pair in all_themes.chunks(2) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            for t in pair {
                render_theme_card(ui, t, card_w, settings, changed);
            }
        });
        ui.add_space(10.0);
    }

    settings_card(ui, c, |ui| {
        row_control(
            ui,
            "Slotted theme override",
            Some("Optional separate theme for the nine slotted notes."),
            c,
            |ui| {
                let current = settings.slotted_theme.as_deref().unwrap_or("Follow main");
                egui::ComboBox::from_id_salt("slotted_theme_combo")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(settings.slotted_theme.is_none(), "Follow main")
                            .clicked()
                        {
                            settings.slotted_theme = None;
                            *changed = true;
                        }
                        for t in themes.all_themes() {
                            let sel = settings.slotted_theme.as_deref() == Some(t.name.as_str());
                            if ui.selectable_label(sel, &t.name).clicked() {
                                settings.slotted_theme = Some(t.name.clone());
                                *changed = true;
                            }
                        }
                    });
            },
        );
        row_divider(ui, c);
        row_control(
            ui,
            "Custom themes",
            Some("Drop Antinote-compatible JSON theme files into the themes folder."),
            c,
            |ui| {
                if ui.button("Open Folder").clicked() {
                    actions.push(SettingsAction::OpenFolder(themes.themes_dir().clone()));
                }
                if ui.button("Reload").clicked() {
                    actions.push(SettingsAction::ReloadCustomThemes);
                }
            },
        );
    });

    section_title(ui, "Theme Maker", c);
    settings_card(ui, c, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Base theme").size(12.5).color(c.fg));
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
            ui.add_space(10.0);
            ui.label(RichText::new("Name").size(12.5).color(c.fg));
            ui.add(egui::TextEdit::singleline(&mut state.theme_draft.name).desired_width(150.0));
            ui.add_space(6.0);
            ui.label(RichText::new("Dark").size(12.0).color(c.subtle));
            let _ = mac_toggle(ui, &mut state.theme_draft.is_dark_theme);
        });
        row_divider(ui, c);

        let color_fields: [(&str, &mut String); 8] = [
            ("Background", &mut state.theme_draft.background),
            ("Code / Fade", &mut state.theme_draft.background_fade),
            ("Text Main", &mut state.theme_draft.type_main),
            ("Text Subtle", &mut state.theme_draft.type_subtle),
            ("Accent 1 (List)", &mut state.theme_draft.accent1_main),
            ("Accent 2 (Math)", &mut state.theme_draft.accent2_main),
            ("Accent 3 (Sum)", &mut state.theme_draft.accent3_main),
            ("Paper Grid", &mut state.theme_draft.grid_clear),
        ];

        egui::Grid::new("theme_maker_grid")
            .num_columns(4)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                for (i, (label, value)) in color_fields.into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        let swatch = hex_to_color32(value);
                        let (r, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 7.0, swatch);
                        ui.painter().circle_stroke(r.center(), 7.0, Stroke::new(1.0_f32, c.card_border));
                        ui.label(RichText::new(label).size(12.0).color(c.fg));
                    });
                    ui.add(egui::TextEdit::singleline(value).desired_width(86.0));
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });

        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Save Custom Theme").color(Color32::WHITE))
                        .fill(MAC_BLUE)
                        .corner_radius(CornerRadius::same(6)),
                )
                .clicked()
                && !state.theme_draft.name.trim().is_empty()
            {
                actions.push(SettingsAction::SaveCustomTheme(state.theme_draft.clone()));
            }
        });
    });
}

fn render_theme_card(
    ui: &mut egui::Ui,
    theme: &ThemePalette,
    width: f32,
    settings: &mut Settings,
    changed: &mut bool,
) {
    let is_light_selected = settings.light_theme.eq_ignore_ascii_case(&theme.name);
    let is_dark_selected = settings.dark_theme.eq_ignore_ascii_case(&theme.name);
    let is_any_selected = is_light_selected || is_dark_selected;

    let bg = hex_to_color32(&theme.background);
    let fg = hex_to_color32(&theme.type_main);
    let border_stroke = if is_any_selected {
        Stroke::new(2.0_f32, MAC_BLUE)
    } else {
        Stroke::new(
            1.0_f32,
            if theme.is_dark_theme {
                Color32::from_rgba_unmultiplied(255, 255, 255, 26)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 26)
            },
        )
    };

    Frame::new()
        .fill(bg)
        .stroke(border_stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_width(width - 28.0);
            ui.set_max_width(width - 28.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let short_name: String = if theme.name.chars().count() > 14 {
                        format!("{}...", theme.name.chars().take(12).collect::<String>())
                    } else {
                        theme.name.clone()
                    };
                    ui.label(
                        RichText::new(short_name)
                            .font(FontId::monospace(14.5))
                            .color(fg),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        // Dark mode assignment (Moon)
                        if theme_assign_button(ui, is_dark_selected, true, theme.is_dark_theme)
                            .on_hover_text("Use as Dark theme")
                            .clicked()
                        {
                            settings.dark_theme = theme.name.clone();
                            *changed = true;
                        }
                        // Light mode assignment (Sun)
                        if theme_assign_button(ui, is_light_selected, false, theme.is_dark_theme)
                            .on_hover_text("Use as Light theme")
                            .clicked()
                        {
                            settings.light_theme = theme.name.clone();
                            *changed = true;
                        }
                    });
                });

                ui.add_space(10.0);

                // 8 circular color palette swatches matching Antinote's card preview
                let swatches = [
                    hex_to_color32(&theme.accent2_main),
                    hex_to_color32(&theme.accent1_secondary),
                    hex_to_color32(&theme.accent1_tertiary),
                    hex_to_color32(&theme.accent1_main),
                    hex_to_color32(&theme.accent3_main),
                    hex_to_color32(&theme.accent4_main),
                    hex_to_color32(&theme.type_main),
                    hex_to_color32(&theme.accent5_main),
                ];
                let (swatch_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 22.0),
                    Sense::hover(),
                );
                let step = swatch_rect.width() / swatches.len() as f32;
                for (idx, color) in swatches.into_iter().enumerate() {
                    let cx = swatch_rect.left() + step * (idx as f32 + 0.5);
                    ui.painter()
                        .circle_filled(Pos2::new(cx, swatch_rect.center().y), 9.0, color);
                }
            });
        });
}

fn theme_assign_button(
    ui: &mut egui::Ui,
    active: bool,
    is_moon: bool,
    dark_card: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    let bg = if active {
        Color32::from_rgba_unmultiplied(10, 132, 255, 42)
    } else if dark_card {
        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 10)
    };
    let stroke = if active {
        Stroke::new(1.2_f32, MAC_BLUE)
    } else if dark_card {
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 36))
    } else {
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 28))
    };
    let fg = if active {
        MAC_BLUE
    } else if dark_card {
        Color32::from_rgb(150, 155, 158)
    } else {
        Color32::from_rgb(130, 130, 136)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(6), stroke, egui::StrokeKind::Inside);

    let c = rect.center();
    if is_moon {
        ui.painter().circle_stroke(c, 4.8, Stroke::new(1.4_f32, fg));
        ui.painter().circle_filled(Pos2::new(c.x + 2.6, c.y - 2.0), 3.6, bg);
    } else {
        ui.painter().circle_filled(c, 3.2, fg);
        for i in 0..8 {
            let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
            let dx = ang.cos();
            let dy = ang.sin();
            ui.painter().line_segment(
                [
                    Pos2::new(c.x + dx * 4.8, c.y + dy * 4.8),
                    Pos2::new(c.x + dx * 6.8, c.y + dy * 6.8),
                ],
                Stroke::new(1.1_f32, fg),
            );
        }
    }
    resp
}

fn render_editor_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    c: SettingsColors,
    changed: &mut bool,
) {
    section_title(ui, "Automatic lists", c);
    settings_card(ui, c, |ui| {
        row_toggle(
            ui,
            "Checkboxes",
            Some("Start a line with \"[]\" or \"- [ ]\"."),
            &mut settings.auto_checkboxes,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Bullets",
            Some("Start a line with \"-\"."),
            &mut settings.auto_bullets,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Numbered lists",
            Some("Start a line with \"1.\" to auto-renumber items."),
            &mut settings.auto_numbered_lists,
            c,
            changed,
        );
    });

    section_title(ui, "Smart Paste", c);
    settings_card(ui, c, |ui| {
        row_toggle(ui, "Strip leading spaces on paste", None, &mut settings.strip_leading_spaces_on_paste, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Strip list numbers on paste", None, &mut settings.strip_list_numbers_on_paste, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Strip bullets and checkboxes on paste", None, &mut settings.strip_bullets_on_paste, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Strip Markdown formatting on paste", None, &mut settings.strip_markdown_on_paste, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Strip empty lines on paste", None, &mut settings.strip_empty_lines_on_paste, c, changed);
    });

    section_title(ui, "Smart Copy & Links", c);
    settings_card(ui, c, |ui| {
        row_toggle(ui, "Skip first-line keywords when copying", None, &mut settings.skip_keywords_on_copy, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Copy checked list items as unchecked", None, &mut settings.copy_list_items_unchecked, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Strip checkboxes and bullets on copy", None, &mut settings.skip_checkboxes_and_bullets_on_copy, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Detect and highlight URLs", None, &mut settings.detect_and_highlight_links, c, changed);
        row_divider(ui, c);
        row_control(ui, "Default code language", None, c, |ui| {
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.default_code_language).desired_width(80.0))
                .changed();
        });
    });
}

fn render_notes_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    data_dir: &Path,
    c: SettingsColors,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    section_title(ui, "Slotted Notes & Split Screen", c);
    settings_card(ui, c, |ui| {
        row_toggle(ui, "Use Slotted space as main space", None, &mut settings.use_slotted_as_main, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Enable Split Screen", Some("Show Ephemeral and Slotted notes together."), &mut settings.split_screen, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Split horizontally (top / bottom)", None, &mut settings.split_horizontally, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Always show floating planet slot bar", None, &mut settings.always_show_slot_bar, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Allow Cmd+1..9 slot shortcuts everywhere", None, &mut settings.enable_slot_number_shortcuts, c, changed);
    });

    section_title(ui, "Retention & The Void", c);
    settings_card(ui, c, |ui| {
        row_control(ui, "Auto-delete unmodified notes after", None, c, |ui| {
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
        row_divider(ui, c);
        row_control(ui, "Auto-empty The Void", None, c, |ui| {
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
        row_divider(ui, c);
        row_toggle(
            ui,
            "Skip delete confirmation dialog",
            None,
            &mut settings.suppress_delete_warning,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(ui, "Bulk delete old notes", Some("Move older unmodified notes to The Void."), c, |ui| {
            if state.confirm_bulk_delete {
                if ui.button("Cancel").clicked() {
                    state.confirm_bulk_delete = false;
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Confirm").color(Color32::WHITE))
                            .fill(Color32::from_rgb(190, 48, 56)),
                    )
                    .clicked()
                {
                    actions.push(SettingsAction::BulkDeleteOlderThanDays(state.bulk_delete_days));
                    state.confirm_bulk_delete = false;
                }
            } else if ui.button("Delete Old").clicked() {
                state.confirm_bulk_delete = true;
            }
            ui.label(RichText::new("days").size(12.0).color(c.subtle));
            ui.add(egui::DragValue::new(&mut state.bulk_delete_days).range(1..=3650));
        });
        row_divider(ui, c);
        row_control(ui, "The Void", Some("Recover or permanently empty deleted notes."), c, |ui| {
            if ui.button("Empty The Void").clicked() {
                actions.push(SettingsAction::EmptyVoid);
            }
            if ui.button("Open The Void").clicked() {
                actions.push(SettingsAction::OpenVoid);
            }
        });
    });

    section_title(ui, "Automatic Backups", c);
    settings_card(ui, c, |ui| {
        row_control(ui, "Backup interval", None, c, |ui| {
            *changed |= ui
                .add(egui::DragValue::new(&mut settings.backups_to_keep).range(1..=100))
                .changed();
            ui.label(RichText::new("Keep").size(12.0).color(c.subtle));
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
        });
        row_divider(ui, c);
        row_control(ui, "Manual backup & data folder", None, c, |ui| {
            if ui.button("Open Folder").clicked() {
                actions.push(SettingsAction::OpenFolder(data_dir.to_path_buf()));
            }
            if ui.button("Backup Now").clicked() {
                actions.push(SettingsAction::BackupNow);
            }
        });
        if !state.backups.is_empty() {
            row_divider(ui, c);
            for bk in state.backups.iter().take(6) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ({:.1} KB)",
                            bk.filename,
                            bk.size_bytes as f64 / 1024.0
                        ))
                        .size(11.5)
                        .color(c.subtle),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Restore").clicked() {
                            actions.push(SettingsAction::RestoreBackup(bk.path.clone()));
                        }
                    });
                });
            }
        }
    });
}

fn render_keywords_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    c: SettingsColors,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    section_title(ui, "List", c);
    settings_card(ui, c, |ui| {
        row_toggle(
            ui,
            "Enable first-line keywords",
            Some("Recognizes list, math, sum, avg, count, and code on line 1."),
            &mut settings.enable_keywords,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(ui, "Check off items with", Some("Typing this text checks a list item."), c, |ui| {
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.list_check_trigger).desired_width(110.0))
                .changed();
        });
        row_divider(ui, c);
        row_control(ui, "Default list style", Some("What plain lines in a list note become."), c, |ui| {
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
        row_divider(ui, c);
        row_control(ui, "When an item is checked", None, c, |ui| {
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
    });

    section_title(ui, "Math & Conversions", c);
    settings_card(ui, c, |ui| {
        row_control(ui, "Decimal digits", None, c, |ui| {
            let mut digits = settings.math_significant_digits;
            ui.label(RichText::new(format!("{digits}")).size(12.0).color(c.subtle));
            if ui.add(egui::Slider::new(&mut digits, 0..=7).show_value(false)).changed() {
                settings.set_math_significant_digits(digits);
                *changed = true;
            }
        });
        row_divider(ui, c);
        row_toggle(
            ui,
            "Use thousands separators",
            Some("Formats numbers like 1,234.56."),
            &mut settings.math_thousands_separator,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(ui, "Previous answer keyword", None, c, |ui| {
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.math_ans_keyword).desired_width(90.0))
                .changed();
        });
        row_divider(ui, c);
        row_control(ui, "Primary & secondary currency", None, c, |ui| {
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.math_secondary_currency).desired_width(52.0))
                .changed();
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.math_primary_currency_symbol).desired_width(34.0))
                .changed();
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.math_primary_currency).desired_width(52.0))
                .changed();
        });
        row_divider(ui, c);
        row_toggle(
            ui,
            "Auto-refresh currency rates daily",
            Some("Requires Currency Rate Fetching enabled in Privacy."),
            &mut settings.math_update_currency_daily,
            c,
            changed,
        );
        row_divider(ui, c);
        let status_copy = state.currency_status.clone();
        row_control(ui, "Currency rates", status_copy.as_deref(), c, |ui| {
            if ui.button("Refresh Now").clicked() {
                if !settings.privacy_allow_currency_rates {
                    state.currency_privacy_warning = true;
                    state.currency_status =
                        Some("Blocked by Privacy settings: enable Currency Rate Fetching first.".into());
                } else {
                    state.currency_privacy_warning = false;
                    actions.push(SettingsAction::RefreshCurrencyRates);
                }
            }
        });
        row_divider(ui, c);
        row_control(ui, "Custom currency rates", Some("Units per 1 USD."), c, |ui| {
            if ui.button("Add").clicked() {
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
            ui.add(egui::TextEdit::singleline(&mut state.custom_rate_val).hint_text("155.0").desired_width(70.0));
            ui.add(egui::TextEdit::singleline(&mut state.custom_rate_code).hint_text("JPY").desired_width(60.0));
        });
        let mut remove_code: Option<String> = None;
        for (code, rate) in &settings.math_custom_rates {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{code} = {rate}")).monospace().size(12.0).color(c.subtle));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Remove").clicked() {
                        remove_code = Some(code.clone());
                    }
                });
            });
        }
        if let Some(code) = remove_code {
            settings.math_custom_rates.remove(&code);
            *changed = true;
        }
    });
}

fn render_shortcuts_tab(
    ui: &mut egui::Ui,
    c: SettingsColors,
    actions: &mut Vec<SettingsAction>,
) {
    section_title(ui, "Keyboard Shortcuts", c);
    let rows: &[(&str, &str)] = &[
        ("New Note", "Cmd+N"),
        ("Previous / Next Note", "Cmd+[ / Cmd+]"),
        ("Jump to Front", "Cmd+1"),
        ("Move Note to Front", "Cmd+Shift+1"),
        ("Delete Note", "Cmd+D"),
        ("Search Notes", "Cmd+F"),
        ("Find and Replace", "Cmd+Shift+F"),
        ("Swap Ephemeral / Slotted", "Cmd+T"),
        ("Toggle Split Screen", "Cmd+Shift+T"),
        ("Jump to Planet Slot 1..9", "Cmd+1 .. Cmd+9"),
        ("Pin Window to Top", "Cmd+P"),
        ("Increase / Decrease Text Size", "Cmd++ / Cmd+-"),
        ("Quick Export", "Cmd+S"),
        ("Open Settings", "Cmd+,"),
        ("Bold / Italic / Underline", "Cmd+B / Cmd+I / Cmd+U"),
        ("Strikethrough / Heading / Comment", "Cmd+Shift+X / Cmd+Shift+H / Cmd+/"),
        ("Move Line Up / Down", "Alt+Up / Alt+Down"),
        ("Toggle Checkbox / Cycle Marker", "Cmd+Shift+K / Cmd+Shift+M"),
        ("Raw Paste", "Cmd+Shift+V"),
    ];
    settings_card(ui, c, |ui| {
        for (idx, (title, keys)) in rows.iter().enumerate() {
            if idx > 0 {
                row_divider(ui, c);
            }
            row_control(ui, title, None, c, |ui| {
                Frame::new()
                    .fill(c.ctrl_bg)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.label(RichText::new(*keys).monospace().size(11.5).color(c.fg));
                    });
            });
        }
    });

    section_title(ui, "Wayland / Hyprland Global Hotkey", c);
    let snippet = "bind = ALT, A, exec, rustnotes --url antinote://x-callback-url/hotkey";
    settings_card(ui, c, |ui| {
        row_control(ui, snippet, None, c, |ui| {
            if ui.button("Copy").clicked() {
                actions.push(SettingsAction::CopyText {
                    text: snippet.to_owned(),
                    label: "Hyprland bind".to_owned(),
                });
            }
        });
    });
}

fn render_export_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    c: SettingsColors,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    section_title(ui, "Export Options", c);
    settings_card(ui, c, |ui| {
        row_toggle(ui, "Omit first-line keyword on export", None, &mut settings.export_omit_keyword, c, changed);
        row_divider(ui, c);
        row_toggle(ui, "Use first non-empty line as title", None, &mut settings.export_first_line_as_title, c, changed);
        row_divider(ui, c);
        row_control(ui, "Quick Export (Cmd+S)", None, c, |ui| {
            let current = settings
                .quick_export_destination
                .map(|d| format!("{d:?}"))
                .unwrap_or_else(|| "PlainText".into());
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
                            .selectable_label(settings.quick_export_destination == Some(dest), format!("{dest:?}"))
                            .clicked()
                        {
                            settings.quick_export_destination = Some(dest);
                            *changed = true;
                        }
                    }
                });
        });
        row_divider(ui, c);
        row_control(ui, "Obsidian vault name", None, c, |ui| {
            *changed |= ui
                .add(egui::TextEdit::singleline(&mut settings.obsidian_vault).desired_width(180.0))
                .changed();
        });
        row_divider(ui, c);
        row_control(ui, "Custom URL template", Some("Supports {TITLE}, {CONTENT}, {DATE}."), c, |ui| {
            *changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut settings.custom_export_url_scheme)
                        .hint_text("myapp://new?title={TITLE}&body={CONTENT}")
                        .desired_width(240.0),
                )
                .changed();
        });
    });

    section_title(ui, "Export Now", c);
    settings_card(ui, c, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (label, dest) in [
                ("Export .txt", ExportDestination::PlainText),
                ("Export .md", ExportDestination::Markdown),
                ("Export .pdf", ExportDestination::Pdf),
                ("Obsidian", ExportDestination::Obsidian),
                ("Bear", ExportDestination::Bear),
                ("Custom URL", ExportDestination::CustomUrl),
            ] {
                if ui.button(label).clicked() {
                    actions.push(SettingsAction::ExportNote(dest));
                }
            }
            if ui.button("Export All (.zip)").clicked() {
                actions.push(SettingsAction::ExportAllZip);
            }
        });
    });
}

fn render_extensions_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    extensions: &ExtensionRegistry,
    data_dir: &Path,
    c: SettingsColors,
    state: &mut SettingsUiState,
    changed: &mut bool,
    actions: &mut Vec<SettingsAction>,
) {
    section_title(ui, "Extensions", c);
    settings_card(ui, c, |ui| {
        row_toggle(
            ui,
            "Enable :: command extensions",
            None,
            &mut settings.enable_extensions,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(ui, "Extension folder & reload", None, c, |ui| {
            if ui.button("Open Folder").clicked() {
                let ext_dir = settings
                    .custom_extensions_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| data_dir.join("extensions"));
                actions.push(SettingsAction::OpenFolder(ext_dir));
            }
            if ui.button("Reload").clicked() {
                actions.push(SettingsAction::ReloadExtensions);
            }
            ui.add(
                egui::TextEdit::singleline(&mut state.ext_filter)
                    .hint_text("Filter...")
                    .desired_width(140.0),
            );
        });
    });

    if !extensions.warnings().is_empty() {
        ui.add_space(6.0);
        for w in extensions.warnings() {
            ui.label(RichText::new(format!("Warning: {w}")).size(11.5).color(Color32::from_rgb(235, 160, 72)));
        }
    }

    section_title(ui, "Available Commands", c);
    settings_card(ui, c, |ui| {
        let cmds = extensions.autocomplete(&state.ext_filter);
        for (idx, cmd) in cmds.iter().enumerate() {
            if idx > 0 {
                row_divider(ui, c);
            }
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
                        .size(12.0)
                        .color(Color32::from_rgb(155, 198, 211)),
                );
                ui.label(RichText::new(&cmd.description).size(12.0).color(c.subtle));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(type_badge).size(10.5).color(c.subtle));
                });
            });
        }
    });
}

fn render_privacy_tab(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    c: SettingsColors,
    changed: &mut bool,
) {
    section_title(ui, "Network & Privacy Gates", c);
    settings_card(ui, c, |ui| {
        row_toggle(
            ui,
            "Daily currency rates",
            Some(DEFAULT_RATES_ENDPOINT),
            &mut settings.privacy_allow_currency_rates,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Extension updates",
            Some("https://api.github.com"),
            &mut settings.privacy_allow_extension_updates,
            c,
            changed,
        );
        row_divider(ui, c);
        row_toggle(
            ui,
            "Extension declared APIs",
            Some("Manifest officialEndpoints only."),
            &mut settings.privacy_allow_extension_network,
            c,
            changed,
        );
        row_divider(ui, c);
        row_control(
            ui,
            "Offline lockdown",
            Some("Disable all network permissions in one click."),
            c,
            |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Turn Everything Off").color(Color32::WHITE))
                            .fill(Color32::from_rgb(190, 48, 56))
                            .corner_radius(CornerRadius::same(6)),
                    )
                    .clicked()
                {
                    settings.turn_everything_off();
                    *changed = true;
                }
            },
        );
    });
}

fn paint_tab_icon(p: &egui::Painter, tab: SettingsTab, c: Pos2, color: Color32) {
    let st = Stroke::new(1.3_f32, color);
    match tab {
        SettingsTab::General => {
            p.circle_stroke(c, 5.2, st);
            p.circle_stroke(c, 2.0, st);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                p.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * 5.2, c.y + a.sin() * 5.2),
                        Pos2::new(c.x + a.cos() * 7.2, c.y + a.sin() * 7.2),
                    ],
                    st,
                );
            }
        }
        SettingsTab::Appearance => {
            for dx in [-4.5_f32, 0.0, 4.5] {
                let r = Rect::from_center_size(Pos2::new(c.x + dx, c.y), Vec2::new(4.2, 11.0));
                p.rect_stroke(r, CornerRadius::same(1), st, egui::StrokeKind::Inside);
            }
        }
        SettingsTab::Editor => {
            p.text(
                Pos2::new(c.x - 2.0, c.y),
                egui::Align2::CENTER_CENTER,
                "A",
                FontId::proportional(13.0),
                color,
            );
            p.line_segment([Pos2::new(c.x + 5.0, c.y - 6.0), Pos2::new(c.x + 5.0, c.y + 6.0)], st);
        }
        SettingsTab::Notes => {
            let r = Rect::from_center_size(c, Vec2::new(10.0, 12.5));
            p.rect_stroke(r, CornerRadius::same(2), st, egui::StrokeKind::Inside);
            p.line_segment([Pos2::new(c.x - 2.5, c.y - 2.0), Pos2::new(c.x + 2.5, c.y - 2.0)], st);
            p.line_segment([Pos2::new(c.x - 2.5, c.y + 1.5), Pos2::new(c.x + 2.5, c.y + 1.5)], st);
        }
        SettingsTab::Keywords => {
            p.line_segment([Pos2::new(c.x - 5.5, c.y + 5.5), Pos2::new(c.x + 5.5, c.y - 5.5)], st);
            p.circle_filled(Pos2::new(c.x + 4.5, c.y - 4.5), 1.8, color);
        }
        SettingsTab::Shortcuts => {
            let r = Rect::from_center_size(c, Vec2::splat(11.0));
            p.rect_stroke(r, CornerRadius::same(2), st, egui::StrokeKind::Inside);
            p.circle_stroke(c, 2.4, st);
        }
        SettingsTab::Export => {
            let r = Rect::from_min_max(Pos2::new(c.x - 5.0, c.y - 1.0), Pos2::new(c.x + 5.0, c.y + 6.0));
            p.line_segment([r.left_top(), r.left_bottom()], st);
            p.line_segment([r.left_bottom(), r.right_bottom()], st);
            p.line_segment([r.right_bottom(), r.right_top()], st);
            p.line_segment([Pos2::new(c.x, c.y + 2.0), Pos2::new(c.x, c.y - 6.0)], st);
            p.line_segment([Pos2::new(c.x - 3.0, c.y - 3.0), Pos2::new(c.x, c.y - 6.0)], st);
            p.line_segment([Pos2::new(c.x + 3.0, c.y - 3.0), Pos2::new(c.x, c.y - 6.0)], st);
        }
        SettingsTab::Extensions => {
            let r = Rect::from_center_size(c, Vec2::splat(10.0));
            p.rect_stroke(r, CornerRadius::same(2), st, egui::StrokeKind::Inside);
            p.circle_filled(Pos2::new(c.x + 5.5, c.y), 2.2, color);
        }
        SettingsTab::Privacy => {
            p.circle_stroke(c, 5.2, st);
            p.line_segment([Pos2::new(c.x - 6.0, c.y - 5.0), Pos2::new(c.x + 6.0, c.y + 5.0)], st);
        }
    }
}
