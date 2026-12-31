use std::path::Path;

use chrono::{DateTime, Local, Utc};
use rune::tok::motion;
use rune::{col, el, row, text, text_input, Color, Cursor, El, ScrollSpec, TextEdit, Tx};

use crate::domain::{
    AutoDeletePeriod, BackupInterval, CheckedItemAction, ColorMode, ExportDestination, ListStyle,
    NewNoteAfter, PaperOpacity, PaperType, Settings, TextSize, VoidAutoEmpty, DEFAULT_FONT_FAMILY,
};
use crate::extensions::ExtensionRegistry;
use crate::integrations::currency::DEFAULT_RATES_ENDPOINT;
use crate::integrations::sync::SyncState;
use crate::integrations::updater::{UpdateState, CURRENT_VERSION, DEFAULT_RELEASES_API_URL};
use crate::storage::BackupInfo;
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::{
    font_display_name, note_text_style, ui_text_style, FontFilter, FontRegistry, FontSourceKind,
};
use crate::ui::scrollbar::with_vertical_scrollbar;
use crate::ui::theme::{contrast_ink, hex_to_color, ThemePalette, ThemeRegistry};
use crate::ui::MOD_LABEL;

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
    Sync,
    Privacy,
}

impl SettingsTab {
    const ALL: [SettingsTab; 10] = [
        Self::General,
        Self::Appearance,
        Self::Editor,
        Self::Notes,
        Self::Keywords,
        Self::Shortcuts,
        Self::Export,
        Self::Extensions,
        Self::Sync,
        Self::Privacy,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Editor => "Editor",
            Self::Notes => "Notes",
            Self::Keywords => "Keywords",
            Self::Shortcuts => "Shortcuts",
            Self::Export => "Export",
            Self::Extensions => "Extensions",
            Self::Sync => "Sync",
            Self::Privacy => "Privacy",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsUiState {
    pub open: bool,
    pub tab: SettingsTab,
    pub theme_draft: ThemePalette,
    pub theme_name_edit: TextEdit,
    pub theme_bg_edit: TextEdit,
    pub theme_fg_edit: TextEdit,
    pub theme_accent_edit: TextEdit,
    pub font_search_edit: TextEdit,
    pub font_filter: FontFilter,
    pub show_all_fonts: bool,
    pub custom_rate_code: TextEdit,
    pub custom_rate_val: TextEdit,
    pub obsidian_vault_edit: TextEdit,
    pub custom_export_url_edit: TextEdit,
    pub sync_url_edit: TextEdit,
    pub sync_token_edit: TextEdit,
    pub sync_show_token: bool,
    pub sync_health_status: Option<String>,
    pub sync_device_id: String,
    pub sync_pending_count: usize,
    pub sync_last_at: Option<DateTime<Utc>>,
    pub currency_status: Option<String>,
    pub backups: Vec<BackupInfo>,
}

impl SettingsUiState {
    pub fn new(initial_theme: ThemePalette, settings: &Settings) -> Self {
        let base_name = initial_theme.name.clone();
        let mut draft = initial_theme;
        draft.name = format!("{base_name} Custom");
        Self {
            open: false,
            tab: SettingsTab::Appearance,
            theme_name_edit: TextEdit::new(&draft.name),
            theme_bg_edit: TextEdit::new(&draft.background),
            theme_fg_edit: TextEdit::new(&draft.type_main),
            theme_accent_edit: TextEdit::new(&draft.accent1_main),
            font_search_edit: TextEdit::default(),
            font_filter: FontFilter::All,
            show_all_fonts: false,
            theme_draft: draft,
            custom_rate_code: TextEdit::default(),
            custom_rate_val: TextEdit::default(),
            obsidian_vault_edit: TextEdit::new(&settings.obsidian_vault),
            custom_export_url_edit: TextEdit::new(&settings.custom_export_url_scheme),
            sync_url_edit: TextEdit::new(&settings.sync_server_url),
            sync_token_edit: TextEdit::new(&settings.sync_auth_token),
            sync_show_token: false,
            sync_health_status: None,
            sync_device_id: String::new(),
            sync_pending_count: 0,
            sync_last_at: None,
            currency_status: None,
            backups: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct SettingsColors {
    win_bg: Color,
    toolbar_bg: Color,
    card_bg: Color,
    card_border: Color,
    divider: Color,
    fg: Color,
    subtle: Color,
    ctrl_bg: Color,
    accent: Color,
    accent_ink: Color,
    is_dark: bool,
}

impl SettingsColors {
    fn from_theme(theme: &ThemePalette) -> Self {
        if theme.is_dark_theme {
            let accent = Color::srgb_u8(56, 190, 255);
            Self {
                win_bg: Color::srgb_u8(30, 31, 32),
                toolbar_bg: Color::srgb_u8(38, 39, 41),
                card_bg: Color::srgb_u8(38, 40, 41),
                card_border: Color::srgb_u8(56, 58, 60),
                divider: Color::srgb_u8(52, 54, 56),
                fg: Color::srgb_u8(240, 242, 244),
                subtle: Color::srgb_u8(174, 178, 182),
                ctrl_bg: Color::srgb_u8(56, 58, 60),
                accent,
                accent_ink: contrast_ink(accent),
                is_dark: true,
            }
        } else {
            let accent = Color::srgb_u8(0, 98, 204);
            Self {
                win_bg: Color::srgb_u8(242, 242, 245),
                toolbar_bg: Color::srgb_u8(234, 234, 238),
                card_bg: Color::srgb_u8(255, 255, 255),
                card_border: Color::srgb_u8(216, 216, 224),
                divider: Color::srgb_u8(228, 228, 234),
                fg: Color::srgb_u8(28, 28, 32),
                subtle: Color::srgb_u8(90, 90, 98),
                ctrl_bg: Color::srgb_u8(232, 232, 238),
                accent,
                accent_ink: contrast_ink(accent),
                is_dark: false,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn view_settings_modal(
    settings: &Settings,
    themes: &ThemeRegistry,
    fonts: &FontRegistry,
    extensions: &ExtensionRegistry,
    data_dir: &Path,
    active_theme: &ThemePalette,
    state: &SettingsUiState,
    update_state: &UpdateState,
    sync_state: &SyncState,
    win_w: f32,
    win_h: f32,
) -> Option<El> {
    if !state.open {
        return None;
    }

    let c = SettingsColors::from_theme(active_theme);
    let compact = win_w < 520.0 || win_h < 360.0;
    let pad = if compact { 10.0 } else { 16.0 };
    let panel_w = (win_w - pad * 2.0).clamp(280.0, 760.0);
    let panel_h = (win_h - pad * 2.0).clamp(220.0, 620.0);

    // Compact single-row tab strip (horizontally scrollable on narrow windows, never wrapping)
    let mut tabs_row = row()
        .key("settings-tabs")
        .gap(if compact { 2.0 } else { 3.0 })
        .pr(if compact { 14.0 } else { 4.0 })
        .items_center();
    for tab in SettingsTab::ALL {
        let active = tab == state.tab;
        tabs_row = tabs_row.child(
            el()
                .key(format!("settings-tab-{}", tab.label()))
                .role("tab")
                .label(tab.label())
                .shrink_by(0.0)
                .px(if compact { 5.5 } else { 8.0 })
                .py(4.0)
                .radius(6.0)
                .fill(if active { c.accent } else { Color::TRANSPARENT })
                .hover(if active {
                    c.accent.brightness(1.06)
                } else {
                    c.ctrl_bg.alpha(0.65)
                })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.settings_ui.tab = tab;
                    if tab == SettingsTab::Appearance {
                        s.fonts.ensure_system_fonts_loaded();
                    } else if tab == SettingsTab::Sync {
                        s.refresh_sync_ui_meta();
                    }
                    tx.scroll_into_view_in(
                        "settings-tabs-strip",
                        format!("settings-tab-{}", tab.label()),
                    );
                })
                .child(
                    text(tab.label())
                        .font(ui_text_style(if compact { 10.5 } else { 11.0 }, active))
                        .color(if active { c.accent_ink } else { c.fg }),
                ),
        );
    }

    let tabs_strip = el()
        .key("settings-tabs-strip")
        .grow(1.0)
        .min_w(0.0)
        .h(26.0)
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(if compact { 24.0 } else { 14.0 })
        .child(tabs_row);

    let done_bg = if c.is_dark {
        Color::srgb_u8(62, 66, 70)
    } else {
        c.card_bg
    };
    let done_border = if c.is_dark {
        Color::srgba_u8(255, 255, 255, 56)
    } else {
        Color::srgb_u8(172, 174, 186)
    };

    let mut toolbar = row()
        .key("settings-toolbar")
        .w_full()
        .px(if compact { 8.0 } else { 12.0 })
        .py(5.0)
        .gap(6.0)
        .items_center()
        .justify_between()
        .fill(c.toolbar_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.divider)
        .child(tabs_strip);

    if win_w < 680.0 {
        let current_tab = state.tab;
        toolbar = toolbar.child(
            el()
                .key("settings-tabs-next")
                .role("button")
                .label("More settings tabs")
                .shrink_by(0.0)
                .size(24.0, 24.0)
                .center()
                .radius(6.0)
                .fill(done_bg)
                .border(1.0, done_border)
                .hover(c.accent.alpha(0.22))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    let idx = SettingsTab::ALL
                        .iter()
                        .position(|&t| t == current_tab)
                        .unwrap_or(0);
                    let next = SettingsTab::ALL[(idx + 1) % SettingsTab::ALL.len()];
                    s.settings_ui.tab = next;
                    if next == SettingsTab::Appearance {
                        s.fonts.ensure_system_fonts_loaded();
                    } else if next == SettingsTab::Sync {
                        s.refresh_sync_ui_meta();
                    }
                    tx.scroll_into_view_in(
                        "settings-tabs-strip",
                        format!("settings-tab-{}", next.label()),
                    );
                })
                .child(text("›").font(ui_text_style(13.0, true)).color(c.fg)),
        );
    }

    toolbar = toolbar.child(
        el()
            .key("settings-close")
            .role("button")
            .label("Close Settings")
            .shrink_by(0.0)
            .px(10.0)
            .py(4.0)
            .radius(6.0)
            .fill(done_bg)
            .border(1.0, done_border)
            .hover(c.accent.alpha(0.22))
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.settings_ui.open = false;
                s.focus_active_editor(tx);
            })
            .child(text("Done").font(ui_text_style(11.0, true)).color(c.fg)),
    );

    let tab_body = match state.tab {
        SettingsTab::General => view_tab_general(settings, update_state, c),
        SettingsTab::Appearance => {
            view_tab_appearance(settings, themes, fonts, active_theme, state, c)
        }
        SettingsTab::Editor => view_tab_editor(settings, c),
        SettingsTab::Notes => view_tab_notes(settings, data_dir, state, c),
        SettingsTab::Keywords => view_tab_keywords(settings, state, c),
        SettingsTab::Shortcuts => view_tab_shortcuts(c),
        SettingsTab::Export => view_tab_export(settings, state, c),
        SettingsTab::Extensions => view_tab_extensions(settings, extensions, data_dir, c),
        SettingsTab::Sync => view_tab_sync(settings, state, sync_state, c),
        SettingsTab::Privacy => view_tab_privacy(settings, c),
    };

    let sb_thumb = if c.is_dark {
        c.fg.alpha(0.42)
    } else {
        c.fg.alpha(0.36)
    };
    let sb_track = if c.is_dark {
        Color::srgba_u8(255, 255, 255, 20)
    } else {
        Color::srgba_u8(0, 0, 0, 18)
    };
    let scroll = with_vertical_scrollbar(
        "settings-scroll",
        col()
            .key("settings-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .clip_soft(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(
                col()
                    .w_full()
                    .padding(if compact { 10.0 } else { 12.0 })
                    .pr(if compact { 14.0 } else { 16.0 })
                    .gap(if compact { 9.0 } else { 10.0 })
                    .child(tab_body),
            ),
        sb_thumb,
        sb_track,
        18.0,
    );

    let panel = col()
        .key("settings-modal-panel")
        .role("dialog")
        .label("Settings")
        .w(panel_w)
        .h(panel_h)
        .max_w_frac(1.0)
        .max_h_frac(1.0)
        .radius(12.0)
        .fill(c.win_bg)
        .border(1.0, c.card_border)
        .shadow(12.0, 32.0, Color::srgba_u8(0, 0, 0, 130))
        .clip_rounded(12.0)
        .on_press(|_: &mut RustNotesApp| {})
        .child(toolbar)
        .child(scroll);

    let scrim = if c.is_dark {
        Color::srgba_u8(0, 0, 0, 205)
    } else {
        Color::srgba_u8(20, 18, 16, 155)
    };

    Some(
        el()
            .key("settings-modal-backdrop")
            .label("Close modal")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .w_full()
            .h_full()
            .padding(pad)
            .center()
            .fill(scrim)
            .backdrop_blur(4.0)
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.settings_ui.open = false;
                s.focus_active_editor(tx);
            })
            .child(panel),
    )
}

fn card(key: &str, title: &str, c: SettingsColors, rows: Vec<El>) -> El {
    let mut inner = col()
        .w_full()
        .radius(9.0)
        .fill(c.card_bg)
        .border(1.0, c.card_border);
    let len = rows.len();
    for (i, r) in rows.into_iter().enumerate() {
        inner = inner.child(r);
        if i + 1 < len {
            inner = inner.child(el().w_full().h(1.0).fill(c.divider));
        }
    }
    col()
        .key(key)
        .w_full()
        .gap(6.0)
        .child(
            text(title)
                .font(ui_text_style(11.5, true))
                .color(c.subtle)
                .pl(4.0),
        )
        .child(inner)
}

fn toggle_row(
    key: &str,
    label: &str,
    desc: Option<&str>,
    on: bool,
    c: SettingsColors,
    on_toggle: impl Fn(&mut RustNotesApp, &mut rune::Tx) + 'static,
) -> El {
    let mut left = col().grow(1.0).min_w(0.0).gap(2.0).child(
        text(label)
            .font(ui_text_style(12.5, false))
            .color(c.fg),
    );
    if let Some(d) = desc {
        left = left.child(
            text(d)
                .font(ui_text_style(11.0, false))
                .color(c.subtle)
                .wrap(),
        );
    }

    let knob = el()
        .key(format!("{key}-knob"))
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(if on { c.accent_ink } else { Color::WHITE })
        .absolute(if on { 18.0 } else { 2.0 }, 2.0)
        .motion(motion::SNAPPY);

    let switch = el()
        .key(key)
        .role("switch")
        .label(label)
        .checked(on)
        .size(36.0, 20.0)
        .radius(10.0)
        .fill(if on { c.accent } else { c.ctrl_bg })
        .cursor(Cursor::Pointer)
        .motion(motion::SNAPPY)
        .on_press(on_toggle)
        .child(knob);

    row()
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(12.0)
        .items_center()
        .justify_between()
        .child(left)
        .child(switch)
}

fn choice_row<T: Copy + PartialEq + 'static>(
    key: &str,
    label: &str,
    current: T,
    options: &[(&str, T)],
    c: SettingsColors,
    on_pick: impl Fn(&mut RustNotesApp, T, &mut rune::Tx) + Copy + 'static,
) -> El {
    let mut chips = row().gap(4.0).flex_wrap().items_center();
    for (idx, &(opt_label, val)) in options.iter().enumerate() {
        let active = current == val;
        chips = chips.child(
            el()
                .key(format!("{key}-{idx}"))
                .role("button")
                .label(opt_label)
                .px(8.0)
                .py(4.0)
                .radius(6.0)
                .fill(if active { c.accent } else { c.ctrl_bg })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| on_pick(s, val, tx))
                .child(
                    text(opt_label)
                        .font(ui_text_style(11.0, active))
                        .color(if active { c.accent_ink } else { c.fg }),
                ),
        );
    }

    row()
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(8.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .child(text(label).font(ui_text_style(12.5, false)).color(c.fg))
        .child(chips)
}

fn action_btn(
    key: &str,
    label: &str,
    primary: bool,
    c: SettingsColors,
    on_press: impl Fn(&mut RustNotesApp, &mut rune::Tx) + 'static,
) -> El {
    el()
        .key(key)
        .role("button")
        .label(label)
        .px(10.0)
        .py(5.0)
        .radius(6.0)
        .fill(if primary { c.accent } else { c.ctrl_bg })
        .hover(if primary {
            c.accent.brightness(1.08)
        } else {
            c.ctrl_bg.mix(c.fg, 0.1)
        })
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(
            text(label)
                .font(ui_text_style(11.5, primary))
                .color(if primary { c.accent_ink } else { c.fg }),
        )
}

fn view_updates_card(settings: &Settings, update_state: &UpdateState, c: SettingsColors) -> El {
    let status_text = match update_state {
        UpdateState::Idle => "Check GitHub Releases for newer versions.".to_owned(),
        UpdateState::Checking => "Checking for updates…".to_owned(),
        UpdateState::UpToDate { checked_version } => {
            format!("RustNotes v{checked_version} is up to date.")
        }
        UpdateState::Available(u) => format!("Version v{} is available.", u.version),
        UpdateState::Installing(u) => format!("Downloading and installing v{}…", u.version),
        UpdateState::ReadyToRestart(i) => {
            format!("Updated to v{}. Restart RustNotes to finish.", i.version)
        }
        UpdateState::Failed { message, .. } => format!("Update failed: {message}"),
    };

    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(format!("RustNotes v{CURRENT_VERSION}"))
                .font(ui_text_style(12.5, true))
                .color(c.fg),
        )
        .child(
            text(status_text)
                .font(ui_text_style(11.5, false))
                .color(c.subtle)
                .wrap(),
        );

    if let UpdateState::Available(u) = update_state {
        if !u.notes_summary.is_empty() {
            info = info.child(
                text(u.notes_summary.clone())
                    .font(ui_text_style(11.0, false))
                    .color(c.subtle)
                    .wrap(),
            );
        }
    }

    let mut actions = row().gap(6.0).flex_wrap().items_center();
    match update_state {
        UpdateState::Idle | UpdateState::UpToDate { .. } => {
            actions = actions.child(action_btn(
                "upd-check",
                "Check for Updates",
                false,
                c,
                |s, _| s.start_update_check(true),
            ));
        }
        UpdateState::Checking => {
            actions = actions.child(
                el()
                    .key("upd-checking")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(c.ctrl_bg.alpha(0.6))
                    .child(
                        text("Checking for updates…")
                            .font(ui_text_style(11.5, false))
                            .color(c.subtle),
                    ),
            );
        }
        UpdateState::Available(u) => {
            let notes_url = u.html_url.clone();
            actions = actions
                .child(action_btn(
                    "upd-install",
                    "Install & Restart",
                    true,
                    c,
                    |s, _| s.start_update_install(),
                ))
                .child(action_btn(
                    "upd-notes",
                    "Release Notes",
                    false,
                    c,
                    move |_, tx| {
                        let _ = tx.open_url(&notes_url);
                    },
                ))
                .child(action_btn("upd-recheck", "Recheck", false, c, |s, _| {
                    s.start_update_check(true);
                }));
        }
        UpdateState::Installing(u) => {
            actions = actions.child(
                el()
                    .key("upd-installing")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(c.ctrl_bg.alpha(0.6))
                    .child(
                        text(format!("Downloading and installing v{}…", u.version))
                            .font(ui_text_style(11.5, false))
                            .color(c.subtle),
                    ),
            );
        }
        UpdateState::ReadyToRestart(_) => {
            actions = actions.child(
                el()
                    .key("upd-ready")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(c.accent.alpha(0.16))
                    .child(
                        text("Restart required")
                            .font(ui_text_style(11.5, true))
                            .color(c.accent),
                    ),
            );
        }
        UpdateState::Failed { release_url, .. } => {
            let url = release_url.clone();
            actions = actions
                .child(action_btn(
                    "upd-check",
                    "Check for Updates",
                    false,
                    c,
                    |s, _| s.start_update_check(true),
                ))
                .child(action_btn(
                    "upd-release-page",
                    "Release Page",
                    false,
                    c,
                    move |_, tx| {
                        let _ = tx.open_url(&url);
                    },
                ));
        }
    }

    let status_row = col()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(info)
        .child(actions);

    card(
        "gen-updates",
        "Updates",
        c,
        vec![
            status_row,
            toggle_row(
                "set-auto-update",
                "Check for updates automatically on launch",
                Some("Checks GitHub Releases in the background when RustNotes starts."),
                settings.privacy_allow_update_checks,
                c,
                |s, _| {
                    s.settings.privacy_allow_update_checks =
                        !s.settings.privacy_allow_update_checks;
                    s.save_settings();
                },
            ),
        ],
    )
}

fn view_tab_general(settings: &Settings, update_state: &UpdateState, c: SettingsColors) -> El {
    col()
        .w_full()
        .gap(12.0)
        .child(view_updates_card(settings, update_state, c))
        .child(card(
            "gen-startup",
            "Startup & Window",
            c,
            vec![
                toggle_row(
                    "set-start-new",
                    "Start with a new note",
                    Some("Create a fresh blank ephemeral note on launch when front note has text."),
                    settings.start_with_new_note,
                    c,
                    |s, _| {
                        s.settings.start_with_new_note = !s.settings.start_with_new_note;
                        s.save_settings();
                    },
                ),
                choice_row(
                    "set-new-after",
                    "New note after focus loss",
                    settings.new_note_after,
                    &[
                        ("Never", NewNoteAfter::Never),
                        ("Always", NewNoteAfter::Always),
                        ("3m", NewNoteAfter::Mins3),
                        ("30m", NewNoteAfter::Mins30),
                        ("1h", NewNoteAfter::Hour1),
                        ("1d", NewNoteAfter::Day1),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.new_note_after = v;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-restore-pin",
                    "Restore always-on-top pin state",
                    None,
                    settings.restore_pin_state,
                    c,
                    |s, _| {
                        s.settings.restore_pin_state = !s.settings.restore_pin_state;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-slotted-main",
                    "Open in Slotted space by default",
                    None,
                    settings.use_slotted_as_main,
                    c,
                    |s, _| {
                        s.settings.use_slotted_as_main = !s.settings.use_slotted_as_main;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-split-orient",
                    "Horizontal split screen (left / right)",
                    Some("Off splits vertically (top / bottom)."),
                    settings.split_horizontally,
                    c,
                    |s, _| {
                        s.settings.split_horizontally = !s.settings.split_horizontally;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-always-slot-bar",
                    "Always show floating planet slot bar",
                    None,
                    settings.always_show_slot_bar,
                    c,
                    |s, _| {
                        s.settings.always_show_slot_bar = !s.settings.always_show_slot_bar;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-slot-shortcuts",
                    &format!("Enable {MOD_LABEL}+1..9 slotted shortcuts"),
                    None,
                    settings.enable_slot_number_shortcuts,
                    c,
                    |s, _| {
                        s.settings.enable_slot_number_shortcuts =
                            !s.settings.enable_slot_number_shortcuts;
                        s.save_settings();
                    },
                ),
            ],
        ))
        .child(card(
            "gen-timer",
            "Timer Alerts",
            c,
            vec![
                toggle_row(
                    "set-timer-notif",
                    "Desktop notification on finish",
                    None,
                    settings.timer_finish_notification,
                    c,
                    |s, _| {
                        s.settings.timer_finish_notification =
                            !s.settings.timer_finish_notification;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-timer-full",
                    "Show fullscreen alert on finish",
                    None,
                    settings.timer_finish_fullscreen,
                    c,
                    |s, _| {
                        s.settings.timer_finish_fullscreen = !s.settings.timer_finish_fullscreen;
                        s.save_settings();
                    },
                ),
            ],
        ))
}

const MAX_VISIBLE_FONTS: usize = 120;

fn font_badge(label: &str, c: SettingsColors) -> El {
    el()
        .px(6.0)
        .py(2.0)
        .radius(4.0)
        .fill(c.ctrl_bg)
        .child(
            text(label.to_owned())
                .font(ui_text_style(10.0, false))
                .color(c.subtle),
        )
}

fn view_font_card(
    settings: &Settings,
    fonts: &FontRegistry,
    active_theme: &ThemePalette,
    state: &SettingsUiState,
    c: SettingsColors,
) -> El {
    let active_display = font_display_name(&settings.font_family);
    let active_meta = match fonts.find(&settings.font_family) {
        Some(opt) => {
            let src = match opt.source {
                FontSourceKind::Bundled => "Built-in",
                FontSourceKind::Custom => "Custom",
                FontSourceKind::System => "System",
            };
            if opt.monospace {
                format!("{active_display} · {src} · Monospace")
            } else {
                format!("{active_display} · {src}")
            }
        }
        None => format!("{active_display} · Not installed (using {DEFAULT_FONT_FAMILY} fallback)"),
    };

    let mut header_actions = row().gap(6.0).items_center().child(action_btn(
        "font-import",
        "Import Font…",
        false,
        c,
        |s, tx| {
            s.pick_font_files_to_import(tx);
        },
    ));
    if !settings.font_family.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY) {
        header_actions = header_actions.child(action_btn(
            "font-reset",
            "Reset",
            false,
            c,
            |s, tx| {
                s.reset_font_family(tx);
            },
        ));
    }

    let header_row = row()
        .w_full()
        .px(12.0)
        .py(7.0)
        .gap(10.0)
        .items_center()
        .justify_between()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text("Editor font")
                        .font(ui_text_style(12.5, false))
                        .color(c.fg),
                )
                .child(
                    text(active_meta)
                        .font(ui_text_style(11.0, false))
                        .color(c.subtle)
                        .truncate(),
                ),
        )
        .child(header_actions);

    let preview_bg = hex_to_color(&active_theme.background);
    let preview_fg = hex_to_color(&active_theme.type_main);
    let preview_subtle = hex_to_color(&active_theme.type_subtle_plus);
    let preview_accent = hex_to_color(&active_theme.accent3_main);
    let preview_size = settings.effective_font_px().clamp(12.0, 18.0);

    let preview_row = col()
        .w_full()
        .px(12.0)
        .py(6.0)
        .child(
            col()
                .key("font-live-preview")
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(3.0)
                .radius(7.0)
                .fill(preview_bg)
                .border(1.0, c.card_border)
                .child(
                    text(format!("{active_display} — Quick Note Preview (0O 1lI -> !=)"))
                        .font(note_text_style(preview_size, true, false))
                        .color(preview_fg)
                        .truncate(),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .flex_wrap()
                        .items_center()
                        .child(
                            text("Italic emphasis & markdown")
                                .font(note_text_style(
                                    (preview_size - 2.0).max(11.0),
                                    false,
                                    true,
                                ))
                                .color(preview_subtle),
                        )
                        .child(
                            text("$42.50 + 18% = $50.15")
                                .font(note_text_style(
                                    (preview_size - 2.0).max(11.0),
                                    true,
                                    false,
                                ))
                                .color(preview_accent),
                        ),
                ),
        );

    let query = state.font_search_edit.text.as_str();
    let filtered = fonts.filtered(query, state.font_filter);
    let total_matches = filtered.len();
    let visible_limit = if state.show_all_fonts {
        total_matches
    } else {
        total_matches.min(MAX_VISIBLE_FONTS)
    };

    let mut search_box = row()
        .grow(1.0)
        .min_w(160.0)
        .px(8.0)
        .py(4.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .fill(c.ctrl_bg)
        .child(
            text_input(&state.font_search_edit, ui_text_style(12.0, false))
                .key("font-search")
                .label("Filter fonts")
                .single_line()
                .placeholder("Filter fonts…", c.subtle.alpha(0.65))
                .color(c.fg)
                .grow(1.0)
                .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.font_search_edit)
                .on_input_change(|s: &mut RustNotesApp, _| {
                    s.settings_ui.show_all_fonts = false;
                }),
        );
    if !query.is_empty() {
        search_box = search_box.child(
            el()
                .key("font-search-clear")
                .role("button")
                .label("Clear font filter")
                .px(4.0)
                .py(1.0)
                .radius(4.0)
                .hover(c.card_border)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp| {
                    s.settings_ui.font_search_edit.replace_text("");
                    s.settings_ui.show_all_fonts = false;
                })
                .child(text("×").font(ui_text_style(12.0, true)).color(c.subtle)),
        );
    }

    let mut filter_options: Vec<(&str, FontFilter)> = vec![
        ("All", FontFilter::All),
        ("Mono", FontFilter::Monospace),
        ("Proportional", FontFilter::Proportional),
    ];
    if fonts.has_custom_fonts() {
        filter_options.push(("Custom", FontFilter::Custom));
    }

    let mut filter_chips = row().gap(4.0).items_center().flex_wrap();
    for (idx, (label, kind)) in filter_options.into_iter().enumerate() {
        let active = state.font_filter == kind;
        filter_chips = filter_chips.child(
            el()
                .key(format!("font-filter-{idx}"))
                .role("button")
                .label(label)
                .px(8.0)
                .py(4.0)
                .radius(6.0)
                .fill(if active { c.accent } else { c.ctrl_bg })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp| {
                    s.settings_ui.font_filter = kind;
                    s.settings_ui.show_all_fonts = false;
                })
                .child(
                    text(label)
                        .font(ui_text_style(11.0, active))
                        .color(if active { c.accent_ink } else { c.fg }),
                ),
        );
    }

    let controls_row = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .child(search_box)
        .child(filter_chips);

    let mut list_col = col().key("font-list-items").w_full().padding(6.0).gap(2.0);
    if filtered.is_empty() {
        list_col = list_col.child(
            el()
                .key("font-list-empty")
                .w_full()
                .py(28.0)
                .center()
                .child(
                    text("No fonts match your filter.")
                        .font(ui_text_style(11.5, false))
                        .color(c.subtle),
                ),
        );
    } else {
        for opt in filtered.into_iter().take(visible_limit) {
            let active = settings.font_family.eq_ignore_ascii_case(&opt.family);
            let family_for_pick = opt.family.clone();
            let mut badges = row().gap(4.0).items_center();
            if opt.monospace {
                badges = badges.child(font_badge("Mono", c));
            }
            match opt.source {
                FontSourceKind::Bundled => badges = badges.child(font_badge("Built-in", c)),
                FontSourceKind::Custom => badges = badges.child(font_badge("Custom", c)),
                FontSourceKind::System => {}
            }

            let select_btn = row()
                .key(format!("font-opt-{}", opt.family))
                .role("button")
                .label(opt.display_name.clone())
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .radius(6.0)
                .items_center()
                .justify_between()
                .fill(if active {
                    c.accent.alpha(0.16)
                } else {
                    Color::TRANSPARENT
                })
                .hover(if active {
                    c.accent.alpha(0.22)
                } else {
                    c.ctrl_bg.alpha(0.6)
                })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.select_font_family(family_for_pick.clone(), tx);
                })
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(6.0)
                        .items_center()
                        .child(
                            text(if active { "✓" } else { " " })
                                .font(ui_text_style(11.5, true))
                                .color(c.accent)
                                .w(12.0),
                        )
                        .child(
                            text(opt.display_name.clone())
                                .font(ui_text_style(12.0, active))
                                .color(if active { c.accent } else { c.fg })
                                .truncate(),
                        ),
                )
                .child(badges);

            let mut item_row = row()
                .key(format!("font-row-{}", opt.family))
                .w_full()
                .gap(4.0)
                .items_center()
                .child(select_btn);
            if opt.source == FontSourceKind::Custom {
                let family_for_remove = opt.family.clone();
                item_row = item_row.child(
                    el()
                        .key(format!("font-remove-{}", opt.family))
                        .role("button")
                        .label(format!("Remove {}", opt.display_name))
                        .px(7.0)
                        .py(5.0)
                        .radius(5.0)
                        .fill(c.ctrl_bg)
                        .hover(Color::srgba_u8(220, 68, 68, 55))
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                            s.remove_custom_font(&family_for_remove, tx);
                        })
                        .child(
                            text("Remove")
                                .font(ui_text_style(10.5, false))
                                .color(c.subtle),
                        ),
                );
            }
            list_col = list_col.child(item_row);
        }

        if total_matches > visible_limit {
            list_col = list_col.child(
                row()
                    .key("font-list-show-all-row")
                    .w_full()
                    .px(8.0)
                    .py(8.0)
                    .items_center()
                    .justify_between()
                    .child(
                        text(format!(
                            "Showing {visible_limit} of {total_matches} fonts — type to filter"
                        ))
                        .font(ui_text_style(11.0, false))
                        .color(c.subtle),
                    )
                    .child(action_btn(
                        "font-show-all",
                        "Show All",
                        false,
                        c,
                        |s, _| {
                            s.settings_ui.show_all_fonts = true;
                        },
                    )),
            );
        }
    }

    let font_list = col()
        .key("font-list-scroll")
        .w_full()
        .h(184.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list_col);

    card(
        "app-font",
        "Font",
        c,
        vec![header_row, preview_row, controls_row, font_list],
    )
}

fn view_tab_appearance(
    settings: &Settings,
    themes: &ThemeRegistry,
    fonts: &FontRegistry,
    active_theme: &ThemePalette,
    state: &SettingsUiState,
    c: SettingsColors,
) -> El {
    let mut light_chips = row().gap(5.0).flex_wrap();
    for th in themes.light_themes() {
        let active = settings.light_theme.eq_ignore_ascii_case(&th.name);
        let name = th.name.clone();
        let bg_sw = hex_to_color(&th.background);
        let fg_sw = hex_to_color(&th.type_main);
        light_chips = light_chips.child(
            el()
                .key(format!("theme-light-{}", th.name))
                .role("button")
                .label(th.name.clone())
                .px(8.0)
                .py(4.0)
                .radius(7.0)
                .fill(bg_sw)
                .border(if active { 2.0 } else { 1.0 }, if active { c.accent } else { c.card_border })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp| {
                    s.settings.light_theme = name.clone();
                    s.save_settings();
                })
                .child(text(th.name.clone()).font(ui_text_style(11.0, active)).color(fg_sw)),
        );
    }

    let mut dark_chips = row().gap(5.0).flex_wrap();
    for th in themes.dark_themes() {
        let active = settings.dark_theme.eq_ignore_ascii_case(&th.name);
        let name = th.name.clone();
        let bg_sw = hex_to_color(&th.background);
        let fg_sw = hex_to_color(&th.type_main);
        dark_chips = dark_chips.child(
            el()
                .key(format!("theme-dark-{}", th.name))
                .role("button")
                .label(th.name.clone())
                .px(8.0)
                .py(4.0)
                .radius(7.0)
                .fill(bg_sw)
                .border(if active { 2.0 } else { 1.0 }, if active { c.accent } else { c.card_border })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut RustNotesApp| {
                    s.settings.dark_theme = name.clone();
                    s.save_settings();
                })
                .child(text(th.name.clone()).font(ui_text_style(11.0, active)).color(fg_sw)),
        );
    }

    let theme_maker = row()
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(8.0)
        .items_center()
        .flex_wrap()
        .child(
            text_input(&state.theme_name_edit, ui_text_style(11.5, false).mono())
                .key("tm-name")
                .label("Theme name")
                .single_line()
                .placeholder("Theme name", c.subtle.alpha(0.6))
                .color(c.fg)
                .w(140.0)
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(c.ctrl_bg)
                .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.theme_name_edit),
        )
        .child(
            text_input(&state.theme_bg_edit, ui_text_style(11.5, false).mono())
                .key("tm-bg")
                .label("Theme background hex")
                .single_line()
                .placeholder("#222626", c.subtle.alpha(0.6))
                .color(c.fg)
                .w(86.0)
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(c.ctrl_bg)
                .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.theme_bg_edit),
        )
        .child(
            text_input(&state.theme_fg_edit, ui_text_style(11.5, false).mono())
                .key("tm-fg")
                .label("Theme text hex")
                .single_line()
                .placeholder("#d6e3e3", c.subtle.alpha(0.6))
                .color(c.fg)
                .w(86.0)
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(c.ctrl_bg)
                .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.theme_fg_edit),
        )
        .child(
            text_input(&state.theme_accent_edit, ui_text_style(11.5, false).mono())
                .key("tm-accent")
                .label("Theme accent hex")
                .single_line()
                .placeholder("#88c0d0", c.subtle.alpha(0.6))
                .color(c.fg)
                .w(86.0)
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(c.ctrl_bg)
                .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.theme_accent_edit),
        )
        .child(action_btn("tm-save", "Save Theme", true, c, |s, tx| {
            let mut draft = s.settings_ui.theme_draft.clone();
            let name = s.settings_ui.theme_name_edit.text.trim();
            if !name.is_empty() {
                draft.name = name.to_owned();
            }
            draft.background = s.settings_ui.theme_bg_edit.text.trim().to_owned();
            draft.type_main = s.settings_ui.theme_fg_edit.text.trim().to_owned();
            draft.accent1_main = s.settings_ui.theme_accent_edit.text.trim().to_owned();
            let is_dark = draft.is_dark_theme;
            let saved_name = draft.name.clone();
            match s.themes.save_custom_theme(draft) {
                Ok(_) => {
                    if is_dark {
                        s.settings.dark_theme = saved_name.clone();
                    } else {
                        s.settings.light_theme = saved_name.clone();
                    }
                    s.save_settings();
                    s.show_toast(format!("Saved theme '{saved_name}'"), tx.t());
                }
                Err(e) => s.show_toast(format!("Theme save failed: {e}"), tx.t()),
            }
        }));

    col()
        .w_full()
        .gap(12.0)
        .child(card(
            "app-theme",
            "Theme & Typography",
            c,
            vec![
                choice_row(
                    "set-color-mode",
                    "Color mode",
                    settings.color_mode,
                    &[
                        ("System", ColorMode::System),
                        ("Light", ColorMode::Light),
                        ("Dark", ColorMode::Dark),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.color_mode = v;
                        s.save_settings();
                    },
                ),
                col()
                    .w_full()
                    .px(12.0)
                    .py(6.0)
                    .gap(4.0)
                    .child(text("Light theme").font(ui_text_style(11.5, false)).color(c.subtle))
                    .child(light_chips),
                col()
                    .w_full()
                    .px(12.0)
                    .py(6.0)
                    .gap(4.0)
                    .child(text("Dark theme").font(ui_text_style(11.5, false)).color(c.subtle))
                    .child(dark_chips),
                choice_row(
                    "set-text-size",
                    "Text size",
                    settings.text_size,
                    &[
                        ("XS", TextSize::Xs),
                        ("S", TextSize::S),
                        ("M", TextSize::M),
                        ("L", TextSize::L),
                        ("XL", TextSize::Xl),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.text_size = v;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-double-font",
                    "Double font size (presentation mode)",
                    None,
                    settings.double_font_size,
                    c,
                    |s, _| {
                        s.settings.double_font_size = !s.settings.double_font_size;
                        s.save_settings();
                    },
                ),
            ],
        ))
        .child(view_font_card(settings, fonts, active_theme, state, c))
        .child(card(
            "app-paper",
            "Stationery Paper & Translucency",
            c,
            vec![
                choice_row(
                    "set-paper",
                    "Paper ruling",
                    settings.paper_type,
                    &[
                        ("Blank", PaperType::Blank),
                        ("Lines", PaperType::Lines),
                        ("Dots", PaperType::Dots),
                        ("Small Grid", PaperType::SmallGrid),
                        ("Large Grid", PaperType::LargeGrid),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.paper_type = v;
                        s.save_settings();
                    },
                ),
                choice_row(
                    "set-paper-op",
                    "Paper opacity",
                    settings.paper_opacity,
                    &[
                        ("Subtle", PaperOpacity::Subtle),
                        ("Clear", PaperOpacity::Clear),
                        ("Bold", PaperOpacity::Bold),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.paper_opacity = v;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-translucent",
                    "Translucent window mode",
                    None,
                    settings.translucent_mode,
                    c,
                    |s, tx| {
                        s.settings.translucent_mode = !s.settings.translucent_mode;
                        s.save_settings();
                        tx.set_window_transparent(s.settings.translucent_mode);
                    },
                ),
                toggle_row(
                    "set-show-count",
                    "Show note counter in bottom bar",
                    None,
                    settings.show_note_count,
                    c,
                    |s, _| {
                        s.settings.show_note_count = !s.settings.show_note_count;
                        s.save_settings();
                    },
                ),
            ],
        ))
        .child(card("app-theme-maker", "Theme Maker (Name / Bg / Text / Accent)", c, vec![theme_maker]))
}

fn view_tab_editor(settings: &Settings, c: SettingsColors) -> El {
    col()
        .w_full()
        .gap(12.0)
        .child(card(
            "ed-lists",
            "Lists & Links",
            c,
            vec![
                toggle_row("ed-auto-cb", "Auto checkboxes ([] / [x])", None, settings.auto_checkboxes, c, |s, _| {
                    s.settings.auto_checkboxes = !s.settings.auto_checkboxes;
                    s.save_settings();
                }),
                toggle_row("ed-auto-bul", "Auto round bullets (- / *)", None, settings.auto_bullets, c, |s, _| {
                    s.settings.auto_bullets = !s.settings.auto_bullets;
                    s.save_settings();
                }),
                toggle_row("ed-auto-num", "Auto numbered lists (1.)", None, settings.auto_numbered_lists, c, |s, _| {
                    s.settings.auto_numbered_lists = !s.settings.auto_numbered_lists;
                    s.save_settings();
                }),
                choice_row(
                    "ed-list-style",
                    "Default list style",
                    settings.default_list_style,
                    &[
                        ("Checkboxes", ListStyle::Checkboxes),
                        ("Bullets", ListStyle::Bullets),
                        ("Numbered", ListStyle::Numbered),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.default_list_style = v;
                        s.save_settings();
                    },
                ),
                choice_row(
                    "ed-checked-act",
                    "When item is checked",
                    settings.checked_item_action,
                    &[
                        ("Stay", CheckedItemAction::StayInPlace),
                        ("Move bottom", CheckedItemAction::MoveToBottom),
                        ("Delete", CheckedItemAction::Delete),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.checked_item_action = v;
                        s.save_settings();
                    },
                ),
                toggle_row("ed-links", "Detect and highlight links", None, settings.detect_and_highlight_links, c, |s, _| {
                    s.settings.detect_and_highlight_links = !s.settings.detect_and_highlight_links;
                    s.save_settings();
                }),
                toggle_row("ed-short-links", "Shorten long links", None, settings.shorten_long_links, c, |s, _| {
                    s.settings.shorten_long_links = !s.settings.shorten_long_links;
                    s.save_settings();
                }),
            ],
        ))
        .child(card(
            "ed-clip",
            "Smart Clipboard",
            c,
            vec![
                toggle_row("ed-strip-sp", "Strip leading spaces on paste", None, settings.strip_leading_spaces_on_paste, c, |s, _| {
                    s.settings.strip_leading_spaces_on_paste = !s.settings.strip_leading_spaces_on_paste;
                    s.save_settings();
                }),
                toggle_row("ed-strip-bul", "Strip bullets on paste", None, settings.strip_bullets_on_paste, c, |s, _| {
                    s.settings.strip_bullets_on_paste = !s.settings.strip_bullets_on_paste;
                    s.save_settings();
                }),
                toggle_row("ed-strip-num", "Strip list numbers on paste", None, settings.strip_list_numbers_on_paste, c, |s, _| {
                    s.settings.strip_list_numbers_on_paste = !s.settings.strip_list_numbers_on_paste;
                    s.save_settings();
                }),
                toggle_row("ed-skip-kw", "Skip keywords on copy", None, settings.skip_keywords_on_copy, c, |s, _| {
                    s.settings.skip_keywords_on_copy = !s.settings.skip_keywords_on_copy;
                    s.save_settings();
                }),
            ],
        ))
}

fn view_tab_notes(
    settings: &Settings,
    data_dir: &Path,
    state: &SettingsUiState,
    c: SettingsColors,
) -> El {
    let mut backup_rows = vec![
        choice_row(
            "set-backup-int",
            "Auto-backup interval",
            settings.backup_interval,
            &[
                ("10m", BackupInterval::Mins10),
                ("1h", BackupInterval::Hour1),
                ("1d", BackupInterval::Day1),
                ("1w", BackupInterval::Week1),
                ("Never", BackupInterval::Never),
            ],
            c,
            |s, v, _| {
                s.settings.backup_interval = v;
                s.save_settings();
            },
        ),
        row()
            .w_full()
            .px(12.0)
            .py(9.0)
            .gap(8.0)
            .items_center()
            .justify_between()
            .child(
                text(format!("Data dir: {}", data_dir.display()))
                    .font(ui_text_style(11.0, false).mono())
                    .color(c.subtle)
                    .truncate(),
            )
            .child(action_btn("set-backup-now", "Backup Now", true, c, |s, tx| {
                s.backup_now(tx.t());
            })),
    ];

    for b in state.backups.iter().take(6) {
        let p = b.path.clone();
        let name = b
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("backup")
            .to_owned();
        backup_rows.push(
            row()
                .w_full()
                .px(12.0)
                .py(7.0)
                .items_center()
                .justify_between()
                .child(
                    text(format!("{} ({} KB)", name, b.size_bytes / 1024))
                        .font(ui_text_style(11.5, false).mono())
                        .color(c.fg),
                )
                .child(action_btn(
                    &format!("restore-{name}"),
                    "Restore",
                    false,
                    c,
                    move |s, tx| s.restore_backup_path(&p, tx.t()),
                )),
        );
    }

    col()
        .w_full()
        .gap(12.0)
        .child(card(
            "notes-retention",
            "Retention & The Void",
            c,
            vec![
                choice_row(
                    "set-auto-del",
                    "Auto-delete unmodified ephemeral notes",
                    settings.auto_delete_unmodified,
                    &[
                        ("Never", AutoDeletePeriod::Never),
                        ("1d", AutoDeletePeriod::Today),
                        ("7d", AutoDeletePeriod::Week1),
                        ("30d", AutoDeletePeriod::Month1),
                        ("1y", AutoDeletePeriod::Year1),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.auto_delete_unmodified = v;
                        s.save_settings();
                    },
                ),
                choice_row(
                    "set-void-empty",
                    "Auto-empty The Void",
                    settings.void_auto_empty,
                    &[
                        ("7d", VoidAutoEmpty::Days7),
                        ("30d", VoidAutoEmpty::Days30),
                        ("90d", VoidAutoEmpty::Days90),
                        ("Never", VoidAutoEmpty::Never),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.void_auto_empty = v;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "set-suppress-del",
                    "Skip delete confirmation warning",
                    None,
                    settings.suppress_delete_warning,
                    c,
                    |s, _| {
                        s.settings.suppress_delete_warning = !s.settings.suppress_delete_warning;
                        s.save_settings();
                    },
                ),
                row()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(8.0)
                    .items_center()
                    .child(action_btn("set-open-void", "Open The Void", false, c, |s, _| {
                        s.settings_ui.open = false;
                        s.open_void_modal();
                    })),
            ],
        ))
        .child(card("notes-backups", "SQLite Backups", c, backup_rows))
}

fn view_tab_keywords(settings: &Settings, state: &SettingsUiState, c: SettingsColors) -> El {
    let mut math_rows = vec![
        toggle_row("kw-enable", "Enable line-0 keywords (list, math, sum, avg, count, code)", None, settings.enable_keywords, c, |s, _| {
            s.settings.enable_keywords = !s.settings.enable_keywords;
            s.save_settings();
        }),
        choice_row(
            "kw-digits",
            "Math significant digits",
            settings.math_significant_digits,
            &[("0", 0), ("2", 2), ("3", 3), ("4", 4), ("6", 6)],
            c,
            |s, v, _| {
                s.settings.math_significant_digits = v;
                s.save_settings();
            },
        ),
        toggle_row("kw-thousands", "Thousands separator", None, settings.math_thousands_separator, c, |s, _| {
            s.settings.math_thousands_separator = !s.settings.math_thousands_separator;
            s.save_settings();
        }),
        row()
            .w_full()
            .px(12.0)
            .py(9.0)
            .gap(8.0)
            .items_center()
            .child(
                text_input(&state.custom_rate_code, ui_text_style(11.5, false).mono())
                    .key("rate-code")
                    .label("Currency code")
                    .single_line()
                    .placeholder("Code (e.g. JPY)", c.subtle.alpha(0.6))
                    .color(c.fg)
                    .w(110.0)
                    .px(7.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(c.ctrl_bg)
                    .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.custom_rate_code),
            )
            .child(
                text_input(&state.custom_rate_val, ui_text_style(11.5, false).mono())
                    .key("rate-val")
                    .label("Currency rate")
                    .single_line()
                    .placeholder("Rate per USD", c.subtle.alpha(0.6))
                    .color(c.fg)
                    .w(110.0)
                    .px(7.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(c.ctrl_bg)
                    .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.custom_rate_val),
            )
            .child(action_btn("rate-add", "Add Rate", false, c, |s, tx| {
                let code = s.settings_ui.custom_rate_code.text.trim().to_uppercase();
                if let Ok(val) = s.settings_ui.custom_rate_val.text.trim().parse::<f64>() {
                    if !code.is_empty() && val > 0.0 {
                        s.settings.math_custom_rates.insert(code.clone(), val);
                        s.save_settings();
                        s.settings_ui.custom_rate_code.replace_text("");
                        s.settings_ui.custom_rate_val.replace_text("");
                        s.show_toast(format!("Set 1 USD = {val} {code}"), tx.t());
                    }
                }
            }))
            .child(action_btn("rate-refresh", "Refresh Daily Rates", true, c, |s, tx| {
                s.refresh_currency_rates(tx.t());
            })),
    ];

    if let Some(status) = &state.currency_status {
        math_rows.push(
            row()
                .w_full()
                .px(12.0)
                .py(6.0)
                .child(text(status.clone()).font(ui_text_style(11.0, false)).color(c.subtle)),
        );
    }

    card("kw-math", "Keywords & Math", c, math_rows)
}

fn view_tab_shortcuts(c: SettingsColors) -> El {
    let m = MOD_LABEL;
    let pairs = [
        (
            format!("{m}+[ / {m}+]"),
            "Previous / next note (creates new note at end when page has text)",
        ),
        (format!("{m}+N"), "Create fresh ephemeral note"),
        (
            format!("{m}+1 / {m}+Shift+1"),
            "Jump to front / promote note to front",
        ),
        (
            format!("{m}+T / {m}+Shift+T"),
            "Swap Ephemeral & Slotted / toggle split screen",
        ),
        (
            format!("{m}+F / {m}+Shift+F"),
            "Search notes / Find & Replace",
        ),
        (format!("{m}+D"), "Move current ephemeral note to The Void"),
        (
            format!("{m}+B / I / U / Shift+X"),
            "Bold / Italic / Underline / Strikethrough",
        ),
        (
            format!("{m}+Shift+H / {m}+/"),
            "Cycle heading / toggle comment",
        ),
        (
            format!("{m}+Shift+K / {m}+Shift+M"),
            "Toggle checkbox / cycle list marker",
        ),
        (
            "Alt+Up / Alt+Down".to_owned(),
            "Move line or code block up / down",
        ),
        (
            format!("{m}+P / {m}+, / {m}+S"),
            "Pin window / Settings / Quick Export",
        ),
    ];
    let rows = pairs
        .into_iter()
        .map(|(k, d)| {
            row()
                .w_full()
                .px(12.0)
                .py(7.0)
                .justify_between()
                .items_center()
                .child(text(k).font(ui_text_style(11.5, true).mono()).color(c.fg))
                .child(text(d).font(ui_text_style(11.5, false)).color(c.subtle))
        })
        .collect();
    card("sc-list", "Keyboard Shortcuts", c, rows)
}

fn view_tab_export(settings: &Settings, state: &SettingsUiState, c: SettingsColors) -> El {
    col()
        .w_full()
        .gap(12.0)
        .child(card(
            "exp-opts",
            "Export Options",
            c,
            vec![
                toggle_row("exp-omit-kw", "Omit line-0 keyword on export", None, settings.export_omit_keyword, c, |s, _| {
                    s.settings.export_omit_keyword = !s.settings.export_omit_keyword;
                    s.save_settings();
                }),
                toggle_row("exp-title", "Use first line as export title", None, settings.export_first_line_as_title, c, |s, _| {
                    s.settings.export_first_line_as_title = !s.settings.export_first_line_as_title;
                    s.save_settings();
                }),
                row()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(8.0)
                    .items_center()
                    .child(text("Obsidian vault").font(ui_text_style(12.0, false)).color(c.fg).w(120.0))
                    .child(
                        text_input(&state.obsidian_vault_edit, ui_text_style(11.5, false).mono())
                            .key("exp-obs-vault")
                            .label("Obsidian vault name")
                            .single_line()
                            .placeholder("Vault name", c.subtle.alpha(0.6))
                            .color(c.fg)
                            .grow(1.0)
                            .px(8.0)
                            .py(4.0)
                            .radius(5.0)
                            .fill(c.ctrl_bg)
                            .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.obsidian_vault_edit)
                            .on_input_change(|s: &mut RustNotesApp, _| {
                                s.settings.obsidian_vault = s.settings_ui.obsidian_vault_edit.text.clone();
                                s.save_settings();
                            }),
                    ),
                row()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(8.0)
                    .items_center()
                    .child(text("Custom URL").font(ui_text_style(12.0, false)).color(c.fg).w(120.0))
                    .child(
                        text_input(&state.custom_export_url_edit, ui_text_style(11.5, false).mono())
                            .key("exp-custom-url")
                            .label("Custom export URL")
                            .single_line()
                            .placeholder("myapp://new?title={TITLE}&body={CONTENT}", c.subtle.alpha(0.6))
                            .color(c.fg)
                            .grow(1.0)
                            .px(8.0)
                            .py(4.0)
                            .radius(5.0)
                            .fill(c.ctrl_bg)
                            .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.custom_export_url_edit)
                            .on_input_change(|s: &mut RustNotesApp, _| {
                                s.settings.custom_export_url_scheme =
                                    s.settings_ui.custom_export_url_edit.text.clone();
                                s.save_settings();
                            }),
                    ),
                row()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(8.0)
                    .flex_wrap()
                    .child(action_btn("exp-txt", "Export .txt", false, c, |s, tx| {
                        s.export_current_note(ExportDestination::PlainText, tx.t());
                    }))
                    .child(action_btn("exp-md", "Export .md", false, c, |s, tx| {
                        s.export_current_note(ExportDestination::Markdown, tx.t());
                    }))
                    .child(action_btn("exp-pdf", "Export .pdf", false, c, |s, tx| {
                        s.export_current_note(ExportDestination::Pdf, tx.t());
                    }))
                    .child(action_btn("exp-zip", "Export All (.zip)", true, c, |s, tx| {
                        s.export_all_zip(tx.t());
                    })),
            ],
        ))
}

fn view_tab_extensions(
    settings: &Settings,
    extensions: &ExtensionRegistry,
    data_dir: &Path,
    c: SettingsColors,
) -> El {
    let mut rows = vec![
        toggle_row(
            "ext-enable",
            "Enable :: extensions",
            Some("Built-in commands and sandboxed Boa JS extensions."),
            settings.enable_extensions,
            c,
            |s, _| {
                s.settings.enable_extensions = !s.settings.enable_extensions;
                s.save_settings();
            },
        ),
        row()
            .w_full()
            .px(12.0)
            .py(9.0)
            .items_center()
            .justify_between()
            .child(
                text(format!("Folder: {}", data_dir.join("extensions").display()))
                    .font(ui_text_style(11.0, false).mono())
                    .color(c.subtle)
                    .truncate(),
            )
            .child(action_btn("ext-reload", "Reload Extensions", false, c, |s, tx| {
                s.extensions.reload();
                s.show_toast("Reloaded extensions", tx.t());
            })),
    ];

    for cmd in extensions.all_commands().iter().take(16) {
        rows.push(
            row()
                .w_full()
                .px(12.0)
                .py(6.0)
                .justify_between()
                .items_center()
                .child(
                    text(format!("::{}", cmd.name))
                        .font(ui_text_style(11.5, true).mono())
                        .color(c.fg),
                )
                .child(
                    text(cmd.description.clone())
                        .font(ui_text_style(11.0, false))
                        .color(c.subtle)
                        .truncate(),
                ),
        );
    }

    card("ext-card", "Extensions", c, rows)
}

fn view_tab_sync(
    settings: &Settings,
    state: &SettingsUiState,
    sync_state: &SyncState,
    c: SettingsColors,
) -> El {
    let status_line = match sync_state {
        SyncState::Idle => {
            if !settings.privacy_allow_sync {
                "Cloud sync is off. Configure your Cloudflare Worker URL and token, then enable sync."
                    .to_owned()
            } else if settings.sync_server_url.is_empty() || settings.sync_auth_token.is_empty() {
                "Enter your Worker URL and auth token to start syncing.".to_owned()
            } else {
                "Ready to sync.".to_owned()
            }
        }
        SyncState::Syncing => "Syncing notes with server…".to_owned(),
        SyncState::Testing => "Testing connection to sync server…".to_owned(),
        SyncState::Synced(sum) => {
            let mut parts = Vec::new();
            if sum.pushed > 0 {
                parts.push(format!("{} pushed", sum.pushed));
            }
            if sum.pulled > 0 {
                parts.push(format!("{} pulled", sum.pulled));
            }
            if sum.images_uploaded > 0 {
                parts.push(format!("{} img up", sum.images_uploaded));
            }
            if sum.images_downloaded > 0 {
                parts.push(format!("{} img down", sum.images_downloaded));
            }
            if sum.conflicts > 0 {
                parts.push(format!("{} conflict copy", sum.conflicts));
            }
            if parts.is_empty() {
                format!("Up to date (cursor {}).", sum.cursor)
            } else {
                format!("Synced ({}) — cursor {}.", parts.join(", "), sum.cursor)
            }
        }
        SyncState::Error(msg) => format!("Sync error: {msg}"),
    };

    let last_sync_str = match state.sync_last_at {
        Some(ts) => ts.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "Never".to_owned(),
    };

    let token_has_value = !state.sync_token_edit.text.trim().is_empty();
    let token_control = if state.sync_show_token || !token_has_value {
        row()
            .grow(1.0)
            .min_w(0.0)
            .gap(6.0)
            .items_center()
            .child(
                text_input(&state.sync_token_edit, ui_text_style(11.5, false).mono())
                    .key("sync-token-input")
                    .label("Sync auth token")
                    .single_line()
                    .placeholder("Bearer token (SYNC_TOKEN secret)", c.subtle.alpha(0.6))
                    .color(c.fg)
                    .grow(1.0)
                    .px(8.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(c.ctrl_bg)
                    .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.sync_token_edit)
                    .on_input_change(|s: &mut RustNotesApp, _| {
                        s.settings_ui.sync_show_token = true;
                        s.settings.sync_auth_token =
                            s.settings_ui.sync_token_edit.text.trim().to_owned();
                        s.save_settings();
                    }),
            )
            .child(action_btn(
                "sync-token-toggle",
                if state.sync_show_token { "Hide" } else { "Show" },
                false,
                c,
                |s, _| {
                    s.settings_ui.sync_show_token = !s.settings_ui.sync_show_token;
                },
            ))
    } else {
        row()
            .grow(1.0)
            .min_w(0.0)
            .gap(6.0)
            .items_center()
            .child(
                el()
                    .key("sync-token-masked")
                    .grow(1.0)
                    .px(8.0)
                    .py(5.0)
                    .radius(5.0)
                    .fill(c.ctrl_bg)
                    .child(
                        text("••••••••••••••••••••••••")
                            .font(ui_text_style(11.5, false).mono())
                            .color(c.subtle),
                    ),
            )
            .child(action_btn("sync-token-toggle", "Edit / Show", false, c, |s, tx| {
                s.settings_ui.sync_show_token = true;
                tx.focus("sync-token-input", false);
            }))
    };

    let busy = matches!(sync_state, SyncState::Syncing | SyncState::Testing);

    let mut status_col = col()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(5.0)
        .child(
            text(status_line)
                .font(ui_text_style(12.0, matches!(sync_state, SyncState::Error(_))))
                .color(if matches!(sync_state, SyncState::Error(_)) {
                    Color::srgb_u8(224, 96, 96)
                } else {
                    c.fg
                })
                .wrap(),
        )
        .child(
            text(format!(
                "Last synced: {last_sync_str}  ·  Pending changes: {}",
                state.sync_pending_count
            ))
            .font(ui_text_style(11.0, false))
            .color(c.subtle),
        );

    if !state.sync_device_id.is_empty() {
        status_col = status_col.child(
            text(format!("Device ID: {}", state.sync_device_id))
                .font(ui_text_style(10.5, false).mono())
                .color(c.subtle)
                .truncate(),
        );
    }
    if let Some(health) = &state.sync_health_status {
        status_col = status_col.child(
            text(health.clone())
                .font(ui_text_style(11.0, false))
                .color(c.accent)
                .wrap(),
        );
    }

    let actions_row = row()
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(8.0)
        .flex_wrap()
        .items_center()
        .child(action_btn(
            "sync-now-btn",
            if busy { "Syncing…" } else { "Sync Now" },
            true,
            c,
            |s, _| {
                s.start_sync(true);
            },
        ))
        .child(action_btn(
            "sync-test-btn",
            "Test Connection",
            false,
            c,
            |s, _| {
                s.start_sync_health_check();
            },
        ))
        .child(action_btn(
            "sync-reset-btn",
            "Full Re-Sync",
            false,
            c,
            |s, tx| {
                s.reset_and_resync(tx.t());
            },
        ));

    col()
        .w_full()
        .gap(12.0)
        .child(card(
            "sync-config-card",
            "Cloud Sync (Cloudflare Worker + D1 + R2)",
            c,
            vec![
                toggle_row(
                    "sync-enable-toggle",
                    "Enable Cloud Sync",
                    Some("Syncs ephemeral notes, 9 slotted notes, The Void, and images across macOS & Linux."),
                    settings.privacy_allow_sync,
                    c,
                    |s, _| {
                        s.settings.privacy_allow_sync = !s.settings.privacy_allow_sync;
                        s.save_settings();
                        if s.settings.privacy_allow_sync {
                            s.start_sync(false);
                        }
                    },
                ),
                row()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(8.0)
                    .items_center()
                    .child(
                        text("Server URL")
                            .font(ui_text_style(12.0, false))
                            .color(c.fg)
                            .w(105.0),
                    )
                    .child(
                        text_input(&state.sync_url_edit, ui_text_style(11.5, false).mono())
                            .key("sync-url-input")
                            .label("Sync server URL")
                            .single_line()
                            .placeholder("https://rustnotes-sync.<you>.workers.dev", c.subtle.alpha(0.6))
                            .color(c.fg)
                            .grow(1.0)
                            .px(8.0)
                            .py(4.0)
                            .radius(5.0)
                            .fill(c.ctrl_bg)
                            .on_edit(|s: &mut RustNotesApp| &mut s.settings_ui.sync_url_edit)
                            .on_input_change(|s: &mut RustNotesApp, _| {
                                s.settings.sync_server_url = s
                                    .settings_ui
                                    .sync_url_edit
                                    .text
                                    .trim()
                                    .trim_end_matches('/')
                                    .to_owned();
                                s.save_settings();
                            }),
                    ),
                row()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .gap(8.0)
                    .items_center()
                    .child(
                        text("Auth Token")
                            .font(ui_text_style(12.0, false))
                            .color(c.fg)
                            .w(105.0),
                    )
                    .child(token_control),
                choice_row(
                    "sync-interval",
                    "Auto-sync interval",
                    settings.sync_interval_secs,
                    &[
                        ("Manual", 0),
                        ("15s", 15),
                        ("30s", 30),
                        ("1m", 60),
                        ("5m", 300),
                    ],
                    c,
                    |s, v, _| {
                        s.settings.sync_interval_secs = v;
                        s.save_settings();
                    },
                ),
                toggle_row(
                    "sync-images-toggle",
                    "Sync inline images (Cloudflare R2)",
                    Some("Uploads/downloads attached screenshots and images. Automatically skipped if R2 is not configured on your Worker."),
                    settings.sync_images,
                    c,
                    |s, _| {
                        s.settings.sync_images = !s.settings.sync_images;
                        s.save_settings();
                    },
                ),
            ],
        ))
        .child(card(
            "sync-status-card",
            "Status & Actions",
            c,
            vec![status_col, actions_row],
        ))
}

fn view_tab_privacy(settings: &Settings, c: SettingsColors) -> El {
    card(
        "priv-card",
        "Network & Privacy Gates (all default to off)",
        c,
        vec![
            toggle_row(
                "priv-sync",
                "Allow Cloud Sync (Cloudflare Worker + D1 + R2)",
                Some(if settings.sync_server_url.is_empty() {
                    "No sync server configured yet (configure in Settings > Sync)."
                } else {
                    settings.sync_server_url.as_str()
                }),
                settings.privacy_allow_sync,
                c,
                |s, _| {
                    s.settings.privacy_allow_sync = !s.settings.privacy_allow_sync;
                    s.save_settings();
                },
            ),
            toggle_row(
                "priv-currency",
                "Allow daily currency rate fetches",
                Some(DEFAULT_RATES_ENDPOINT),
                settings.privacy_allow_currency_rates,
                c,
                |s, _| {
                    s.settings.privacy_allow_currency_rates =
                        !s.settings.privacy_allow_currency_rates;
                    s.save_settings();
                },
            ),
            toggle_row(
                "priv-ext-net",
                "Allow JS extension network endpoints",
                Some("Enforced against each extension manifest's endpoints allowlist."),
                settings.privacy_allow_extension_network,
                c,
                |s, _| {
                    s.settings.privacy_allow_extension_network =
                        !s.settings.privacy_allow_extension_network;
                    s.save_settings();
                },
            ),
            toggle_row(
                "priv-ext-upd",
                "Allow extension update checks",
                None,
                settings.privacy_allow_extension_updates,
                c,
                |s, _| {
                    s.settings.privacy_allow_extension_updates =
                        !s.settings.privacy_allow_extension_updates;
                    s.save_settings();
                },
            ),
            toggle_row(
                "priv-app-upd",
                "Allow automatic update checks on launch",
                Some(DEFAULT_RELEASES_API_URL),
                settings.privacy_allow_update_checks,
                c,
                |s, _| {
                    s.settings.privacy_allow_update_checks =
                        !s.settings.privacy_allow_update_checks;
                    s.save_settings();
                },
            ),
            row()
                .w_full()
                .px(12.0)
                .py(10.0)
                .items_center()
                .justify_between()
                .child(
                    text("Disable every outbound network gate at once.")
                        .font(ui_text_style(11.5, false))
                        .color(c.subtle),
                )
                .child(action_btn("priv-kill-all", "Turn Everything Off", true, c, |s, tx| {
                    s.settings.turn_everything_off();
                    s.save_settings();
                    s.show_toast("All network features disabled", tx.t());
                })),
        ],
    )
}
